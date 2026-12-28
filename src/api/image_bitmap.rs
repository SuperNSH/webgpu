use std::{io::Cursor, sync::Arc};

use image::{ImageDecoder, metadata::Orientation};
use moxcms::{ColorProfile, DataColorSpace, Layout, TransformOptions};
use nsh_core::{JsonValue, prelude::*};
use serde::Deserialize;
use serde_json::json;

#[cfg(target_arch = "wasm32")]
use crate::api::gpu::blocking;
use crate::{
    bytes::Bytes,
    convert::parse,
    error::{ErrorName, NativeError, guard},
    registry::{self, Id},
};

#[derive(Clone)]
pub struct ImageBitmapEntry {
    pub width: u32,
    pub height: u32,
    pub pixels: Arc<Vec<u8>>,
    pub premultiplied: bool,
}

const RECIPROCALS: [u64; 256] = {
    let mut table = [0; 256];
    let mut alpha = 1;
    while alpha < 256 {
        table[alpha] = (1u64 << 32).div_ceil(alpha as u64);
        alpha += 1;
    }
    table
};

fn premultiply(value: u32, alpha: u32) -> u8 {
    (((value * alpha + 127) * 0x8081) >> 23) as u8
}

fn unpremultiply(value: u32, alpha: u32) -> u8 {
    let quotient = (u64::from(value * 255 + (alpha >> 1)) * RECIPROCALS[alpha as usize]) >> 32;
    quotient.min(255) as u8
}

pub(crate) fn convert_pixel_alpha(px: &mut [u8; 4], destination_premultiplied: bool) {
    let alpha = px[3];
    if alpha == 255 {
        return;
    }
    if alpha == 0 {
        if (px[0] | px[1] | px[2]) != 0 {
            px[..3].fill(0);
        }
        return;
    }
    let alpha = u32::from(alpha);
    for c in &mut px[..3] {
        let value = u32::from(*c);
        *c = if destination_premultiplied {
            premultiply(value, alpha)
        } else {
            unpremultiply(value, alpha)
        };
    }
}

pub fn convert_alpha(data: &mut [u8], source_premultiplied: bool, destination_premultiplied: bool) {
    if source_premultiplied == destination_premultiplied {
        return;
    }
    for px in data.as_chunks_mut::<4>().0 {
        convert_pixel_alpha(px, destination_premultiplied);
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Options {
    crop: Option<[f64; 4]>,
    #[serde(default)]
    premultiply_alpha: Option<String>,
    #[serde(default)]
    image_orientation: Option<String>,
    resize_width: Option<f64>,
    resize_height: Option<f64>,
    #[serde(default)]
    resize_quality: Option<String>,
    #[serde(default)]
    color_space_conversion: Option<String>,
}

struct Image {
    width: u32,
    height: u32,
    data: Vec<u8>,
}

fn invalid_state(message: impl Into<String>) -> NativeError {
    NativeError::new(ErrorName::InvalidStateError, message)
}

fn range_error(message: impl Into<String>) -> NativeError {
    NativeError::new(ErrorName::RangeError, message)
}

fn crop(image: &Image, [sx, sy, sw, sh]: [f64; 4]) -> Result<Image, NativeError> {
    if sw == 0.0 || sh == 0.0 {
        return Err(range_error(
            "createImageBitmap: the crop width and height must not be 0",
        ));
    }
    let (x0, w) = if sw < 0.0 { (sx + sw, -sw) } else { (sx, sw) };
    let (y0, h) = if sh < 0.0 { (sy + sh, -sh) } else { (sy, sh) };
    let (x0, y0, w, h) = (
        x0.trunc() as i64,
        y0.trunc() as i64,
        w.trunc() as u32,
        h.trunc() as u32,
    );
    if w == 0 || h == 0 {
        return Ok(Image {
            width: w,
            height: h,
            data: Vec::new(),
        });
    }
    let (img_w, img_h) = (i64::from(image.width), i64::from(image.height));
    let (cw, ch) = (i64::from(w), i64::from(h));
    if x0 >= 0 && y0 >= 0 && x0.saturating_add(cw) <= img_w && y0.saturating_add(ch) <= img_h {
        let mut data = Vec::with_capacity(w as usize * h as usize * 4);
        let src_row = image.width as usize * 4;
        let span = w as usize * 4;
        let src_x = x0 as usize * 4;
        for row in 0..h as usize {
            let s = (y0 as usize + row) * src_row + src_x;
            data.extend_from_slice(&image.data[s..s + span]);
        }
        return Ok(Image {
            width: w,
            height: h,
            data,
        });
    }
    let mut data = vec![0u8; w as usize * h as usize * 4];
    let src_x_start = x0.max(0);
    let src_x_end = x0.saturating_add(cw).min(img_w);
    let src_y_start = y0.max(0);
    let src_y_end = y0.saturating_add(ch).min(img_h);
    if src_x_start < src_x_end && src_y_start < src_y_end {
        let span = (src_x_end - src_x_start) as usize * 4;
        let src_x = src_x_start as usize * 4;
        let dst_x = (src_x_start - x0) as usize * 4;
        let src_row = image.width as usize * 4;
        let dst_row = w as usize * 4;
        for src_y in src_y_start..src_y_end {
            let dst_y = (src_y - y0) as usize;
            let s = src_y as usize * src_row + src_x;
            let d = dst_y * dst_row + dst_x;
            data[d..d + span].copy_from_slice(&image.data[s..s + span]);
        }
    }
    Ok(Image {
        width: w,
        height: h,
        data,
    })
}

fn resize(image: &Image, width: u32, height: u32, nearest: bool) -> Image {
    let (sw, sh) = (image.width as usize, image.height as usize);
    let (dw, dh) = (width as usize, height as usize);
    if sw == 0 || sh == 0 || dw == 0 || dh == 0 {
        return Image {
            width,
            height,
            data: vec![0u8; dw * dh * 4],
        };
    }
    let mut data = Vec::with_capacity(dw * dh * 4);
    let (sw_f, sh_f) = (sw as f32, sh as f32);
    let (dw_f, dh_f) = (dw as f32, dh as f32);
    let (max_x, max_y) = ((sw - 1) as f32, (sh - 1) as f32);
    let src_row = sw * 4;
    if nearest {
        let xs: Vec<usize> = (0..dw)
            .map(|x| {
                let src_x = (((x as f32 + 0.5) * sw_f) / dw_f - 0.5).clamp(0.0, max_x);
                src_x.round() as usize * 4
            })
            .collect();
        for y in 0..dh {
            let src_y = (((y as f32 + 0.5) * sh_f) / dh_f - 0.5).clamp(0.0, max_y);
            let row_off = src_y.round() as usize * src_row;
            for &x_off in &xs {
                let s = row_off + x_off;
                data.extend_from_slice(&image.data[s..s + 4]);
            }
        }
    } else {
        let xs: Vec<(usize, usize, f32)> = (0..dw)
            .map(|x| {
                let src_x = (((x as f32 + 0.5) * sw_f) / dw_f - 0.5).clamp(0.0, max_x);
                let x0 = src_x.floor() as usize;
                let x1 = (x0 + 1).min(sw - 1);
                (x0 * 4, x1 * 4, src_x - x0 as f32)
            })
            .collect();
        for y in 0..dh {
            let src_y = (((y as f32 + 0.5) * sh_f) / dh_f - 0.5).clamp(0.0, max_y);
            let y0 = src_y.floor() as usize;
            let y1 = (y0 + 1).min(sh - 1);
            let fy = src_y - y0 as f32;
            let inv_fy = 1.0 - fy;
            let r0 = &image.data[y0 * src_row..(y0 + 1) * src_row];
            let r1 = &image.data[y1 * src_row..(y1 + 1) * src_row];
            for &(x0, x1, fx) in &xs {
                let inv_fx = 1.0 - fx;
                let mut out = [0u8; 4];
                for c in 0..4 {
                    let top = f32::from(r0[x0 + c]) * inv_fx + f32::from(r0[x1 + c]) * fx;
                    let bottom = f32::from(r1[x0 + c]) * inv_fx + f32::from(r1[x1 + c]) * fx;
                    out[c] = (top * inv_fy + bottom * fy).round() as u8;
                }
                data.extend_from_slice(&out);
            }
        }
    }
    Image {
        width,
        height,
        data,
    }
}

fn flip_vertically(image: &mut Image) {
    let row = image.width as usize * 4;
    let h = image.height as usize;
    for y in 0..h / 2 {
        let (top, bottom) = image.data.split_at_mut((h - 1 - y) * row);
        top[y * row..(y + 1) * row].swap_with_slice(&mut bottom[..row]);
    }
}

fn dimension(name: &str, value: f64) -> Result<u32, NativeError> {
    if !value.is_finite() || value.trunc() < 0.0 || value.trunc() > f64::from(u32::MAX) {
        return Err(NativeError::type_error(format!(
            "{name} ({value}) is not an unsigned long"
        )));
    }
    Ok(value.trunc() as u32)
}

fn finish(
    mut image: Image,
    options: &Options,
    has_alpha: bool,
) -> Result<ImageBitmapEntry, NativeError> {
    if let Some(rect) = options.crop {
        image = crop(&image, rect)?;
    }
    let rw = options
        .resize_width
        .map(|v| dimension("resizeWidth", v))
        .transpose()?;
    let rh = options
        .resize_height
        .map(|v| dimension("resizeHeight", v))
        .transpose()?;
    if rw == Some(0) || rh == Some(0) {
        return Err(invalid_state(
            "createImageBitmap: resizeWidth and resizeHeight must not be 0",
        ));
    }
    let scaled = |a: u32, num: u32, den: u32| -> u32 {
        if den == 0 {
            0
        } else {
            ((f64::from(a) * f64::from(num)) / f64::from(den)).ceil() as u32
        }
    };
    let target = match (rw, rh) {
        (None, None) => None,
        (Some(w), Some(h)) => Some((w, h)),
        (Some(w), None) => Some((w, scaled(image.height, w, image.width))),
        (None, Some(h)) => Some((scaled(image.width, h, image.height), h)),
    };
    if let Some((w, h)) = target
        && (w, h) != (image.width, image.height)
    {
        let nearest = options.resize_quality.as_deref() == Some("pixelated");
        image = resize(&image, w, h, nearest);
    }
    if options.image_orientation.as_deref() == Some("flipY") {
        flip_vertically(&mut image);
    }
    let premultiplied = options.premultiply_alpha.as_deref() != Some("none");
    if has_alpha {
        convert_alpha(&mut image.data, false, premultiplied);
    }
    Ok(ImageBitmapEntry {
        width: image.width,
        height: image.height,
        pixels: Arc::new(image.data),
        premultiplied,
    })
}

fn to_srgb(rgba: &mut [u8], icc: &[u8]) {
    let Ok(profile) = ColorProfile::new_from_slice(icc) else {
        return;
    };
    let gray: Vec<u8>;
    let (layout, source) = match profile.color_space {
        DataColorSpace::Rgb => (Layout::Rgba, &*rgba),
        DataColorSpace::Gray => {
            gray = rgba
                .as_chunks::<4>()
                .0
                .iter()
                .flat_map(|p| [p[0], p[3]])
                .collect();
            (Layout::GrayAlpha, gray.as_slice())
        }
        _ => return,
    };
    let mut converted = vec![0; rgba.len()];
    let done = profile
        .create_transform_8bit(
            layout,
            &ColorProfile::new_srgb(),
            Layout::Rgba,
            TransformOptions::default(),
        )
        .and_then(|transform| transform.transform(source, &mut converted));
    if done.is_ok() {
        rgba.copy_from_slice(&converted);
    }
}

fn load(
    bytes: &[u8],
    oriented: bool,
    managed: bool,
) -> image::ImageResult<(image::DynamicImage, Option<Vec<u8>>)> {
    let mut decoder = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()?
        .into_decoder()?;
    // why: `into_decoder` skips the allocation limit that `image::load_from_memory` checks.
    image::Limits::default().reserve(decoder.total_bytes())?;
    let orientation = oriented
        .then(|| decoder.orientation().ok())
        .flatten()
        .unwrap_or(Orientation::NoTransforms);
    let icc = managed
        .then(|| decoder.icc_profile().ok().flatten())
        .flatten();
    let mut decoded = image::DynamicImage::from_decoder(decoder)?;
    decoded.apply_orientation(orientation);
    Ok((decoded, icc))
}

pub fn decode_bitmap(bytes: &[u8], options: JsonValue) -> Result<ImageBitmapEntry, NativeError> {
    let options: Options = parse("ImageBitmapOptions", options)?;
    let oriented = options.image_orientation.as_deref() != Some("none");
    let managed = options.color_space_conversion.as_deref() != Some("none");
    let (decoded, icc) = load(bytes, oriented, managed).map_err(|e| {
        invalid_state(format!(
            "createImageBitmap: the source image could not be decoded ({e})"
        ))
    })?;
    let has_alpha = decoded.color().has_alpha();
    let mut rgba = decoded.to_rgba8();
    if let Some(icc) = icc {
        to_srgb(&mut rgba, &icc);
    }
    let (width, height) = rgba.dimensions();
    finish(
        Image {
            width,
            height,
            data: rgba.into_raw(),
        },
        &options,
        has_alpha,
    )
}

fn described(id: Id, entry: &ImageBitmapEntry) -> JsonValue {
    json!({ "id": id, "width": entry.width, "height": entry.height, "premultiplied": entry.premultiplied })
}

#[module]
pub struct WgpuImageBitmap;

#[module]
impl WgpuImageBitmap {
    pub async fn decode(bytes: Bytes, options: JsonValue) -> Result<JsonValue, String> {
        let entry = blocking(move || decode_bitmap(&bytes.0, options))
            .await
            .map_err(|e| NativeError::operation(format!("createImageBitmap: {e}")))??;
        let id = registry::insert(entry.clone());
        Ok(described(id, &entry))
    }

    pub fn from_pixels(
        pixels: Bytes,
        width: u32,
        height: u32,
        options: JsonValue,
    ) -> Result<JsonValue, String> {
        guard(|| {
            let options: Options = parse("ImageBitmapOptions", options)?;
            if pixels.0.len() as u64 != u64::from(width) * u64::from(height) * 4 {
                return Err(invalid_state(format!(
                    "createImageBitmap: {} bytes are not {width} x {height} RGBA pixels",
                    pixels.0.len()
                )));
            }
            let entry = finish(
                Image {
                    width,
                    height,
                    data: pixels.0,
                },
                &options,
                true,
            )?;
            let id = registry::insert(entry.clone());
            Ok(described(id, &entry))
        })
    }

    pub fn pixels(bitmap: u32) -> Result<Vec<u8>, String> {
        guard(|| Ok(registry::get::<ImageBitmapEntry>(bitmap)?.pixels.to_vec()))
    }

    pub fn close(bitmap: u32) {
        if registry::get::<ImageBitmapEntry>(bitmap).is_ok() {
            registry::release(bitmap);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Image, Options, convert_alpha, crop, decode_bitmap, finish, premultiply, resize,
        unpremultiply,
    };

    fn sample_image(width: u32, height: u32) -> Image {
        let mut data = Vec::with_capacity((width * height * 4) as usize);
        for y in 0..height {
            for x in 0..width {
                data.extend([
                    (x * 31 + 1) as u8,
                    (y * 53 + 2) as u8,
                    (x * 7 + y * 13) as u8,
                    (255 - x - y) as u8,
                ]);
            }
        }
        Image {
            width,
            height,
            data,
        }
    }

    fn reference_resize(image: &Image, width: u32, height: u32, nearest: bool) -> Image {
        let (sw, sh) = (image.width as usize, image.height as usize);
        let mut data = vec![0u8; width as usize * height as usize * 4];
        if sw == 0 || sh == 0 {
            return Image {
                width,
                height,
                data,
            };
        }
        let at = |x: usize, y: usize, c: usize| f64::from(image.data[(y * sw + x) * 4 + c]);
        for y in 0..height as usize {
            let src_y = (((y as f64 + 0.5) * sh as f64) / f64::from(height) - 0.5)
                .clamp(0.0, (sh - 1) as f64);
            for x in 0..width as usize {
                let src_x = (((x as f64 + 0.5) * sw as f64) / f64::from(width) - 0.5)
                    .clamp(0.0, (sw - 1) as f64);
                let d = (y * width as usize + x) * 4;
                if nearest {
                    let (nx, ny) = (src_x.round() as usize, src_y.round() as usize);
                    for c in 0..4 {
                        data[d + c] = at(nx, ny, c) as u8;
                    }
                    continue;
                }
                let (x0, y0) = (src_x.floor() as usize, src_y.floor() as usize);
                let (x1, y1) = ((x0 + 1).min(sw - 1), (y0 + 1).min(sh - 1));
                let (fx, fy) = (src_x - x0 as f64, src_y - y0 as f64);
                for c in 0..4 {
                    let top = at(x0, y0, c) * (1.0 - fx) + at(x1, y0, c) * fx;
                    let bottom = at(x0, y1, c) * (1.0 - fx) + at(x1, y1, c) * fx;
                    data[d + c] = (top * (1.0 - fy) + bottom * fy).round() as u8;
                }
            }
        }
        Image {
            width,
            height,
            data,
        }
    }

    fn reference_crop(image: &Image, [sx, sy, sw, sh]: [f64; 4]) -> Image {
        let (x0, w) = if sw < 0.0 { (sx + sw, -sw) } else { (sx, sw) };
        let (y0, h) = if sh < 0.0 { (sy + sh, -sh) } else { (sy, sh) };
        let (x0, y0, w, h) = (
            x0.trunc() as i64,
            y0.trunc() as i64,
            w.trunc() as u32,
            h.trunc() as u32,
        );
        let mut data = vec![0u8; w as usize * h as usize * 4];
        for y in 0..h as i64 {
            let src_y = y0 + y;
            if src_y < 0 || src_y >= i64::from(image.height) {
                continue;
            }
            for x in 0..w as i64 {
                let src_x = x0 + x;
                if src_x < 0 || src_x >= i64::from(image.width) {
                    continue;
                }
                let s = ((src_y as usize * image.width as usize) + src_x as usize) * 4;
                let d = ((y as usize * w as usize) + x as usize) * 4;
                data[d..d + 4].copy_from_slice(&image.data[s..s + 4]);
            }
        }
        Image {
            width: w,
            height: h,
            data,
        }
    }

    #[test]
    fn row_slice_crop_matches_pixel_by_pixel_reference() {
        let (width, height) = (4u32, 3u32);
        let mut data = Vec::with_capacity((width * height * 4) as usize);
        for y in 0..height {
            for x in 0..width {
                data.extend([
                    (x * 31 + 1) as u8,
                    (y * 53 + 2) as u8,
                    (x * 7 + y * 13) as u8,
                    (255 - x - y) as u8,
                ]);
            }
        }
        let image = Image {
            width,
            height,
            data,
        };
        let rects = [
            [0.0, 0.0, 4.0, 3.0],
            [1.0, 1.0, 2.0, 1.0],
            [-2.0, -3.0, 5.0, 6.0],
            [-1.0, 1.0, 4.0, 2.0],
            [1.0, -1.0, 2.0, 4.0],
            [3.0, 2.0, -4.0, -3.0],
            [4.0, 3.0, -2.0, -2.0],
            [1.0, 1.0, -4.0, 3.0],
            [2.0, 1.0, 3.0, -4.0],
            [2.0, 2.0, 5.0, 4.0],
            [-2.0, -2.0, 10.0, 10.0],
            [-10.0, 0.0, 5.0, 4.0],
            [10.0, 0.0, 5.0, 4.0],
            [0.0, -10.0, 5.0, 4.0],
            [0.0, 10.0, 5.0, 4.0],
            [4.0, 0.0, 2.0, 2.0],
            [0.0, 3.0, 2.0, 2.0],
            [-0.9, 0.7, 3.8, 2.6],
            [2.5, 2.5, -3.4, -2.9],
        ];
        for rect in rects {
            let got = crop(&image, rect).expect("non-zero crop");
            let want = reference_crop(&image, rect);
            assert_eq!(
                (got.width, got.height, got.data),
                (want.width, want.height, want.data),
                "{rect:?}"
            );
        }
        assert!(crop(&image, [0.0, 0.0, 0.0, 2.0]).is_err());
        assert!(crop(&image, [0.0, 0.0, 2.0, 0.0]).is_err());
        let empty = Image {
            width: 0,
            height: 0,
            data: Vec::new(),
        };
        let got = crop(&empty, [0.0, 0.0, 2.0, 2.0]).expect("empty source crop");
        let want = reference_crop(&empty, [0.0, 0.0, 2.0, 2.0]);
        assert_eq!(
            (got.width, got.height, got.data),
            (want.width, want.height, want.data)
        );
    }

    #[test]
    fn alpha_conversion_matches_exact_division_for_every_byte_pair() {
        for alpha in 0..=255u32 {
            for value in 0..=255u32 {
                let multiplied = ((value * alpha + 127) / 255) as u8;
                assert_eq!(premultiply(value, alpha), multiplied, "{value} * {alpha}");
                let divided = (value * 255 + (alpha >> 1))
                    .checked_div(alpha)
                    .map_or(0, |v| v.min(255) as u8);
                assert_eq!(unpremultiply(value, alpha), divided, "{value} / {alpha}");
            }
        }
    }

    #[test]
    fn an_embedded_profile_is_converted_to_srgb_unless_turned_off() {
        use image::ImageEncoder;

        let icc = moxcms::ColorProfile::new_display_p3().encode().unwrap();
        let mut png = Vec::new();
        let mut encoder = image::codecs::png::PngEncoder::new(&mut png);
        encoder.set_icc_profile(icc).unwrap();
        encoder
            .write_image(&[200, 100, 50, 255], 1, 1, image::ExtendedColorType::Rgba8)
            .unwrap();
        let managed = decode_bitmap(&png, serde_json::json!(null)).unwrap();
        assert!(managed.pixels[0] > 205, "{:?}", managed.pixels);
        assert!(managed.pixels[2] < 47, "{:?}", managed.pixels);
        let raw =
            decode_bitmap(&png, serde_json::json!({ "colorSpaceConversion": "none" })).unwrap();
        assert_eq!(*raw.pixels, [200, 100, 50, 255]);
    }

    #[test]
    fn gif_and_bmp_decode() {
        for format in [image::ImageFormat::Gif, image::ImageFormat::Bmp] {
            let mut bytes = Vec::new();
            image::RgbaImage::from_raw(2, 1, vec![255, 0, 0, 255, 0, 0, 255, 255])
                .unwrap()
                .write_to(&mut std::io::Cursor::new(&mut bytes), format)
                .unwrap();
            let bitmap = decode_bitmap(&bytes, serde_json::json!(null)).unwrap();
            assert_eq!(
                *bitmap.pixels,
                [255, 0, 0, 255, 0, 0, 255, 255],
                "{format:?}"
            );
        }
    }

    #[test]
    fn convert_alpha_handles_zero_and_opaque_fast_paths() {
        for (src_premul, dst_premul) in [(false, true), (true, false)] {
            let mut data = vec![
                12, 34, 56, 255, 0, 0, 0, 0, 255, 0, 0, 0, 0, 128, 0, 0, 0, 0, 1, 0,
            ];
            convert_alpha(&mut data, src_premul, dst_premul);
            assert_eq!(
                data,
                [
                    12, 34, 56, 255, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
                ]
            );
        }
    }

    #[test]
    fn finish_skips_alpha_conversion_when_has_alpha_is_false() {
        let raw = vec![100, 150, 200, 128, 255, 0, 0, 0];
        let skipped = finish(
            Image {
                width: 2,
                height: 1,
                data: raw.clone(),
            },
            &Options::default(),
            false,
        )
        .expect("finish without alpha");
        assert!(skipped.premultiplied);
        assert_eq!(*skipped.pixels, raw);
        let converted = finish(
            Image {
                width: 2,
                height: 1,
                data: raw,
            },
            &Options::default(),
            true,
        )
        .expect("finish with alpha");
        assert_eq!(*converted.pixels, [50, 75, 100, 128, 0, 0, 0, 0]);
        let mut rgb_png = Vec::new();
        image::RgbImage::from_raw(2, 1, vec![10, 20, 30, 40, 50, 60])
            .unwrap()
            .write_to(
                &mut std::io::Cursor::new(&mut rgb_png),
                image::ImageFormat::Png,
            )
            .unwrap();
        let decoded = decode_bitmap(&rgb_png, serde_json::json!(null)).expect("opaque rgb png");
        assert!(decoded.premultiplied);
        assert_eq!(*decoded.pixels, [10, 20, 30, 255, 40, 50, 60, 255]);
    }

    #[test]
    fn interior_crop_matches_pixel_by_pixel_reference() {
        let image = sample_image(6, 5);
        for rect in [
            [0.0, 0.0, 6.0, 5.0],
            [1.0, 1.0, 4.0, 3.0],
            [3.0, 0.0, 3.0, 5.0],
            [5.0, 4.0, -3.0, -2.0],
            [1.0, 2.0, 0.5, 1.0],
            [0.0, 0.0, 1.0, 0.5],
        ] {
            let got = crop(&image, rect).expect("interior crop");
            let want = reference_crop(&image, rect);
            assert_eq!(
                (got.width, got.height, got.data),
                (want.width, want.height, want.data),
                "{rect:?}"
            );
        }
    }

    #[test]
    fn resize_x_table_matches_f64_reference() {
        let image = sample_image(7, 5);
        let empty = Image {
            width: 0,
            height: 0,
            data: Vec::new(),
        };
        for (dw, dh) in [(3, 3), (11, 9), (7, 5), (1, 1), (4, 8), (0, 3), (3, 0)] {
            let got_nearest = resize(&image, dw, dh, true);
            let want_nearest = reference_resize(&image, dw, dh, true);
            assert_eq!(
                (got_nearest.width, got_nearest.height, got_nearest.data),
                (want_nearest.width, want_nearest.height, want_nearest.data),
                "nearest {dw}x{dh}"
            );
            let got_linear = resize(&image, dw, dh, false);
            let want_linear = reference_resize(&image, dw, dh, false);
            assert_eq!(
                (got_linear.width, got_linear.height),
                (want_linear.width, want_linear.height),
                "bilinear {dw}x{dh}"
            );
            assert_eq!(got_linear.data.len(), want_linear.data.len());
            for (got, want) in got_linear.data.iter().zip(&want_linear.data) {
                assert!(
                    got.abs_diff(*want) <= 1,
                    "bilinear {dw}x{dh}: {got} vs {want}"
                );
            }
        }
        let got_empty = resize(&empty, 2, 2, false);
        let want_empty = reference_resize(&empty, 2, 2, false);
        assert_eq!(
            (got_empty.width, got_empty.height, got_empty.data),
            (want_empty.width, want_empty.height, want_empty.data)
        );
    }
}

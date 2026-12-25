use std::{io::Cursor, sync::Arc};

use image::{ImageDecoder, metadata::Orientation};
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

pub fn convert_alpha(data: &mut [u8], source_premultiplied: bool, destination_premultiplied: bool) {
    if source_premultiplied == destination_premultiplied {
        return;
    }
    for px in data.as_chunks_mut::<4>().0 {
        let alpha = u32::from(px[3]);
        for c in &mut px[..3] {
            let value = u32::from(*c);
            *c = if destination_premultiplied {
                premultiply(value, alpha)
            } else {
                unpremultiply(value, alpha)
            };
        }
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
    #[allow(dead_code)]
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
    let mut data = vec![0u8; w as usize * h as usize * 4];
    let (img_w, img_h) = (i64::from(image.width), i64::from(image.height));
    let (cw, ch) = (i64::from(w), i64::from(h));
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
        let src_y =
            (((y as f64 + 0.5) * sh as f64) / f64::from(height) - 0.5).clamp(0.0, (sh - 1) as f64);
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

fn finish(mut image: Image, options: &Options) -> Result<ImageBitmapEntry, NativeError> {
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
    convert_alpha(&mut image.data, false, premultiplied);
    Ok(ImageBitmapEntry {
        width: image.width,
        height: image.height,
        pixels: Arc::new(image.data),
        premultiplied,
    })
}

fn load(bytes: &[u8], oriented: bool) -> image::ImageResult<image::DynamicImage> {
    let mut decoder = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()?
        .into_decoder()?;
    // why: `into_decoder` skips the allocation limit that `image::load_from_memory` checks.
    image::Limits::default().reserve(decoder.total_bytes())?;
    let orientation = oriented
        .then(|| decoder.orientation().ok())
        .flatten()
        .unwrap_or(Orientation::NoTransforms);
    let mut decoded = image::DynamicImage::from_decoder(decoder)?;
    decoded.apply_orientation(orientation);
    Ok(decoded)
}

pub fn decode_bitmap(bytes: &[u8], options: JsonValue) -> Result<ImageBitmapEntry, NativeError> {
    let options: Options = parse("ImageBitmapOptions", options)?;
    let from_image = options.image_orientation.as_deref() == Some("from-image");
    let decoded = load(bytes, from_image)
        .map_err(|e| {
            invalid_state(format!(
                "createImageBitmap: the source image could not be decoded ({e})"
            ))
        })?
        .to_rgba8();
    let (width, height) = decoded.dimensions();
    finish(
        Image {
            width,
            height,
            data: decoded.into_raw(),
        },
        &options,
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
    use super::{Image, crop, premultiply, unpremultiply};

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
}

use nsh_core::{JsonValue, prelude::*};
use smallvec::SmallVec;

use crate::{
    api::{
        buffer::BufferEntry,
        command_buffer::CommandBufferEntry,
        command_encoder::enforce_u64,
        device::DeviceEntry,
        image_bitmap::{ImageBitmapEntry, convert_pixel_alpha},
        texture::TextureEntry,
    },
    bytes::Bytes,
    convert::{Dict, FromJson, TexelCopyTextureInfo, read},
    error::{GpuErrorKind, NativeError, guard},
    pending, pump, registry,
};

struct SourceInfo {
    bitmap: u32,
    origin: wgpu::Origin3d,
    flip_y: bool,
}

impl FromJson<'_> for SourceInfo {
    fn from_json(value: &JsonValue) -> Result<Self, String> {
        let d = Dict::from_json(value)?;
        Ok(Self {
            bitmap: d.req("bitmap")?,
            origin: d.or("origin", wgpu::Origin3d::ZERO)?,
            flip_y: d.or("flipY", false)?,
        })
    }
}

struct DestInfo<'a> {
    texture: TexelCopyTextureInfo,
    color_space: Option<&'a str>,
    premultiplied_alpha: bool,
}

impl<'a> FromJson<'a> for DestInfo<'a> {
    fn from_json(value: &'a JsonValue) -> Result<Self, String> {
        let d = Dict::from_json(value)?;
        Ok(Self {
            texture: TexelCopyTextureInfo::from_json(value)?,
            color_space: d.opt("colorSpace")?,
            premultiplied_alpha: d.or("premultipliedAlpha", false)?,
        })
    }
}

const fn ln(x: f64) -> f64 {
    let bits = x.to_bits();
    let exponent = ((bits >> 52) & 0x7ff) as i64 - 1023;
    let mantissa = f64::from_bits((bits & !(0x7ff << 52)) | (1023 << 52));
    let z = (mantissa - 1.0) / (mantissa + 1.0);
    let (mut term, mut sum, mut n) = (z, 0.0, 1.0);
    while n < 80.0 {
        sum += term / n;
        term *= z * z;
        n += 2.0;
    }
    2.0 * sum + exponent as f64 * std::f64::consts::LN_2
}

const fn exp(x: f64) -> f64 {
    let k = (x / std::f64::consts::LN_2).round();
    let r = x - k * std::f64::consts::LN_2;
    let (mut term, mut sum, mut n) = (1.0, 1.0, 1.0);
    while n < 30.0 {
        term *= r / n;
        sum += term;
        n += 1.0;
    }
    sum * f64::from_bits(((k as i64 + 1023) as u64) << 52)
}

const fn exact_srgb_to_linear(v: f64) -> f64 {
    if v <= 0.04045 {
        v / 12.92
    } else {
        exp(2.4 * ln((v + 0.055) / 1.055))
    }
}

const fn exact_linear_to_srgb(v: f64) -> f64 {
    if v <= 0.003_130_8 {
        v * 12.92
    } else {
        1.055 * exp(ln(v) / 2.4) - 0.055
    }
}

const SRGB_TO_LINEAR: [f32; 256] = {
    let mut table = [0.0; 256];
    let mut i = 0;
    while i < 256 {
        table[i] = exact_srgb_to_linear(i as f64 / 255.0) as f32;
        i += 1;
    }
    table
};

const LINEAR_STEPS: usize = 4096;

const LINEAR_TO_SRGB: [u8; LINEAR_STEPS + 1] = {
    let mut table = [0; LINEAR_STEPS + 1];
    let mut i = 0;
    while i <= LINEAR_STEPS {
        let srgb = exact_linear_to_srgb(i as f64 / LINEAR_STEPS as f64) * 255.0;
        table[i] = (srgb + 0.5) as u8;
        i += 1;
    }
    table
};

fn srgb_pixel_to_display_p3(px: &mut [u8; 4]) {
    const M: [[f32; 3]; 3] = [
        [0.822_462_1, 0.177_538, 0.0],
        [0.033_194_2, 0.966_805_8, 0.0],
        [0.017_082_7, 0.072_397_4, 0.910_519_9],
    ];
    let lin = [0, 1, 2].map(|c| SRGB_TO_LINEAR[usize::from(px[c])]);
    for (c, row) in M.iter().enumerate() {
        let v = row[0] * lin[0] + row[1] * lin[1] + row[2] * lin[2];
        px[c] = LINEAR_TO_SRGB[(v.clamp(0.0, 1.0) * LINEAR_STEPS as f32).round() as usize];
    }
}

#[cfg(test)]
fn srgb_to_display_p3(data: &mut [u8]) {
    for px in data.as_chunks_mut::<4>().0 {
        srgb_pixel_to_display_p3(px);
    }
}

const fn f16_bits(v: f32) -> u16 {
    let bits = v.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exp = ((bits >> 23) & 0xff) as i32 - 127 + 15;
    let mant = bits & 0x7f_ffff;
    if exp <= 0 {
        if exp < -10 {
            return sign;
        }
        let m = (mant | 0x80_0000) >> (1 - exp);
        let round = (m & 0x1fff) > 0x1000 || ((m & 0x1fff) == 0x1000 && (m & 0x2000) != 0);
        return sign | ((m >> 13) as u16 + round as u16);
    }
    if exp >= 31 {
        return sign | 0x7c00;
    }
    let half = sign | ((exp as u16) << 10) | ((mant >> 13) as u16);
    let rest = mant & 0x1fff;
    let round = rest > 0x1000 || (rest == 0x1000 && (half & 1) == 1);
    half + round as u16
}

const U8_TO_F32: [f32; 256] = {
    let mut table = [0.0; 256];
    let mut i = 0;
    while i < 256 {
        table[i] = i as f32 / 255.0;
        i += 1;
    }
    table
};

const U8_TO_F16: [u16; 256] = {
    let mut table = [0; 256];
    let mut i = 0;
    while i < 256 {
        table[i] = f16_bits(U8_TO_F32[i]);
        i += 1;
    }
    table
};

fn texel_size(format: wgpu::TextureFormat) -> Option<usize> {
    use wgpu::TextureFormat as F;
    Some(match format {
        F::R8Unorm => 1,
        F::Rg8Unorm | F::R16Float => 2,
        F::Rgba8Unorm
        | F::Rgba8UnormSrgb
        | F::Bgra8Unorm
        | F::Bgra8UnormSrgb
        | F::Rg16Float
        | F::R32Float
        | F::Rgb10a2Unorm => 4,
        F::Rgba16Float | F::Rg32Float => 8,
        F::Rgba32Float => 16,
        _ => return None,
    })
}

fn transform_pixel(px: &mut [u8; 4], src_premul: bool, dst_premul: bool, display_p3: bool) {
    if display_p3 {
        if src_premul {
            convert_pixel_alpha(px, false);
        }
        srgb_pixel_to_display_p3(px);
        if dst_premul {
            convert_pixel_alpha(px, true);
        }
    } else if src_premul != dst_premul {
        convert_pixel_alpha(px, dst_premul);
    }
}

struct CopyRegion<'a> {
    src: &'a [u8],
    src_row: usize,
    origin_x: usize,
    origin_y: usize,
    width: usize,
    height: usize,
    flip_y: bool,
    src_premul: bool,
    dst_premul: bool,
    display_p3: bool,
}

impl CopyRegion<'_> {
    fn write(&self, out: &mut Vec<u8>, mut emit: impl FnMut(&mut Vec<u8>, [u8; 4])) {
        let row_bytes = self.width * 4;
        let start_x = self.origin_x * 4;
        let needs_transform = self.display_p3 || self.src_premul != self.dst_premul;
        for row in 0..self.height {
            let y = if self.flip_y {
                self.height - 1 - row
            } else {
                row
            };
            let start = (self.origin_y + y) * self.src_row + start_x;
            let slice = &self.src[start..start + row_bytes];
            if needs_transform {
                for p in slice.as_chunks::<4>().0 {
                    let mut px = *p;
                    transform_pixel(&mut px, self.src_premul, self.dst_premul, self.display_p3);
                    emit(out, px);
                }
            } else {
                for p in slice.as_chunks::<4>().0 {
                    emit(out, *p);
                }
            }
        }
    }
}

fn encode_region(
    flip_y: bool,
    origin: wgpu::Origin3d,
    size: (usize, usize),
    bitmap: &ImageBitmapEntry,
    format: wgpu::TextureFormat,
    dst_premul: bool,
    display_p3: bool,
) -> Option<(Vec<u8>, u32)> {
    use wgpu::TextureFormat as F;
    let bpp = texel_size(format)?;
    let (width, height) = size;
    let mut out = Vec::with_capacity(width * height * bpp);
    if width == 0 || height == 0 {
        return Some((out, bpp as u32));
    }
    let region = CopyRegion {
        src: &bitmap.pixels,
        src_row: bitmap.width as usize * 4,
        origin_x: origin.x as usize,
        origin_y: origin.y as usize,
        width,
        height,
        flip_y,
        src_premul: bitmap.premultiplied,
        dst_premul,
        display_p3,
    };
    let needs_transform = display_p3 || bitmap.premultiplied != dst_premul;
    if !needs_transform && matches!(format, F::Rgba8Unorm | F::Rgba8UnormSrgb) {
        let row_bytes = width * 4;
        let start_x = region.origin_x * 4;
        for row in 0..height {
            let y = if flip_y { height - 1 - row } else { row };
            let start = (region.origin_y + y) * region.src_row + start_x;
            out.extend_from_slice(&region.src[start..start + row_bytes]);
        }
        return Some((out, bpp as u32));
    }
    match format {
        F::Rgba8Unorm | F::Rgba8UnormSrgb => {
            region.write(&mut out, |out, p| out.extend_from_slice(&p));
        }
        F::Bgra8Unorm | F::Bgra8UnormSrgb => {
            region.write(&mut out, |out, p| {
                out.extend_from_slice(&[p[2], p[1], p[0], p[3]]);
            });
        }
        F::R8Unorm => {
            region.write(&mut out, |out, p| out.push(p[0]));
        }
        F::Rg8Unorm => {
            region.write(&mut out, |out, p| out.extend_from_slice(&[p[0], p[1]]));
        }
        F::R16Float => {
            region.write(&mut out, |out, p| {
                out.extend_from_slice(&U8_TO_F16[usize::from(p[0])].to_le_bytes());
            });
        }
        F::Rg16Float => {
            region.write(&mut out, |out, p| {
                for c in [p[0], p[1]] {
                    out.extend_from_slice(&U8_TO_F16[usize::from(c)].to_le_bytes());
                }
            });
        }
        F::Rgba16Float => {
            region.write(&mut out, |out, p| {
                for c in p {
                    out.extend_from_slice(&U8_TO_F16[usize::from(c)].to_le_bytes());
                }
            });
        }
        F::R32Float => {
            region.write(&mut out, |out, p| {
                out.extend_from_slice(&U8_TO_F32[usize::from(p[0])].to_le_bytes());
            });
        }
        F::Rg32Float => {
            region.write(&mut out, |out, p| {
                for c in [p[0], p[1]] {
                    out.extend_from_slice(&U8_TO_F32[usize::from(c)].to_le_bytes());
                }
            });
        }
        F::Rgba32Float => {
            region.write(&mut out, |out, p| {
                for c in p {
                    out.extend_from_slice(&U8_TO_F32[usize::from(c)].to_le_bytes());
                }
            });
        }
        F::Rgb10a2Unorm => {
            region.write(&mut out, |out, p| {
                let ten = |v: u8| (U8_TO_F32[usize::from(v)] * 1023.0).round() as u32;
                let two = (U8_TO_F32[usize::from(p[3])] * 3.0).round() as u32;
                let packed = ten(p[0]) | (ten(p[1]) << 10) | (ten(p[2]) << 20) | (two << 30);
                out.extend_from_slice(&packed.to_le_bytes());
            });
        }
        _ => return None,
    }
    Some((out, bpp as u32))
}

fn can_copy_directly(
    flip_y: bool,
    origin: wgpu::Origin3d,
    size: (u32, u32),
    bitmap: &ImageBitmapEntry,
    dst_format: wgpu::TextureFormat,
    dst_premul: bool,
    dst_color_space: Option<&str>,
) -> bool {
    !flip_y
        && origin.x == 0
        && origin.y == 0
        && size == (bitmap.width, bitmap.height)
        && dst_color_space != Some("display-p3")
        && bitmap.premultiplied == dst_premul
        && matches!(
            dst_format,
            wgpu::TextureFormat::Rgba8Unorm | wgpu::TextureFormat::Rgba8UnormSrgb
        )
}

#[module]
pub struct WgpuQueue;

#[module]
impl WgpuQueue {
    pub fn submit(device: u32, command_buffers: Vec<u32>) -> Result<(), String> {
        guard(|| {
            let entry = DeviceEntry::get(device)?;
            let mut buffers: SmallVec<[wgpu::CommandBuffer; 4]> =
                SmallVec::with_capacity(command_buffers.len());
            let mut invalid = None;
            for id in &command_buffers {
                let taken = registry::with_mut::<CommandBufferEntry, _>(*id, |cb| {
                    (cb.device, cb.buffer.take())
                })
                .ok();
                match taken {
                    Some((d, Some(buffer))) if d == device => buffers.push(buffer),
                    Some((_, Some(_))) => {
                        invalid.get_or_insert(format!(
                            "command buffer {id} belongs to another device"
                        ));
                    }
                    _ => {
                        invalid.get_or_insert(format!(
                            "command buffer {id} is invalid or was submitted before"
                        ));
                    }
                }
            }
            if let Some(message) = invalid {
                entry.report(GpuErrorKind::Validation, format!("submit: {message}"));
                return Ok(());
            }
            crate::instance::submit(&entry.queue, buffers);
            pump::submitted(&entry.device, &entry.submits);
            Ok(())
        })
    }

    pub fn write_buffer(
        device: u32,
        buffer: u32,
        buffer_offset: f64,
        data: Bytes,
    ) -> Result<(), String> {
        guard(|| {
            let entry = DeviceEntry::get(device)?;
            let offset = enforce_u64("bufferOffset", buffer_offset)?;
            let target = registry::get::<BufferEntry>(buffer)?;
            let size = data.0.len() as u64;
            if !offset.is_multiple_of(4)
                || !size.is_multiple_of(4)
                || offset
                    .checked_add(size)
                    .is_none_or(|end| end > target.buffer.size())
            {
                entry.report(
                    GpuErrorKind::Validation,
                    format!(
                        "writeBuffer: [{offset}, {}) must start and end at multiples of 4 inside {} bytes",
                        offset.saturating_add(size),
                        target.buffer.size()
                    ),
                );
                return Ok(());
            }
            if !target.buffer.usage().contains(wgpu::BufferUsages::COPY_DST) {
                entry.report(
                    GpuErrorKind::Validation,
                    "writeBuffer: the buffer's usage has no COPY_DST",
                );
                return Ok(());
            }
            if size > 0 {
                entry.queue.write_buffer(&target.buffer, offset, &data.0);
            }
            Ok(())
        })
    }

    pub fn on_submitted_work_done(device: u32) -> Result<u32, String> {
        guard(|| {
            let entry = DeviceEntry::get(device)?;
            let (ticket, slot) = pending::start(&entry.device);
            entry
                .queue
                .on_submitted_work_done(move || pending::fill(&slot, Ok(())));
            Ok(ticket)
        })
    }

    pub fn write_texture(
        device: u32,
        destination: JsonValue,
        data: Bytes,
        data_layout: JsonValue,
        size: JsonValue,
    ) -> Result<(), String> {
        guard(|| {
            let entry = DeviceEntry::get(device)?;
            let destination: TexelCopyTextureInfo = read("GPUTexelCopyTextureInfo", &destination)?;
            let layout: wgpu::TexelCopyBufferLayout =
                read("GPUTexelCopyBufferLayout", &data_layout)?;
            let size: wgpu::Extent3d = read("GPUExtent3D", &size)?;
            let texture =
                registry::with(destination.texture, |t: &TextureEntry| t.texture.clone())?;
            if layout.offset > data.0.len() as u64 {
                entry.report(
                    GpuErrorKind::Validation,
                    format!(
                        "writeTexture: dataLayout.offset {} is past the data's {} bytes",
                        layout.offset,
                        data.0.len()
                    ),
                );
                return Ok(());
            }
            entry.queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &texture,
                    mip_level: destination.mip_level,
                    origin: destination.origin,
                    aspect: destination.aspect,
                },
                &data.0,
                layout,
                size,
            );
            Ok(())
        })
    }

    pub fn copy_external_image_to_texture(
        device: u32,
        source: JsonValue,
        destination: JsonValue,
        copy_size: JsonValue,
    ) -> Result<(), String> {
        guard(|| {
            let entry = DeviceEntry::get(device)?;
            let source: SourceInfo = read("GPUCopyExternalImageSourceInfo", &source)?;
            let destination: DestInfo = read("GPUCopyExternalImageDestInfo", &destination)?;
            let size: wgpu::Extent3d = read("GPUExtent3D", &copy_size)?;
            let origin = source.origin;
            if origin.z != 0 {
                return Err(NativeError::type_error("source.origin is a GPUOrigin2D"));
            }
            let bitmap = registry::get::<ImageBitmapEntry>(source.bitmap)?;
            if u64::from(origin.x) + u64::from(size.width) > u64::from(bitmap.width)
                || u64::from(origin.y) + u64::from(size.height) > u64::from(bitmap.height)
                || size.depth_or_array_layers > 1
            {
                return Err(NativeError::operation(format!(
                    "copyExternalImageToTexture: the source copy region ({}, {}) + {} x {} x {} is outside the {} x {} ImageBitmap",
                    origin.x,
                    origin.y,
                    size.width,
                    size.height,
                    size.depth_or_array_layers,
                    bitmap.width,
                    bitmap.height
                )));
            }
            let texture = registry::with(destination.texture.texture, |t: &TextureEntry| {
                t.texture.clone()
            })?;
            let needed = wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_DST;
            let problem = if !texture.usage().contains(needed) {
                Some(
                    "the destination texture's usage must include RENDER_ATTACHMENT and COPY_DST"
                        .to_owned(),
                )
            } else if texture.sample_count() != 1 {
                Some("the destination texture must not be multisampled".to_owned())
            } else if !matches!(
                destination.color_space,
                None | Some("srgb") | Some("display-p3")
            ) {
                return Err(NativeError::type_error(format!(
                    "'{}' is not a valid PredefinedColorSpace",
                    destination.color_space.unwrap_or_default()
                )));
            } else {
                None
            };
            if let Some(problem) = problem {
                entry.report(
                    GpuErrorKind::Validation,
                    format!("copyExternalImageToTexture: {problem}"),
                );
                return Ok(());
            }
            let (w, h) = (size.width as usize, size.height as usize);
            let format = texture.format();
            if size.depth_or_array_layers == 1
                && can_copy_directly(
                    source.flip_y,
                    origin,
                    (size.width, size.height),
                    &bitmap,
                    format,
                    destination.premultiplied_alpha,
                    destination.color_space,
                )
            {
                if w == 0 || h == 0 {
                    return Ok(());
                }
                let required = u64::from(bitmap.width) * u64::from(bitmap.height) * 4;
                if let Some(bytes_per_row) = bitmap.width.checked_mul(4)
                    && bitmap.pixels.len() as u64 >= required
                {
                    entry.queue.write_texture(
                        wgpu::TexelCopyTextureInfo {
                            texture: &texture,
                            mip_level: destination.texture.mip_level,
                            origin: destination.texture.origin,
                            aspect: destination.texture.aspect,
                        },
                        &bitmap.pixels,
                        wgpu::TexelCopyBufferLayout {
                            offset: 0,
                            bytes_per_row: Some(bytes_per_row),
                            rows_per_image: Some(bitmap.height),
                        },
                        wgpu::Extent3d {
                            width: bitmap.width,
                            height: bitmap.height,
                            depth_or_array_layers: 1,
                        },
                    );
                    return Ok(());
                }
            }
            let Some((texels, texel_size)) = encode_region(
                source.flip_y,
                origin,
                (w, h),
                &bitmap,
                format,
                destination.premultiplied_alpha,
                destination.color_space == Some("display-p3"),
            ) else {
                entry.report(
                    GpuErrorKind::Validation,
                    format!(
                        "copyExternalImageToTexture: {:?} is not a format it can copy into",
                        texture.format()
                    ),
                );
                return Ok(());
            };
            if w == 0 || h == 0 {
                return Ok(());
            }
            entry.queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &texture,
                    mip_level: destination.texture.mip_level,
                    origin: destination.texture.origin,
                    aspect: destination.texture.aspect,
                },
                &texels,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(size.width * texel_size),
                    rows_per_image: Some(size.height),
                },
                size,
            );
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn halves_round_trip_the_values_a_byte_holds() {
        assert_eq!(f16_bits(0.0), 0);
        assert_eq!(f16_bits(1.0), 0x3c00);
        assert_eq!(f16_bits(0.5), 0x3800);
        assert_eq!(f16_bits(-2.0), 0xc000);
        let h = f16_bits(1.0 / 255.0);
        let exp = ((h >> 10) & 0x1f) as i32;
        let mant = f32::from(h & 0x3ff);
        let back = 2f32.powi(exp - 15) * (1.0 + mant / 1024.0);
        assert!((back - 1.0 / 255.0).abs() < 1e-5, "{back}");
    }

    fn srgb_to_linear(v: f32) -> f32 {
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    }

    fn linear_to_srgb(v: f32) -> f32 {
        if v <= 0.003_130_8 {
            v * 12.92
        } else {
            1.055 * v.powf(1.0 / 2.4) - 0.055
        }
    }

    fn reference_display_p3(data: &mut [u8]) {
        const M: [[f32; 3]; 3] = [
            [0.822_462_1, 0.177_538, 0.0],
            [0.033_194_2, 0.966_805_8, 0.0],
            [0.017_082_7, 0.072_397_4, 0.910_519_9],
        ];
        for px in data.as_chunks_mut::<4>().0 {
            let lin = [0, 1, 2].map(|c| srgb_to_linear(f32::from(px[c]) / 255.0));
            for (c, row) in M.iter().enumerate() {
                let v = row[0] * lin[0] + row[1] * lin[1] + row[2] * lin[2];
                px[c] = (linear_to_srgb(v.clamp(0.0, 1.0)) * 255.0).round() as u8;
            }
        }
    }

    #[test]
    fn the_srgb_tables_stay_within_one_step_of_powf() {
        for (i, linear) in SRGB_TO_LINEAR.iter().enumerate() {
            let reference = srgb_to_linear(i as f32 / 255.0);
            assert!((linear - reference).abs() <= reference * 1e-6 + 1e-9, "{i}");
        }
        for i in 0..=1_000_000 {
            let v = i as f32 / 1_000_000.0;
            let reference = (linear_to_srgb(v) * 255.0).round();
            let table = f32::from(LINEAR_TO_SRGB[(v * LINEAR_STEPS as f32).round() as usize]);
            assert!(
                (table - reference).abs() <= 1.0,
                "{v}: {table} vs {reference}"
            );
        }
        let mut pixels = Vec::new();
        for r in (0..=255u8).step_by(3) {
            for g in (0..=255u8).step_by(3) {
                for b in (0..=255u8).step_by(3) {
                    pixels.extend([r, g, b, 255]);
                }
            }
        }
        let mut expected = pixels.clone();
        reference_display_p3(&mut expected);
        srgb_to_display_p3(&mut pixels);
        for (got, want) in pixels.iter().zip(&expected) {
            assert!(got.abs_diff(*want) <= 1, "{got} vs {want}");
        }
    }

    fn reference_encode_region(
        flip_y: bool,
        origin: wgpu::Origin3d,
        size: (usize, usize),
        bitmap: &ImageBitmapEntry,
        format: wgpu::TextureFormat,
        dst_premul: bool,
        display_p3: bool,
    ) -> Option<(Vec<u8>, u32)> {
        use wgpu::TextureFormat as F;
        let (w, h) = size;
        let src_row = bitmap.width as usize * 4;
        let mut staged = vec![0u8; w * h * 4];
        for row in 0..h {
            let src_y = origin.y as usize + if flip_y { h - 1 - row } else { row };
            let start = src_y * src_row + origin.x as usize * 4;
            staged[row * w * 4..(row + 1) * w * 4]
                .copy_from_slice(&bitmap.pixels[start..start + w * 4]);
        }
        if display_p3 {
            crate::api::image_bitmap::convert_alpha(&mut staged, bitmap.premultiplied, false);
            reference_display_p3(&mut staged);
            crate::api::image_bitmap::convert_alpha(&mut staged, false, dst_premul);
        } else {
            crate::api::image_bitmap::convert_alpha(&mut staged, bitmap.premultiplied, dst_premul);
        }
        let unit = |v: u8| f32::from(v) / 255.0;
        let texel_size = match format {
            F::Rgba8Unorm | F::Rgba8UnormSrgb => return Some((staged, 4)),
            F::Bgra8Unorm | F::Bgra8UnormSrgb => {
                crate::bytes::swap_red_blue(&mut staged);
                return Some((staged, 4));
            }
            F::R8Unorm => 1,
            F::Rg8Unorm | F::R16Float => 2,
            F::Rg16Float | F::R32Float | F::Rgb10a2Unorm => 4,
            F::Rgba16Float | F::Rg32Float => 8,
            F::Rgba32Float => 16,
            _ => return None,
        };
        let pixels = staged.as_chunks::<4>().0.iter();
        let mut bytes = Vec::with_capacity(pixels.len() * texel_size);
        match format {
            F::R8Unorm => bytes.extend(pixels.map(|p| p[0])),
            F::Rg8Unorm => bytes.extend(pixels.flat_map(|p| [p[0], p[1]])),
            F::R16Float => bytes.extend(pixels.flat_map(|p| f16_bits(unit(p[0])).to_le_bytes())),
            F::Rg16Float => bytes.extend(
                pixels
                    .flat_map(|p| [p[0], p[1]].map(|v| f16_bits(unit(v)).to_le_bytes()))
                    .flatten(),
            ),
            F::Rgba16Float => bytes.extend(
                pixels
                    .flat_map(|p| [p[0], p[1], p[2], p[3]].map(|v| f16_bits(unit(v)).to_le_bytes()))
                    .flatten(),
            ),
            F::R32Float => bytes.extend(pixels.flat_map(|p| unit(p[0]).to_le_bytes())),
            F::Rg32Float => bytes.extend(
                pixels
                    .flat_map(|p| [p[0], p[1]].map(|v| unit(v).to_le_bytes()))
                    .flatten(),
            ),
            F::Rgba32Float => bytes.extend(
                pixels
                    .flat_map(|p| [p[0], p[1], p[2], p[3]].map(|v| unit(v).to_le_bytes()))
                    .flatten(),
            ),
            _ => bytes.extend(pixels.flat_map(|p| {
                let ten = |v: u8| ((f32::from(v) / 255.0) * 1023.0).round() as u32;
                let two = ((f32::from(p[3]) / 255.0) * 3.0).round() as u32;
                (ten(p[0]) | (ten(p[1]) << 10) | (ten(p[2]) << 20) | (two << 30)).to_le_bytes()
            })),
        }
        Some((bytes, texel_size as u32))
    }

    #[test]
    fn u8_float_tables_match_runtime_conversion() {
        for i in 0..=255u8 {
            let expected_f32 = f32::from(i) / 255.0;
            assert_eq!(
                U8_TO_F32[usize::from(i)].to_bits(),
                expected_f32.to_bits(),
                "{i}"
            );
            assert_eq!(U8_TO_F16[usize::from(i)], f16_bits(expected_f32), "{i}");
        }
    }

    #[test]
    fn fused_encode_region_matches_multi_pass_reference() {
        use wgpu::TextureFormat as F;
        let straight_pixels = vec![
            10, 20, 30, 0, 255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 200, 100, 50, 255, 180,
            90, 45, 128, 17, 34, 51, 64, 240, 120, 60, 192, 128, 255, 0, 255, 5, 10, 15, 255, 100,
            100, 100, 255, 90, 60, 30, 128, 12, 24, 36, 0, 255, 255, 255, 255, 70, 80, 90, 255, 1,
            2, 3, 255, 4, 5, 6, 255, 7, 8, 9, 255, 10, 11, 12, 255, 13, 14, 15, 255,
        ];
        let mut premul_pixels = straight_pixels.clone();
        crate::api::image_bitmap::convert_alpha(&mut premul_pixels, false, true);
        let origin = wgpu::Origin3d { x: 1, y: 1, z: 0 };
        let formats = [
            F::Rgba8Unorm,
            F::Rgba8UnormSrgb,
            F::Bgra8Unorm,
            F::Bgra8UnormSrgb,
            F::R8Unorm,
            F::Rg8Unorm,
            F::R16Float,
            F::Rg16Float,
            F::Rgba16Float,
            F::R32Float,
            F::Rg32Float,
            F::Rgba32Float,
            F::Rgb10a2Unorm,
        ];
        for (src_premul, pixels) in [(false, &straight_pixels), (true, &premul_pixels)] {
            let bitmap = ImageBitmapEntry {
                width: 5,
                height: 4,
                pixels: std::sync::Arc::new(pixels.clone()),
                premultiplied: src_premul,
            };
            for flip_y in [false, true] {
                for dst_premul in [false, true] {
                    for display_p3 in [false, true] {
                        for format in formats {
                            let (got, got_bpp) = encode_region(
                                flip_y,
                                origin,
                                (3, 2),
                                &bitmap,
                                format,
                                dst_premul,
                                display_p3,
                            )
                            .expect("supported format");
                            let (want, want_bpp) = reference_encode_region(
                                flip_y,
                                origin,
                                (3, 2),
                                &bitmap,
                                format,
                                dst_premul,
                                display_p3,
                            )
                            .expect("supported format");
                            assert_eq!(got_bpp, want_bpp, "{format:?}");
                            if !display_p3 {
                                assert_eq!(
                                    got, want,
                                    "{format:?} flip={flip_y} src={src_premul} dst={dst_premul}"
                                );
                                continue;
                            }
                            assert_eq!(got.len(), want.len());
                            let case = format!(
                                "{format:?} flip={flip_y} src={src_premul} dst={dst_premul}"
                            );
                            match format {
                                F::R16Float | F::Rg16Float | F::Rgba16Float => {
                                    let decode = |h: u16| {
                                        let e = ((h >> 10) & 0x1f) as i32;
                                        let m = f32::from(h & 0x3ff);
                                        if e == 0 {
                                            m / 1024.0 * 2f32.powi(-14)
                                        } else {
                                            2f32.powi(e - 15) * (1.0 + m / 1024.0)
                                        }
                                    };
                                    let got_h = got.as_chunks::<2>().0;
                                    let want_h = want.as_chunks::<2>().0;
                                    for (g, w) in got_h.iter().zip(want_h) {
                                        let gh = u16::from_le_bytes(*g);
                                        let wh = u16::from_le_bytes(*w);
                                        assert!(
                                            (decode(gh) - decode(wh)).abs() <= 1.0 / 255.0 + 1e-3,
                                            "{case}: {gh:#x} vs {wh:#x}"
                                        );
                                    }
                                }
                                F::R32Float | F::Rg32Float | F::Rgba32Float => {
                                    let got_f = got.as_chunks::<4>().0;
                                    let want_f = want.as_chunks::<4>().0;
                                    for (g, w) in got_f.iter().zip(want_f) {
                                        let gf = f32::from_le_bytes(*g);
                                        let wf = f32::from_le_bytes(*w);
                                        assert!(
                                            (gf - wf).abs() <= 1.0 / 255.0 + 1e-6,
                                            "{case}: {gf} vs {wf}"
                                        );
                                    }
                                }
                                F::Rgb10a2Unorm => {
                                    let got_u = got.as_chunks::<4>().0;
                                    let want_u = want.as_chunks::<4>().0;
                                    for (g, w) in got_u.iter().zip(want_u) {
                                        let gv = u32::from_le_bytes(*g);
                                        let wv = u32::from_le_bytes(*w);
                                        for shift in [0, 10, 20] {
                                            let gc = (gv >> shift) & 0x3ff;
                                            let wc = (wv >> shift) & 0x3ff;
                                            assert!(
                                                gc.abs_diff(wc) <= 5,
                                                "{case} shift={shift}: {gc} vs {wc}"
                                            );
                                        }
                                        assert_eq!(gv >> 30, wv >> 30);
                                    }
                                }
                                _ => {
                                    for (g, w) in got.iter().zip(&want) {
                                        assert!(g.abs_diff(*w) <= 1, "{case}: {g} vs {w}");
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        let bitmap = ImageBitmapEntry {
            width: 5,
            height: 4,
            pixels: std::sync::Arc::new(straight_pixels),
            premultiplied: false,
        };
        let empty = encode_region(false, origin, (0, 0), &bitmap, F::Rgba8Uint, false, false);
        assert!(empty.is_none());
        let bad = encode_region(false, origin, (2, 1), &bitmap, F::Rgba8Uint, false, false);
        assert!(bad.is_none());
        assert_eq!(
            encode_region(false, origin, (0, 2), &bitmap, F::Bgra8Unorm, false, false),
            Some((Vec::new(), 4))
        );
        assert_eq!(
            encode_region(false, origin, (2, 0), &bitmap, F::Bgra8Unorm, false, false),
            Some((Vec::new(), 4))
        );
    }

    #[test]
    fn srgb_white_and_black_stay_in_display_p3() {
        let mut px = [255, 255, 255, 255, 0, 0, 0, 255, 255, 0, 0, 255];
        srgb_to_display_p3(&mut px);
        assert_eq!(&px[..8], &[255, 255, 255, 255, 0, 0, 0, 255]);
        assert!(px[8] < 255 && px[9] > 0, "{px:?}");
    }

    #[test]
    fn can_copy_directly_checks_every_fast_path_condition() {
        let bitmap = |premultiplied| ImageBitmapEntry {
            width: 4,
            height: 2,
            pixels: std::sync::Arc::new(vec![0; 4 * 2 * 4]),
            premultiplied,
        };
        let straight = bitmap(false);
        let premul = bitmap(true);
        let zero = wgpu::Origin3d::ZERO;
        let rgba = wgpu::TextureFormat::Rgba8Unorm;
        let rgba_srgb = wgpu::TextureFormat::Rgba8UnormSrgb;

        let origin_x = wgpu::Origin3d { x: 1, y: 0, z: 0 };
        let origin_y = wgpu::Origin3d { x: 0, y: 1, z: 0 };
        let p3 = Some("display-p3");

        assert!(can_copy_directly(
            false,
            zero,
            (4, 2),
            &straight,
            rgba,
            false,
            None
        ));
        assert!(can_copy_directly(
            false,
            zero,
            (4, 2),
            &straight,
            rgba,
            false,
            Some("srgb")
        ));
        assert!(can_copy_directly(
            false,
            zero,
            (4, 2),
            &straight,
            rgba_srgb,
            false,
            None
        ));
        assert!(can_copy_directly(
            false,
            zero,
            (4, 2),
            &premul,
            rgba,
            true,
            None
        ));
        assert!(!can_copy_directly(
            true,
            zero,
            (4, 2),
            &straight,
            rgba,
            false,
            None
        ));
        assert!(!can_copy_directly(
            false,
            origin_x,
            (4, 2),
            &straight,
            rgba,
            false,
            None
        ));
        assert!(!can_copy_directly(
            false,
            origin_y,
            (4, 2),
            &straight,
            rgba,
            false,
            None
        ));
        assert!(!can_copy_directly(
            false,
            zero,
            (2, 2),
            &straight,
            rgba,
            false,
            None
        ));
        assert!(!can_copy_directly(
            false,
            zero,
            (4, 1),
            &straight,
            rgba,
            false,
            None
        ));
        assert!(!can_copy_directly(
            false,
            zero,
            (4, 2),
            &straight,
            rgba,
            false,
            p3
        ));
        assert!(!can_copy_directly(
            false,
            zero,
            (4, 2),
            &straight,
            rgba,
            true,
            None
        ));
        assert!(!can_copy_directly(
            false,
            zero,
            (4, 2),
            &premul,
            rgba,
            false,
            None
        ));
        for format in [
            wgpu::TextureFormat::Bgra8Unorm,
            wgpu::TextureFormat::Bgra8UnormSrgb,
            wgpu::TextureFormat::Rgba16Float,
            wgpu::TextureFormat::R8Unorm,
        ] {
            assert!(!can_copy_directly(
                false,
                zero,
                (4, 2),
                &straight,
                format,
                false,
                None
            ));
        }
    }
}

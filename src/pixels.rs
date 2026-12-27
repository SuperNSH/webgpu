use nsh_core::JsonValue;

use crate::error::NativeError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PixelFormat {
    Bgra8,
    Rgba8,
    Rgba16Float,
    Nv12,
}

impl PixelFormat {
    pub(crate) fn parse(name: &str) -> Result<Self, NativeError> {
        match name {
            "bgra8" | "bgra8unorm" => Ok(Self::Bgra8),
            "rgba8" | "rgba8unorm" => Ok(Self::Rgba8),
            "rgbaf16" | "rgba16float" => Ok(Self::Rgba16Float),
            "nv12" => Ok(Self::Nv12),
            other => Err(NativeError::type_error(format!(
                "'{other}' is not a native buffer pixel format"
            ))),
        }
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Bgra8 => "bgra8",
            Self::Rgba8 => "rgba8",
            Self::Rgba16Float => "rgbaf16",
            Self::Nv12 => "nv12",
        }
    }

    pub(crate) fn len(self, width: u32, height: u32) -> usize {
        let (w, h) = (width as usize, height as usize);
        match self {
            Self::Bgra8 | Self::Rgba8 => w * h * 4,
            Self::Rgba16Float => w * h * 8,
            Self::Nv12 => w * h + w.div_ceil(2) * h.div_ceil(2) * 2,
        }
    }

    pub(crate) fn check(self, width: u32, height: u32, data: &[u8]) -> Result<(), NativeError> {
        if width == 0 || height == 0 || width > 16384 || height > 16384 {
            return Err(NativeError::type_error(format!(
                "a {width} x {height} native buffer is outside 1 to 16384"
            )));
        }
        let want = self.len(width, height);
        if data.len() != want {
            return Err(NativeError::type_error(format!(
                "a {width} x {height} {} frame has {want} bytes, not {}",
                self.name(),
                data.len()
            )));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Yuv {
    luma: Option<(f32, f32)>,
    full: bool,
}

impl Yuv {
    pub(crate) fn from_json(space: &JsonValue) -> Self {
        let text = |key: &str| space.get(key).and_then(JsonValue::as_str);
        let luma = match text("matrix") {
            Some("identity") => None,
            Some("rec601") => Some((0.299, 0.114)),
            Some("rec2020") => Some((0.2627, 0.0593)),
            _ => Some((0.2126, 0.0722)),
        };
        Self {
            luma,
            full: matches!(text("range"), Some("full" | "identity")),
        }
    }

    fn rgb(self, y: u8, cb: u8, cr: u8) -> [u8; 3] {
        let Some((kr, kb)) = self.luma else {
            return [cr, y, cb];
        };
        let (y, cb, cr) = (f32::from(y), f32::from(cb) - 128.0, f32::from(cr) - 128.0);
        let (y, cb, cr) = if self.full {
            (y / 255.0, cb / 255.0, cr / 255.0)
        } else {
            ((y - 16.0) / 219.0, cb / 224.0, cr / 224.0)
        };
        let r = y + 2.0 * (1.0 - kr) * cr;
        let b = y + 2.0 * (1.0 - kb) * cb;
        let g = (y - kr * r - kb * b) / (1.0 - kr - kb);
        [r, g, b].map(|c| (c.clamp(0.0, 1.0) * 255.0).round() as u8)
    }
}

fn half(bits: u16) -> f32 {
    let sign = if bits & 0x8000 == 0 { 1.0 } else { -1.0 };
    let exponent = i32::from((bits >> 10) & 0x1f);
    let fraction = f32::from(bits & 0x3ff) / 1024.0;
    match exponent {
        0 => sign * fraction * 2.0_f32.powi(-14),
        31 if fraction == 0.0 => sign * f32::INFINITY,
        31 => f32::NAN,
        _ => sign * (1.0 + fraction) * 2.0_f32.powi(exponent - 15),
    }
}

pub(crate) fn to_rgba8(
    format: PixelFormat,
    width: u32,
    height: u32,
    data: &[u8],
    yuv: Yuv,
) -> Vec<u8> {
    match format {
        PixelFormat::Rgba8 => data.to_vec(),
        PixelFormat::Bgra8 => data
            .as_chunks::<4>()
            .0
            .iter()
            .flat_map(|p| [p[2], p[1], p[0], p[3]])
            .collect(),
        PixelFormat::Rgba16Float => data
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| (half(u16::from_le_bytes(*c)).clamp(0.0, 1.0) * 255.0).round() as u8)
            .collect(),
        PixelFormat::Nv12 => {
            let (w, h) = (width as usize, height as usize);
            let (luma, chroma) = data.split_at(w * h);
            let row = w.div_ceil(2) * 2;
            let mut out = Vec::with_capacity(w * h * 4);
            for y in 0..h {
                for x in 0..w {
                    let at = (y / 2) * row + (x / 2) * 2;
                    out.extend(yuv.rgb(luma[y * w + x], chroma[at], chroma[at + 1]));
                    out.push(255);
                }
            }
            out
        }
    }
}

pub(crate) fn orient(
    rgba: &[u8],
    width: u32,
    height: u32,
    rotation: u32,
    mirrored: bool,
) -> (Vec<u8>, u32, u32) {
    let (w, h) = (width as usize, height as usize);
    let (ow, oh) = if rotation % 180 == 90 { (h, w) } else { (w, h) };
    let mut out = Vec::with_capacity(rgba.len());
    for y in 0..oh {
        for x in 0..ow {
            let (mut sx, sy) = match rotation {
                90 => (y, h - 1 - x),
                180 => (w - 1 - x, h - 1 - y),
                270 => (w - 1 - y, x),
                _ => (x, y),
            };
            if mirrored {
                sx = w - 1 - sx;
            }
            let at = (sy * w + sx) * 4;
            out.extend_from_slice(&rgba[at..at + 4]);
        }
    }
    (out, ow as u32, oh as u32)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn bt709_narrow_red_and_green_convert_back() {
        let yuv = Yuv::from_json(&json!(null));
        let data = [63, 63, 63, 63, 102, 240];
        let red = to_rgba8(PixelFormat::Nv12, 2, 2, &data, yuv);
        assert!(
            red[0] >= 254 && red[1] <= 1 && red[2] <= 1 && red[3] == 255,
            "{red:?}"
        );
        let green = to_rgba8(PixelFormat::Nv12, 2, 2, &[173, 173, 173, 173, 42, 26], yuv);
        assert!(
            green[0] <= 1 && green[1] >= 254 && green[2] <= 1,
            "{green:?}"
        );
    }

    #[test]
    fn the_matrix_and_range_are_read_from_the_color_space() {
        let identity = Yuv::from_json(&json!({ "matrix": "identity" }));
        assert_eq!(identity.rgb(1, 2, 3), [3, 1, 2]);
        let full = Yuv::from_json(&json!({ "matrix": "rec601", "range": "full" }));
        assert_eq!(full.rgb(255, 128, 128), [255, 255, 255]);
        assert_eq!(full.rgb(16, 128, 128), [16, 16, 16]);
    }

    #[test]
    fn orientation_turns_clockwise_and_mirrors_the_source() {
        let pixels: Vec<u8> = (1..=4).flat_map(|i| [i; 4]).collect();
        let first = |data: &[u8]| data.chunks(4).map(|p| p[0]).collect::<Vec<_>>();
        assert_eq!(first(&orient(&pixels, 2, 2, 90, false).0), [3, 1, 4, 2]);
        assert_eq!(first(&orient(&pixels, 2, 2, 180, false).0), [4, 3, 2, 1]);
        assert_eq!(first(&orient(&pixels, 2, 2, 270, false).0), [2, 4, 1, 3]);
        assert_eq!(first(&orient(&pixels, 2, 2, 0, true).0), [2, 1, 4, 3]);
        let (_, w, h) = orient(&pixels, 4, 1, 90, false);
        assert_eq!((w, h), (1, 4));
    }

    #[test]
    fn half_floats_clamp_to_bytes() {
        let data: Vec<u8> = [0x3c00u16, 0x3800, 0x0000, 0x4000]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect();
        let yuv = Yuv::from_json(&json!(null));
        assert_eq!(
            to_rgba8(PixelFormat::Rgba16Float, 1, 1, &data, yuv),
            [255, 128, 0, 255]
        );
        assert!(PixelFormat::Rgba8.check(1, 1, &[0; 3]).is_err());
        assert_eq!(PixelFormat::Nv12.len(3, 3), 17);
    }
}

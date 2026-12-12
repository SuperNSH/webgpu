use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Map, Value as JsonValue};

use crate::{error::NativeError, registry::Id};

pub(crate) fn parse<T: DeserializeOwned>(what: &str, value: JsonValue) -> Result<T, NativeError> {
    let value = if value.is_null() {
        JsonValue::Object(Map::new())
    } else {
        value
    };
    serde_json::from_value(value).map_err(|e| NativeError::type_error(format!("{what}: {e}")))
}

pub(crate) fn read<'a, T: FromJson<'a>>(
    what: &str,
    value: &'a JsonValue,
) -> Result<T, NativeError> {
    T::from_json(value).map_err(|e| NativeError::type_error(format!("{what}: {e}")))
}

pub(crate) trait FromJson<'a>: Sized {
    fn from_json(value: &'a JsonValue) -> Result<Self, String>;
}

fn unexpected(value: &JsonValue) -> String {
    match value {
        JsonValue::Null => "null".into(),
        JsonValue::Bool(b) => format!("boolean `{b}`"),
        JsonValue::Number(n) => format!("number `{n}`"),
        JsonValue::String(s) => format!("string {s:?}"),
        JsonValue::Array(_) => "sequence".into(),
        JsonValue::Object(_) => "map".into(),
    }
}

pub(crate) fn invalid(value: &JsonValue, expected: &str) -> String {
    format!("invalid type: {}, expected {expected}", unexpected(value))
}

pub(crate) fn unknown_variant(value: &str, expected: &[&str]) -> String {
    format!("unknown variant `{value}`, expected one of {expected:?}")
}

#[derive(Clone, Copy)]
pub(crate) struct Dict<'a>(Option<&'a Map<String, JsonValue>>);

impl<'a> FromJson<'a> for Dict<'a> {
    fn from_json(value: &'a JsonValue) -> Result<Self, String> {
        match value {
            JsonValue::Null => Ok(Self(None)),
            JsonValue::Object(map) => Ok(Self(Some(map))),
            other => Err(invalid(other, "a dictionary")),
        }
    }
}

impl<'a> Dict<'a> {
    fn raw(self, key: &str) -> Option<&'a JsonValue> {
        self.0?.get(key)
    }

    pub(crate) fn req<T: FromJson<'a>>(self, key: &str) -> Result<T, String> {
        match self.raw(key) {
            None => Err(format!("missing field `{key}`")),
            Some(value) => T::from_json(value).map_err(|e| format!("{key}: {e}")),
        }
    }

    pub(crate) fn opt<T: FromJson<'a>>(self, key: &str) -> Result<Option<T>, String> {
        match self.raw(key) {
            None | Some(JsonValue::Null) => Ok(None),
            Some(value) => T::from_json(value)
                .map(Some)
                .map_err(|e| format!("{key}: {e}")),
        }
    }

    pub(crate) fn or<T: FromJson<'a>>(self, key: &str, default: T) -> Result<T, String> {
        match self.raw(key) {
            None => Ok(default),
            Some(value) => T::from_json(value).map_err(|e| format!("{key}: {e}")),
        }
    }
}

impl<'a, T: FromJson<'a>> FromJson<'a> for Option<T> {
    fn from_json(value: &'a JsonValue) -> Result<Self, String> {
        match value {
            JsonValue::Null => Ok(None),
            value => T::from_json(value).map(Some),
        }
    }
}

pub(crate) struct Label<'a>(pub(crate) &'a str);

impl<'a> FromJson<'a> for Label<'a> {
    fn from_json(value: &'a JsonValue) -> Result<Self, String> {
        Dict::from_json(value)?.or("label", "").map(Self)
    }
}

impl<'a> FromJson<'a> for &'a [JsonValue] {
    fn from_json(value: &'a JsonValue) -> Result<Self, String> {
        value
            .as_array()
            .map(Vec::as_slice)
            .ok_or_else(|| invalid(value, "a sequence"))
    }
}

impl<'a> FromJson<'a> for &'a str {
    fn from_json(value: &'a JsonValue) -> Result<Self, String> {
        value.as_str().ok_or_else(|| invalid(value, "a string"))
    }
}

impl FromJson<'_> for String {
    fn from_json(value: &JsonValue) -> Result<Self, String> {
        <&str>::from_json(value).map(str::to_owned)
    }
}

impl FromJson<'_> for bool {
    fn from_json(value: &JsonValue) -> Result<Self, String> {
        value.as_bool().ok_or_else(|| invalid(value, "a boolean"))
    }
}

impl FromJson<'_> for u64 {
    fn from_json(value: &JsonValue) -> Result<Self, String> {
        value.as_u64().ok_or_else(|| invalid(value, "u64"))
    }
}

impl FromJson<'_> for u32 {
    fn from_json(value: &JsonValue) -> Result<Self, String> {
        value
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .ok_or_else(|| invalid(value, "u32"))
    }
}

impl FromJson<'_> for f64 {
    fn from_json(value: &JsonValue) -> Result<Self, String> {
        value.as_f64().ok_or_else(|| invalid(value, "f64"))
    }
}

impl FromJson<'_> for f32 {
    fn from_json(value: &JsonValue) -> Result<Self, String> {
        f64::from_json(value).map(|v| v as f32)
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct Coordinate(u32);

impl FromJson<'_> for Coordinate {
    fn from_json(value: &JsonValue) -> Result<Self, String> {
        let n = f64::from_json(value)?.trunc();
        if (0.0..=f64::from(u32::MAX)).contains(&n) {
            Ok(Self(n as u32))
        } else {
            Err("outside the range of unsigned long".into())
        }
    }
}

fn coordinates<const N: usize>(seq: &[JsonValue], fill: u32) -> Result<[u32; N], String> {
    let mut out = [fill; N];
    for (slot, value) in out.iter_mut().zip(seq) {
        *slot = Coordinate::from_json(value)?.0;
    }
    Ok(out)
}

impl FromJson<'_> for wgpu::Extent3d {
    fn from_json(value: &JsonValue) -> Result<Self, String> {
        let [width, height, depth_or_array_layers] = match value {
            JsonValue::Array(seq) if (1..=3).contains(&seq.len()) => coordinates(seq, 1)?,
            JsonValue::Array(seq) => {
                return Err(format!(
                    "a GPUExtent3D sequence has 1 to 3 members, not {}",
                    seq.len()
                ));
            }
            JsonValue::Object(_) => {
                let dict = Dict::from_json(value)?;
                [
                    dict.req::<Coordinate>("width")?.0,
                    dict.or("height", Coordinate(1))?.0,
                    dict.or("depthOrArrayLayers", Coordinate(1))?.0,
                ]
            }
            other => return Err(invalid(other, "a GPUExtent3D")),
        };
        Ok(Self {
            width,
            height,
            depth_or_array_layers,
        })
    }
}

impl FromJson<'_> for wgpu::Origin3d {
    fn from_json(value: &JsonValue) -> Result<Self, String> {
        let [x, y, z] = match value {
            JsonValue::Array(seq) if seq.len() <= 3 => coordinates(seq, 0)?,
            JsonValue::Array(seq) => {
                return Err(format!(
                    "a GPUOrigin3D sequence has at most 3 members, not {}",
                    seq.len()
                ));
            }
            JsonValue::Object(_) => {
                let dict = Dict::from_json(value)?;
                [
                    dict.or("x", Coordinate(0))?.0,
                    dict.or("y", Coordinate(0))?.0,
                    dict.or("z", Coordinate(0))?.0,
                ]
            }
            other => return Err(invalid(other, "a GPUOrigin3D")),
        };
        Ok(Self { x, y, z })
    }
}

impl FromJson<'_> for wgpu::Color {
    fn from_json(value: &JsonValue) -> Result<Self, String> {
        let [r, g, b, a] = match value {
            JsonValue::Array(seq) if seq.len() == 4 => [
                f64::from_json(&seq[0])?,
                f64::from_json(&seq[1])?,
                f64::from_json(&seq[2])?,
                f64::from_json(&seq[3])?,
            ],
            JsonValue::Array(seq) => {
                return Err(format!(
                    "a GPUColor sequence has 4 members, not {}",
                    seq.len()
                ));
            }
            JsonValue::Object(_) => {
                let dict = Dict::from_json(value)?;
                [
                    dict.req("r")?,
                    dict.req("g")?,
                    dict.req("b")?,
                    dict.req("a")?,
                ]
            }
            other => return Err(invalid(other, "a GPUColor")),
        };
        Ok(Self { r, g, b, a })
    }
}

impl FromJson<'_> for wgpu::IndexFormat {
    fn from_json(value: &JsonValue) -> Result<Self, String> {
        match <&str>::from_json(value)? {
            "uint16" => Ok(Self::Uint16),
            "uint32" => Ok(Self::Uint32),
            other => Err(unknown_variant(other, &["uint16", "uint32"])),
        }
    }
}

impl FromJson<'_> for wgpu::StoreOp {
    fn from_json(value: &JsonValue) -> Result<Self, String> {
        match <&str>::from_json(value)? {
            "store" => Ok(Self::Store),
            "discard" => Ok(Self::Discard),
            other => Err(unknown_variant(other, &["store", "discard"])),
        }
    }
}

impl FromJson<'_> for wgpu::TextureAspect {
    fn from_json(value: &JsonValue) -> Result<Self, String> {
        match <&str>::from_json(value)? {
            "all" => Ok(Self::All),
            "stencil-only" => Ok(Self::StencilOnly),
            "depth-only" => Ok(Self::DepthOnly),
            "plane0" => Ok(Self::Plane0),
            "plane1" => Ok(Self::Plane1),
            "plane2" => Ok(Self::Plane2),
            other => Err(unknown_variant(
                other,
                &[
                    "all",
                    "stencil-only",
                    "depth-only",
                    "plane0",
                    "plane1",
                    "plane2",
                ],
            )),
        }
    }
}

impl FromJson<'_> for wgpu::TexelCopyBufferLayout {
    fn from_json(value: &JsonValue) -> Result<Self, String> {
        let dict = Dict::from_json(value)?;
        Ok(Self {
            offset: dict.or("offset", 0)?,
            bytes_per_row: dict.opt("bytesPerRow")?,
            rows_per_image: dict.opt("rowsPerImage")?,
        })
    }
}

#[derive(Debug, Clone)]
pub(crate) struct TexelCopyBufferInfo {
    pub(crate) buffer: Id,
    pub(crate) layout: wgpu::TexelCopyBufferLayout,
}

impl FromJson<'_> for TexelCopyBufferInfo {
    fn from_json(value: &JsonValue) -> Result<Self, String> {
        Ok(Self {
            buffer: Dict::from_json(value)?.req("buffer")?,
            layout: wgpu::TexelCopyBufferLayout::from_json(value)?,
        })
    }
}

#[derive(Debug, Clone)]
pub(crate) struct TexelCopyTextureInfo {
    pub(crate) texture: Id,
    pub(crate) mip_level: u32,
    pub(crate) origin: wgpu::Origin3d,
    pub(crate) aspect: wgpu::TextureAspect,
}

impl FromJson<'_> for TexelCopyTextureInfo {
    fn from_json(value: &JsonValue) -> Result<Self, String> {
        let dict = Dict::from_json(value)?;
        Ok(Self {
            texture: dict.req("texture")?,
            mip_level: dict.or("mipLevel", 0)?,
            origin: dict.or("origin", wgpu::Origin3d::ZERO)?,
            aspect: dict.or("aspect", wgpu::TextureAspect::All)?,
        })
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Extent3d(pub(crate) wgpu::Extent3d);

impl<'de> Deserialize<'de> for Extent3d {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = JsonValue::deserialize(deserializer)?;
        wgpu::Extent3d::from_json(&value)
            .map(Self)
            .map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn coordinates_are_truncated() {
        let extent = |v: JsonValue| read::<wgpu::Extent3d>("GPUExtent3D", &v);
        let size = extent(json!([1079.9999, 2029.5])).expect("a size");
        assert_eq!((size.width, size.height), (1079, 2029));
        let size = extent(json!({ "width": 3.7, "depthOrArrayLayers": 2.0 })).expect("a size");
        assert_eq!((size.width, size.height), (3, 1));
        assert_eq!(size.depth_or_array_layers, 2);
        assert!(extent(json!([-1])).is_err());
        assert!(extent(json!([4_294_967_296_u64])).is_err());
        let origin = read::<wgpu::Origin3d>("GPUOrigin3D", &json!([0.5, 2.9])).expect("an origin");
        assert_eq!((origin.x, origin.y, origin.z), (0, 2, 0));
    }

    #[test]
    fn a_missing_or_mistyped_member_is_a_type_error_naming_it() {
        let e = read::<TexelCopyTextureInfo>("GPUTexelCopyTextureInfo", &json!({})).unwrap_err();
        assert_eq!(
            e.to_string(),
            "TypeError: GPUTexelCopyTextureInfo: missing field `texture`"
        );
        let e = read::<wgpu::Color>("GPUColor", &json!([1, 2, 3])).unwrap_err();
        assert!(e.to_string().contains("4 members, not 3"), "{e}");
        let e = read::<wgpu::StoreOp>("GPUStoreOp", &json!("keep")).unwrap_err();
        assert!(e.to_string().contains("unknown variant `keep`"), "{e}");
        let info = read::<TexelCopyBufferInfo>(
            "GPUTexelCopyBufferInfo",
            &json!({ "buffer": 3, "bytesPerRow": 256 }),
        );
        let info = info.expect("a buffer copy");
        assert_eq!(
            (info.buffer, info.layout.offset, info.layout.bytes_per_row),
            (3, 0, Some(256))
        );
    }
}

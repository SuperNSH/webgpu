use serde::{Deserialize, de::DeserializeOwned};

use crate::{error::NativeError, registry::Id};

pub(crate) fn parse<T: DeserializeOwned>(
    what: &str,
    value: nsh_core::JsonValue,
) -> Result<T, NativeError> {
    serde_path_to_string(value).map_err(|e| NativeError::type_error(format!("{what}: {e}")))
}

fn serde_path_to_string<T: DeserializeOwned>(
    value: nsh_core::JsonValue,
) -> Result<T, serde_json::Error> {
    let value = if value.is_null() {
        nsh_core::JsonValue::Object(Default::default())
    } else {
        value
    };
    serde_json::from_value(value)
}

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Coordinate(u32);

impl<'de> Deserialize<'de> for Coordinate {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let n = f64::deserialize(deserializer)?.trunc();
        if (0.0..=f64::from(u32::MAX)).contains(&n) {
            Ok(Self(n as u32))
        } else {
            Err(serde::de::Error::custom(
                "outside the range of unsigned long",
            ))
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub(crate) enum Extent3d {
    Seq(Vec<Coordinate>),
    Dict {
        width: Coordinate,
        #[serde(default = "one")]
        height: Coordinate,
        #[serde(default = "one", rename = "depthOrArrayLayers")]
        depth_or_array_layers: Coordinate,
    },
}

fn one() -> Coordinate {
    Coordinate(1)
}

impl Extent3d {
    pub(crate) fn to_wgpu(&self) -> Result<wgpu::Extent3d, NativeError> {
        match self {
            Extent3d::Seq(v) if (1..=3).contains(&v.len()) => Ok(wgpu::Extent3d {
                width: v[0].0,
                height: v.get(1).map_or(1, |c| c.0),
                depth_or_array_layers: v.get(2).map_or(1, |c| c.0),
            }),
            Extent3d::Seq(v) => Err(NativeError::type_error(format!(
                "a GPUExtent3D sequence has 1 to 3 members, not {}",
                v.len()
            ))),
            Extent3d::Dict {
                width,
                height,
                depth_or_array_layers,
            } => Ok(wgpu::Extent3d {
                width: width.0,
                height: height.0,
                depth_or_array_layers: depth_or_array_layers.0,
            }),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub(crate) enum Origin3d {
    Seq(Vec<Coordinate>),
    Dict {
        #[serde(default)]
        x: Coordinate,
        #[serde(default)]
        y: Coordinate,
        #[serde(default)]
        z: Coordinate,
    },
}

impl Default for Origin3d {
    fn default() -> Self {
        Origin3d::Seq(Vec::new())
    }
}

impl Origin3d {
    pub(crate) fn to_wgpu(&self) -> Result<wgpu::Origin3d, NativeError> {
        match self {
            Origin3d::Seq(v) if v.len() <= 3 => Ok(wgpu::Origin3d {
                x: v.first().map_or(0, |c| c.0),
                y: v.get(1).map_or(0, |c| c.0),
                z: v.get(2).map_or(0, |c| c.0),
            }),
            Origin3d::Seq(v) => Err(NativeError::type_error(format!(
                "a GPUOrigin3D sequence has at most 3 members, not {}",
                v.len()
            ))),
            Origin3d::Dict { x, y, z } => Ok(wgpu::Origin3d {
                x: x.0,
                y: y.0,
                z: z.0,
            }),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub(crate) enum Color {
    Seq(Vec<f64>),
    Dict { r: f64, g: f64, b: f64, a: f64 },
}

impl Color {
    pub(crate) fn to_wgpu(&self) -> Result<wgpu::Color, NativeError> {
        match self {
            Color::Seq(v) if v.len() == 4 => Ok(wgpu::Color {
                r: v[0],
                g: v[1],
                b: v[2],
                a: v[3],
            }),
            Color::Seq(v) => Err(NativeError::type_error(format!(
                "a GPUColor sequence has 4 members, not {}",
                v.len()
            ))),
            Color::Dict { r, g, b, a } => Ok(wgpu::Color {
                r: *r,
                g: *g,
                b: *b,
                a: *a,
            }),
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TexelCopyBufferLayout {
    #[serde(default)]
    pub(crate) offset: u64,
    pub(crate) bytes_per_row: Option<u32>,
    pub(crate) rows_per_image: Option<u32>,
}

impl TexelCopyBufferLayout {
    pub(crate) fn to_wgpu(&self) -> wgpu::TexelCopyBufferLayout {
        wgpu::TexelCopyBufferLayout {
            offset: self.offset,
            bytes_per_row: self.bytes_per_row,
            rows_per_image: self.rows_per_image,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TexelCopyBufferInfo {
    pub(crate) buffer: Id,
    #[serde(flatten)]
    pub(crate) layout: TexelCopyBufferLayout,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TexelCopyTextureInfo {
    pub(crate) texture: Id,
    #[serde(default)]
    pub(crate) mip_level: u32,
    #[serde(default)]
    pub(crate) origin: Origin3d,
    #[serde(default)]
    pub(crate) aspect: wgpu::TextureAspect,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{Extent3d, Origin3d, parse};

    #[test]
    fn coordinates_are_truncated() {
        let extent = |v| parse::<Extent3d>("GPUExtent3D", v).and_then(|e| e.to_wgpu());
        let size = extent(json!([1079.9999, 2029.5])).expect("a size");
        assert_eq!((size.width, size.height), (1079, 2029));
        let size = extent(json!({ "width": 3.7, "depthOrArrayLayers": 2.0 })).expect("a size");
        assert_eq!((size.width, size.height), (3, 1));
        assert_eq!(size.depth_or_array_layers, 2);
        assert!(extent(json!([-1])).is_err());
        assert!(extent(json!([4_294_967_296_u64])).is_err());
        let origin = parse::<Origin3d>("GPUOrigin3D", json!([0.5, 2.9])).and_then(|o| o.to_wgpu());
        let origin = origin.expect("an origin");
        assert_eq!((origin.x, origin.y, origin.z), (0, 2, 0));
    }
}

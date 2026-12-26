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

pub(crate) trait JsonEnum: Sized {
    fn from_str_json(value: &str) -> Result<Self, String>;
}

macro_rules! json_enum {
    ($ty:ty { $($name:literal => $variant:expr),+ $(,)? }) => {
        impl JsonEnum for $ty {
            fn from_str_json(value: &str) -> Result<Self, String> {
                match value {
                    $($name => Ok($variant),)+
                    other => Err(unknown_variant(other, &[$($name),+])),
                }
            }
        }

        impl FromJson<'_> for $ty {
            fn from_json(value: &JsonValue) -> Result<Self, String> {
                <&str>::from_json(value).and_then(Self::from_str_json)
            }
        }
    };
}

pub(crate) mod de {
    use std::{fmt, marker::PhantomData};

    use serde::{
        Deserializer,
        de::{self, DeserializeSeed, SeqAccess, Visitor},
    };

    use super::JsonEnum;

    struct StrSeed<T>(PhantomData<T>);

    impl<'de, T: JsonEnum> DeserializeSeed<'de> for StrSeed<T> {
        type Value = T;

        fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<T, D::Error> {
            struct EnumVisitor<T>(PhantomData<T>);

            impl<T: JsonEnum> Visitor<'_> for EnumVisitor<T> {
                type Value = T;

                fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                    f.write_str("a string")
                }

                fn visit_str<E: de::Error>(self, v: &str) -> Result<T, E> {
                    T::from_str_json(v).map_err(E::custom)
                }
            }

            deserializer.deserialize_str(EnumVisitor::<T>(PhantomData))
        }
    }

    struct OptSeed<T>(PhantomData<T>);

    impl<'de, T: JsonEnum> DeserializeSeed<'de> for OptSeed<T> {
        type Value = Option<T>;

        fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Option<T>, D::Error> {
            struct OptVisitor<T>(PhantomData<T>);

            impl<'de, T: JsonEnum> Visitor<'de> for OptVisitor<T> {
                type Value = Option<T>;

                fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                    f.write_str("a string or null")
                }

                fn visit_none<E: de::Error>(self) -> Result<Option<T>, E> {
                    Ok(None)
                }

                fn visit_unit<E: de::Error>(self) -> Result<Option<T>, E> {
                    Ok(None)
                }

                fn visit_some<D: Deserializer<'de>>(
                    self,
                    deserializer: D,
                ) -> Result<Option<T>, D::Error> {
                    StrSeed::<T>(PhantomData)
                        .deserialize(deserializer)
                        .map(Some)
                }
            }

            deserializer.deserialize_option(OptVisitor::<T>(PhantomData))
        }
    }

    pub(crate) fn value<'de, D: Deserializer<'de>, T: JsonEnum>(
        deserializer: D,
    ) -> Result<T, D::Error> {
        StrSeed::<T>(PhantomData).deserialize(deserializer)
    }

    pub(crate) fn opt<'de, D: Deserializer<'de>, T: JsonEnum>(
        deserializer: D,
    ) -> Result<Option<T>, D::Error> {
        OptSeed::<T>(PhantomData).deserialize(deserializer)
    }

    pub(crate) fn vec<'de, D: Deserializer<'de>, T: JsonEnum>(
        deserializer: D,
    ) -> Result<Vec<T>, D::Error> {
        struct VecVisitor<T>(PhantomData<T>);

        impl<'de, T: JsonEnum> Visitor<'de> for VecVisitor<T> {
            type Value = Vec<T>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a sequence")
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Vec<T>, A::Error> {
                let mut out = Vec::with_capacity(seq.size_hint().unwrap_or(0));
                while let Some(item) = seq.next_element_seed(StrSeed::<T>(PhantomData))? {
                    out.push(item);
                }
                Ok(out)
            }
        }

        deserializer.deserialize_seq(VecVisitor::<T>(PhantomData))
    }

    pub(crate) fn vec_opt<'de, D: Deserializer<'de>, T: JsonEnum>(
        deserializer: D,
    ) -> Result<Vec<Option<T>>, D::Error> {
        struct VecOptVisitor<T>(PhantomData<T>);

        impl<'de, T: JsonEnum> Visitor<'de> for VecOptVisitor<T> {
            type Value = Vec<Option<T>>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a sequence")
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Vec<Option<T>>, A::Error> {
                let mut out = Vec::with_capacity(seq.size_hint().unwrap_or(0));
                while let Some(item) = seq.next_element_seed(OptSeed::<T>(PhantomData))? {
                    out.push(item);
                }
                Ok(out)
            }
        }

        deserializer.deserialize_seq(VecOptVisitor::<T>(PhantomData))
    }
}

json_enum!(wgpu::PowerPreference {
    "none" => Self::None,
    "low-power" => Self::LowPower,
    "high-performance" => Self::HighPerformance,
});

json_enum!(wgpu::TextureDimension {
    "1d" => Self::D1,
    "2d" => Self::D2,
    "3d" => Self::D3,
});

json_enum!(wgpu::TextureViewDimension {
    "1d" => Self::D1,
    "2d" => Self::D2,
    "2d-array" => Self::D2Array,
    "cube" => Self::Cube,
    "cube-array" => Self::CubeArray,
    "3d" => Self::D3,
});

json_enum!(wgpu::IndexFormat {
    "uint16" => Self::Uint16,
    "uint32" => Self::Uint32,
});

impl FromJson<'_> for wgpu::StoreOp {
    fn from_json(value: &JsonValue) -> Result<Self, String> {
        match <&str>::from_json(value)? {
            "store" => Ok(Self::Store),
            "discard" => Ok(Self::Discard),
            other => Err(unknown_variant(other, &["store", "discard"])),
        }
    }
}

json_enum!(wgpu::TextureAspect {
    "all" => Self::All,
    "stencil-only" => Self::StencilOnly,
    "depth-only" => Self::DepthOnly,
    "plane0" => Self::Plane0,
    "plane1" => Self::Plane1,
    "plane2" => Self::Plane2,
});

json_enum!(wgpu::SamplerBindingType {
    "filtering" => Self::Filtering,
    "non-filtering" => Self::NonFiltering,
    "comparison" => Self::Comparison,
});

json_enum!(wgpu::FilterMode {
    "nearest" => Self::Nearest,
    "linear" => Self::Linear,
});

json_enum!(wgpu::MipmapFilterMode {
    "nearest" => Self::Nearest,
    "linear" => Self::Linear,
});

json_enum!(wgpu::CompareFunction {
    "never" => Self::Never,
    "less" => Self::Less,
    "equal" => Self::Equal,
    "less-equal" => Self::LessEqual,
    "greater" => Self::Greater,
    "not-equal" => Self::NotEqual,
    "greater-equal" => Self::GreaterEqual,
    "always" => Self::Always,
});

json_enum!(wgpu::VertexFormat {
    "uint8" => Self::Uint8,
    "uint8x2" => Self::Uint8x2,
    "uint8x4" => Self::Uint8x4,
    "sint8" => Self::Sint8,
    "sint8x2" => Self::Sint8x2,
    "sint8x4" => Self::Sint8x4,
    "unorm8" => Self::Unorm8,
    "unorm8x2" => Self::Unorm8x2,
    "unorm8x4" => Self::Unorm8x4,
    "snorm8" => Self::Snorm8,
    "snorm8x2" => Self::Snorm8x2,
    "snorm8x4" => Self::Snorm8x4,
    "uint16" => Self::Uint16,
    "uint16x2" => Self::Uint16x2,
    "uint16x4" => Self::Uint16x4,
    "sint16" => Self::Sint16,
    "sint16x2" => Self::Sint16x2,
    "sint16x4" => Self::Sint16x4,
    "unorm16" => Self::Unorm16,
    "unorm16x2" => Self::Unorm16x2,
    "unorm16x4" => Self::Unorm16x4,
    "snorm16" => Self::Snorm16,
    "snorm16x2" => Self::Snorm16x2,
    "snorm16x4" => Self::Snorm16x4,
    "float16" => Self::Float16,
    "float16x2" => Self::Float16x2,
    "float16x4" => Self::Float16x4,
    "float32" => Self::Float32,
    "float32x2" => Self::Float32x2,
    "float32x3" => Self::Float32x3,
    "float32x4" => Self::Float32x4,
    "uint32" => Self::Uint32,
    "uint32x2" => Self::Uint32x2,
    "uint32x3" => Self::Uint32x3,
    "uint32x4" => Self::Uint32x4,
    "sint32" => Self::Sint32,
    "sint32x2" => Self::Sint32x2,
    "sint32x3" => Self::Sint32x3,
    "sint32x4" => Self::Sint32x4,
    "float64" => Self::Float64,
    "float64x2" => Self::Float64x2,
    "float64x3" => Self::Float64x3,
    "float64x4" => Self::Float64x4,
    "unorm10-10-10-2" => Self::Unorm10_10_10_2,
    "unorm8x4-bgra" => Self::Unorm8x4Bgra,
});

json_enum!(wgpu::VertexStepMode {
    "vertex" => Self::Vertex,
    "instance" => Self::Instance,
});

json_enum!(wgpu::PrimitiveTopology {
    "point-list" => Self::PointList,
    "line-list" => Self::LineList,
    "line-strip" => Self::LineStrip,
    "triangle-list" => Self::TriangleList,
    "triangle-strip" => Self::TriangleStrip,
});

json_enum!(wgpu::FrontFace {
    "ccw" => Self::Ccw,
    "cw" => Self::Cw,
});

json_enum!(wgpu::StencilOperation {
    "keep" => Self::Keep,
    "zero" => Self::Zero,
    "replace" => Self::Replace,
    "invert" => Self::Invert,
    "increment-clamp" => Self::IncrementClamp,
    "decrement-clamp" => Self::DecrementClamp,
    "increment-wrap" => Self::IncrementWrap,
    "decrement-wrap" => Self::DecrementWrap,
});

json_enum!(wgpu::BlendOperation {
    "add" => Self::Add,
    "subtract" => Self::Subtract,
    "reverse-subtract" => Self::ReverseSubtract,
    "min" => Self::Min,
    "max" => Self::Max,
});

json_enum!(wgpu::BlendFactor {
    "zero" => Self::Zero,
    "one" => Self::One,
    "src" => Self::Src,
    "one-minus-src" => Self::OneMinusSrc,
    "src-alpha" => Self::SrcAlpha,
    "one-minus-src-alpha" => Self::OneMinusSrcAlpha,
    "dst" => Self::Dst,
    "one-minus-dst" => Self::OneMinusDst,
    "dst-alpha" => Self::DstAlpha,
    "one-minus-dst-alpha" => Self::OneMinusDstAlpha,
    "src-alpha-saturated" => Self::SrcAlphaSaturated,
    "constant" => Self::Constant,
    "one-minus-constant" => Self::OneMinusConstant,
    "src1" => Self::Src1,
    "one-minus-src1" => Self::OneMinusSrc1,
    "src1-alpha" => Self::Src1Alpha,
    "one-minus-src1-alpha" => Self::OneMinusSrc1Alpha,
});

pub fn parse_texture_format(name: &str) -> Result<wgpu::TextureFormat, String> {
    use wgpu::{AstcBlock, AstcChannel, TextureFormat as F};

    let invalid_format = || format!("unknown variant `{name}`, expected a valid texture format");
    match name {
        "r8unorm" => Ok(F::R8Unorm),
        "r8snorm" => Ok(F::R8Snorm),
        "r8uint" => Ok(F::R8Uint),
        "r8sint" => Ok(F::R8Sint),
        "r16uint" => Ok(F::R16Uint),
        "r16sint" => Ok(F::R16Sint),
        "r16unorm" => Ok(F::R16Unorm),
        "r16snorm" => Ok(F::R16Snorm),
        "r16float" => Ok(F::R16Float),
        "rg8unorm" => Ok(F::Rg8Unorm),
        "rg8snorm" => Ok(F::Rg8Snorm),
        "rg8uint" => Ok(F::Rg8Uint),
        "rg8sint" => Ok(F::Rg8Sint),
        "r32uint" => Ok(F::R32Uint),
        "r32sint" => Ok(F::R32Sint),
        "r32float" => Ok(F::R32Float),
        "rg16uint" => Ok(F::Rg16Uint),
        "rg16sint" => Ok(F::Rg16Sint),
        "rg16unorm" => Ok(F::Rg16Unorm),
        "rg16snorm" => Ok(F::Rg16Snorm),
        "rg16float" => Ok(F::Rg16Float),
        "rgba8unorm" => Ok(F::Rgba8Unorm),
        "rgba8unorm-srgb" => Ok(F::Rgba8UnormSrgb),
        "rgba8snorm" => Ok(F::Rgba8Snorm),
        "rgba8uint" => Ok(F::Rgba8Uint),
        "rgba8sint" => Ok(F::Rgba8Sint),
        "bgra8unorm" => Ok(F::Bgra8Unorm),
        "bgra8unorm-srgb" => Ok(F::Bgra8UnormSrgb),
        "rgb10a2uint" => Ok(F::Rgb10a2Uint),
        "rgb10a2unorm" => Ok(F::Rgb10a2Unorm),
        "rg11b10ufloat" => Ok(F::Rg11b10Ufloat),
        "r64uint" => Ok(F::R64Uint),
        "rg32uint" => Ok(F::Rg32Uint),
        "rg32sint" => Ok(F::Rg32Sint),
        "rg32float" => Ok(F::Rg32Float),
        "rgba16uint" => Ok(F::Rgba16Uint),
        "rgba16sint" => Ok(F::Rgba16Sint),
        "rgba16unorm" => Ok(F::Rgba16Unorm),
        "rgba16snorm" => Ok(F::Rgba16Snorm),
        "rgba16float" => Ok(F::Rgba16Float),
        "rgba32uint" => Ok(F::Rgba32Uint),
        "rgba32sint" => Ok(F::Rgba32Sint),
        "rgba32float" => Ok(F::Rgba32Float),
        "stencil8" => Ok(F::Stencil8),
        "depth32float" => Ok(F::Depth32Float),
        "depth32float-stencil8" => Ok(F::Depth32FloatStencil8),
        "depth16unorm" => Ok(F::Depth16Unorm),
        "depth24plus" => Ok(F::Depth24Plus),
        "depth24plus-stencil8" => Ok(F::Depth24PlusStencil8),
        "nv12" => Ok(F::NV12),
        "p010" => Ok(F::P010),
        "rgb9e5ufloat" => Ok(F::Rgb9e5Ufloat),
        "bc1-rgba-unorm" => Ok(F::Bc1RgbaUnorm),
        "bc1-rgba-unorm-srgb" => Ok(F::Bc1RgbaUnormSrgb),
        "bc2-rgba-unorm" => Ok(F::Bc2RgbaUnorm),
        "bc2-rgba-unorm-srgb" => Ok(F::Bc2RgbaUnormSrgb),
        "bc3-rgba-unorm" => Ok(F::Bc3RgbaUnorm),
        "bc3-rgba-unorm-srgb" => Ok(F::Bc3RgbaUnormSrgb),
        "bc4-r-unorm" => Ok(F::Bc4RUnorm),
        "bc4-r-snorm" => Ok(F::Bc4RSnorm),
        "bc5-rg-unorm" => Ok(F::Bc5RgUnorm),
        "bc5-rg-snorm" => Ok(F::Bc5RgSnorm),
        "bc6h-rgb-ufloat" => Ok(F::Bc6hRgbUfloat),
        "bc6h-rgb-float" => Ok(F::Bc6hRgbFloat),
        "bc7-rgba-unorm" => Ok(F::Bc7RgbaUnorm),
        "bc7-rgba-unorm-srgb" => Ok(F::Bc7RgbaUnormSrgb),
        "etc2-rgb8unorm" => Ok(F::Etc2Rgb8Unorm),
        "etc2-rgb8unorm-srgb" => Ok(F::Etc2Rgb8UnormSrgb),
        "etc2-rgb8a1unorm" => Ok(F::Etc2Rgb8A1Unorm),
        "etc2-rgb8a1unorm-srgb" => Ok(F::Etc2Rgb8A1UnormSrgb),
        "etc2-rgba8unorm" => Ok(F::Etc2Rgba8Unorm),
        "etc2-rgba8unorm-srgb" => Ok(F::Etc2Rgba8UnormSrgb),
        "eac-r11unorm" => Ok(F::EacR11Unorm),
        "eac-r11snorm" => Ok(F::EacR11Snorm),
        "eac-rg11unorm" => Ok(F::EacRg11Unorm),
        "eac-rg11snorm" => Ok(F::EacRg11Snorm),
        other => {
            let Some(parts) = other.strip_prefix("astc-") else {
                return Err(invalid_format());
            };
            let Some((block, channel)) = parts.split_once('-') else {
                return Err(invalid_format());
            };
            let block = match block {
                "4x4" => AstcBlock::B4x4,
                "5x4" => AstcBlock::B5x4,
                "5x5" => AstcBlock::B5x5,
                "6x5" => AstcBlock::B6x5,
                "6x6" => AstcBlock::B6x6,
                "8x5" => AstcBlock::B8x5,
                "8x6" => AstcBlock::B8x6,
                "8x8" => AstcBlock::B8x8,
                "10x5" => AstcBlock::B10x5,
                "10x6" => AstcBlock::B10x6,
                "10x8" => AstcBlock::B10x8,
                "10x10" => AstcBlock::B10x10,
                "12x10" => AstcBlock::B12x10,
                "12x12" => AstcBlock::B12x12,
                _ => return Err(invalid_format()),
            };
            let channel = match channel {
                "unorm" => AstcChannel::Unorm,
                "unorm-srgb" => AstcChannel::UnormSrgb,
                "hdr" => AstcChannel::Hdr,
                _ => return Err(invalid_format()),
            };
            Ok(F::Astc { block, channel })
        }
    }
}

pub fn texture_format_name(format: wgpu::TextureFormat) -> &'static str {
    use wgpu::{AstcBlock as B, AstcChannel as C, TextureFormat as F};

    match format {
        F::R8Unorm => "r8unorm",
        F::R8Snorm => "r8snorm",
        F::R8Uint => "r8uint",
        F::R8Sint => "r8sint",
        F::R16Uint => "r16uint",
        F::R16Sint => "r16sint",
        F::R16Unorm => "r16unorm",
        F::R16Snorm => "r16snorm",
        F::R16Float => "r16float",
        F::Rg8Unorm => "rg8unorm",
        F::Rg8Snorm => "rg8snorm",
        F::Rg8Uint => "rg8uint",
        F::Rg8Sint => "rg8sint",
        F::R32Uint => "r32uint",
        F::R32Sint => "r32sint",
        F::R32Float => "r32float",
        F::Rg16Uint => "rg16uint",
        F::Rg16Sint => "rg16sint",
        F::Rg16Unorm => "rg16unorm",
        F::Rg16Snorm => "rg16snorm",
        F::Rg16Float => "rg16float",
        F::Rgba8Unorm => "rgba8unorm",
        F::Rgba8UnormSrgb => "rgba8unorm-srgb",
        F::Rgba8Snorm => "rgba8snorm",
        F::Rgba8Uint => "rgba8uint",
        F::Rgba8Sint => "rgba8sint",
        F::Bgra8Unorm => "bgra8unorm",
        F::Bgra8UnormSrgb => "bgra8unorm-srgb",
        F::Rgb10a2Uint => "rgb10a2uint",
        F::Rgb10a2Unorm => "rgb10a2unorm",
        F::Rg11b10Ufloat => "rg11b10ufloat",
        F::R64Uint => "r64uint",
        F::Rg32Uint => "rg32uint",
        F::Rg32Sint => "rg32sint",
        F::Rg32Float => "rg32float",
        F::Rgba16Uint => "rgba16uint",
        F::Rgba16Sint => "rgba16sint",
        F::Rgba16Unorm => "rgba16unorm",
        F::Rgba16Snorm => "rgba16snorm",
        F::Rgba16Float => "rgba16float",
        F::Rgba32Uint => "rgba32uint",
        F::Rgba32Sint => "rgba32sint",
        F::Rgba32Float => "rgba32float",
        F::Stencil8 => "stencil8",
        F::Depth32Float => "depth32float",
        F::Depth32FloatStencil8 => "depth32float-stencil8",
        F::Depth16Unorm => "depth16unorm",
        F::Depth24Plus => "depth24plus",
        F::Depth24PlusStencil8 => "depth24plus-stencil8",
        F::NV12 => "nv12",
        F::P010 => "p010",
        F::Rgb9e5Ufloat => "rgb9e5ufloat",
        F::Bc1RgbaUnorm => "bc1-rgba-unorm",
        F::Bc1RgbaUnormSrgb => "bc1-rgba-unorm-srgb",
        F::Bc2RgbaUnorm => "bc2-rgba-unorm",
        F::Bc2RgbaUnormSrgb => "bc2-rgba-unorm-srgb",
        F::Bc3RgbaUnorm => "bc3-rgba-unorm",
        F::Bc3RgbaUnormSrgb => "bc3-rgba-unorm-srgb",
        F::Bc4RUnorm => "bc4-r-unorm",
        F::Bc4RSnorm => "bc4-r-snorm",
        F::Bc5RgUnorm => "bc5-rg-unorm",
        F::Bc5RgSnorm => "bc5-rg-snorm",
        F::Bc6hRgbUfloat => "bc6h-rgb-ufloat",
        F::Bc6hRgbFloat => "bc6h-rgb-float",
        F::Bc7RgbaUnorm => "bc7-rgba-unorm",
        F::Bc7RgbaUnormSrgb => "bc7-rgba-unorm-srgb",
        F::Etc2Rgb8Unorm => "etc2-rgb8unorm",
        F::Etc2Rgb8UnormSrgb => "etc2-rgb8unorm-srgb",
        F::Etc2Rgb8A1Unorm => "etc2-rgb8a1unorm",
        F::Etc2Rgb8A1UnormSrgb => "etc2-rgb8a1unorm-srgb",
        F::Etc2Rgba8Unorm => "etc2-rgba8unorm",
        F::Etc2Rgba8UnormSrgb => "etc2-rgba8unorm-srgb",
        F::EacR11Unorm => "eac-r11unorm",
        F::EacR11Snorm => "eac-r11snorm",
        F::EacRg11Unorm => "eac-rg11unorm",
        F::EacRg11Snorm => "eac-rg11snorm",
        F::Astc { block, channel } => match (block, channel) {
            (B::B4x4, C::Unorm) => "astc-4x4-unorm",
            (B::B4x4, C::UnormSrgb) => "astc-4x4-unorm-srgb",
            (B::B4x4, C::Hdr) => "astc-4x4-hdr",
            (B::B5x4, C::Unorm) => "astc-5x4-unorm",
            (B::B5x4, C::UnormSrgb) => "astc-5x4-unorm-srgb",
            (B::B5x4, C::Hdr) => "astc-5x4-hdr",
            (B::B5x5, C::Unorm) => "astc-5x5-unorm",
            (B::B5x5, C::UnormSrgb) => "astc-5x5-unorm-srgb",
            (B::B5x5, C::Hdr) => "astc-5x5-hdr",
            (B::B6x5, C::Unorm) => "astc-6x5-unorm",
            (B::B6x5, C::UnormSrgb) => "astc-6x5-unorm-srgb",
            (B::B6x5, C::Hdr) => "astc-6x5-hdr",
            (B::B6x6, C::Unorm) => "astc-6x6-unorm",
            (B::B6x6, C::UnormSrgb) => "astc-6x6-unorm-srgb",
            (B::B6x6, C::Hdr) => "astc-6x6-hdr",
            (B::B8x5, C::Unorm) => "astc-8x5-unorm",
            (B::B8x5, C::UnormSrgb) => "astc-8x5-unorm-srgb",
            (B::B8x5, C::Hdr) => "astc-8x5-hdr",
            (B::B8x6, C::Unorm) => "astc-8x6-unorm",
            (B::B8x6, C::UnormSrgb) => "astc-8x6-unorm-srgb",
            (B::B8x6, C::Hdr) => "astc-8x6-hdr",
            (B::B8x8, C::Unorm) => "astc-8x8-unorm",
            (B::B8x8, C::UnormSrgb) => "astc-8x8-unorm-srgb",
            (B::B8x8, C::Hdr) => "astc-8x8-hdr",
            (B::B10x5, C::Unorm) => "astc-10x5-unorm",
            (B::B10x5, C::UnormSrgb) => "astc-10x5-unorm-srgb",
            (B::B10x5, C::Hdr) => "astc-10x5-hdr",
            (B::B10x6, C::Unorm) => "astc-10x6-unorm",
            (B::B10x6, C::UnormSrgb) => "astc-10x6-unorm-srgb",
            (B::B10x6, C::Hdr) => "astc-10x6-hdr",
            (B::B10x8, C::Unorm) => "astc-10x8-unorm",
            (B::B10x8, C::UnormSrgb) => "astc-10x8-unorm-srgb",
            (B::B10x8, C::Hdr) => "astc-10x8-hdr",
            (B::B10x10, C::Unorm) => "astc-10x10-unorm",
            (B::B10x10, C::UnormSrgb) => "astc-10x10-unorm-srgb",
            (B::B10x10, C::Hdr) => "astc-10x10-hdr",
            (B::B12x10, C::Unorm) => "astc-12x10-unorm",
            (B::B12x10, C::UnormSrgb) => "astc-12x10-unorm-srgb",
            (B::B12x10, C::Hdr) => "astc-12x10-hdr",
            (B::B12x12, C::Unorm) => "astc-12x12-unorm",
            (B::B12x12, C::UnormSrgb) => "astc-12x12-unorm-srgb",
            (B::B12x12, C::Hdr) => "astc-12x12-hdr",
        },
    }
}

impl JsonEnum for wgpu::TextureFormat {
    fn from_str_json(value: &str) -> Result<Self, String> {
        parse_texture_format(value)
    }
}

impl FromJson<'_> for wgpu::TextureFormat {
    fn from_json(value: &JsonValue) -> Result<Self, String> {
        <&str>::from_json(value).and_then(parse_texture_format)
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

    fn check_enum<T>(cases: &[(&'static str, T)])
    where
        T: for<'a> FromJson<'a> + JsonEnum + Copy + PartialEq + std::fmt::Debug,
    {
        for &(name, expected) in cases {
            let value = json!(name);
            assert_eq!(T::from_json(&value).unwrap(), expected, "{name}");
            assert_eq!(T::from_str_json(name).unwrap(), expected, "{name}");
        }
        let err = T::from_str_json("not-a-variant").unwrap_err();
        assert!(err.contains("unknown variant `not-a-variant`"), "{err}");
    }

    #[test]
    fn every_wgpu_enum_variant_parses_and_rejects_unknown() {
        check_enum(&[
            ("none", wgpu::PowerPreference::None),
            ("low-power", wgpu::PowerPreference::LowPower),
            ("high-performance", wgpu::PowerPreference::HighPerformance),
        ]);
        check_enum(&[
            ("1d", wgpu::TextureDimension::D1),
            ("2d", wgpu::TextureDimension::D2),
            ("3d", wgpu::TextureDimension::D3),
        ]);
        check_enum(&[
            ("1d", wgpu::TextureViewDimension::D1),
            ("2d", wgpu::TextureViewDimension::D2),
            ("2d-array", wgpu::TextureViewDimension::D2Array),
            ("cube", wgpu::TextureViewDimension::Cube),
            ("cube-array", wgpu::TextureViewDimension::CubeArray),
            ("3d", wgpu::TextureViewDimension::D3),
        ]);
        check_enum(&[
            ("all", wgpu::TextureAspect::All),
            ("stencil-only", wgpu::TextureAspect::StencilOnly),
            ("depth-only", wgpu::TextureAspect::DepthOnly),
            ("plane0", wgpu::TextureAspect::Plane0),
            ("plane1", wgpu::TextureAspect::Plane1),
            ("plane2", wgpu::TextureAspect::Plane2),
        ]);
        check_enum(&[
            ("uint16", wgpu::IndexFormat::Uint16),
            ("uint32", wgpu::IndexFormat::Uint32),
        ]);
        check_enum(&[
            ("filtering", wgpu::SamplerBindingType::Filtering),
            ("non-filtering", wgpu::SamplerBindingType::NonFiltering),
            ("comparison", wgpu::SamplerBindingType::Comparison),
        ]);
        check_enum(&[
            ("nearest", wgpu::FilterMode::Nearest),
            ("linear", wgpu::FilterMode::Linear),
        ]);
        check_enum(&[
            ("nearest", wgpu::MipmapFilterMode::Nearest),
            ("linear", wgpu::MipmapFilterMode::Linear),
        ]);
        check_enum(&[
            ("never", wgpu::CompareFunction::Never),
            ("less", wgpu::CompareFunction::Less),
            ("equal", wgpu::CompareFunction::Equal),
            ("less-equal", wgpu::CompareFunction::LessEqual),
            ("greater", wgpu::CompareFunction::Greater),
            ("not-equal", wgpu::CompareFunction::NotEqual),
            ("greater-equal", wgpu::CompareFunction::GreaterEqual),
            ("always", wgpu::CompareFunction::Always),
        ]);
        check_enum(&[
            ("uint8", wgpu::VertexFormat::Uint8),
            ("uint8x2", wgpu::VertexFormat::Uint8x2),
            ("uint8x4", wgpu::VertexFormat::Uint8x4),
            ("sint8", wgpu::VertexFormat::Sint8),
            ("sint8x2", wgpu::VertexFormat::Sint8x2),
            ("sint8x4", wgpu::VertexFormat::Sint8x4),
            ("unorm8", wgpu::VertexFormat::Unorm8),
            ("unorm8x2", wgpu::VertexFormat::Unorm8x2),
            ("unorm8x4", wgpu::VertexFormat::Unorm8x4),
            ("snorm8", wgpu::VertexFormat::Snorm8),
            ("snorm8x2", wgpu::VertexFormat::Snorm8x2),
            ("snorm8x4", wgpu::VertexFormat::Snorm8x4),
            ("uint16", wgpu::VertexFormat::Uint16),
            ("uint16x2", wgpu::VertexFormat::Uint16x2),
            ("uint16x4", wgpu::VertexFormat::Uint16x4),
            ("sint16", wgpu::VertexFormat::Sint16),
            ("sint16x2", wgpu::VertexFormat::Sint16x2),
            ("sint16x4", wgpu::VertexFormat::Sint16x4),
            ("unorm16", wgpu::VertexFormat::Unorm16),
            ("unorm16x2", wgpu::VertexFormat::Unorm16x2),
            ("unorm16x4", wgpu::VertexFormat::Unorm16x4),
            ("snorm16", wgpu::VertexFormat::Snorm16),
            ("snorm16x2", wgpu::VertexFormat::Snorm16x2),
            ("snorm16x4", wgpu::VertexFormat::Snorm16x4),
            ("float16", wgpu::VertexFormat::Float16),
            ("float16x2", wgpu::VertexFormat::Float16x2),
            ("float16x4", wgpu::VertexFormat::Float16x4),
            ("float32", wgpu::VertexFormat::Float32),
            ("float32x2", wgpu::VertexFormat::Float32x2),
            ("float32x3", wgpu::VertexFormat::Float32x3),
            ("float32x4", wgpu::VertexFormat::Float32x4),
            ("uint32", wgpu::VertexFormat::Uint32),
            ("uint32x2", wgpu::VertexFormat::Uint32x2),
            ("uint32x3", wgpu::VertexFormat::Uint32x3),
            ("uint32x4", wgpu::VertexFormat::Uint32x4),
            ("sint32", wgpu::VertexFormat::Sint32),
            ("sint32x2", wgpu::VertexFormat::Sint32x2),
            ("sint32x3", wgpu::VertexFormat::Sint32x3),
            ("sint32x4", wgpu::VertexFormat::Sint32x4),
            ("float64", wgpu::VertexFormat::Float64),
            ("float64x2", wgpu::VertexFormat::Float64x2),
            ("float64x3", wgpu::VertexFormat::Float64x3),
            ("float64x4", wgpu::VertexFormat::Float64x4),
            ("unorm10-10-10-2", wgpu::VertexFormat::Unorm10_10_10_2),
            ("unorm8x4-bgra", wgpu::VertexFormat::Unorm8x4Bgra),
        ]);
        check_enum(&[
            ("vertex", wgpu::VertexStepMode::Vertex),
            ("instance", wgpu::VertexStepMode::Instance),
        ]);
        check_enum(&[
            ("point-list", wgpu::PrimitiveTopology::PointList),
            ("line-list", wgpu::PrimitiveTopology::LineList),
            ("line-strip", wgpu::PrimitiveTopology::LineStrip),
            ("triangle-list", wgpu::PrimitiveTopology::TriangleList),
            ("triangle-strip", wgpu::PrimitiveTopology::TriangleStrip),
        ]);
        check_enum(&[("ccw", wgpu::FrontFace::Ccw), ("cw", wgpu::FrontFace::Cw)]);
        check_enum(&[
            ("keep", wgpu::StencilOperation::Keep),
            ("zero", wgpu::StencilOperation::Zero),
            ("replace", wgpu::StencilOperation::Replace),
            ("invert", wgpu::StencilOperation::Invert),
            ("increment-clamp", wgpu::StencilOperation::IncrementClamp),
            ("decrement-clamp", wgpu::StencilOperation::DecrementClamp),
            ("increment-wrap", wgpu::StencilOperation::IncrementWrap),
            ("decrement-wrap", wgpu::StencilOperation::DecrementWrap),
        ]);
        check_enum(&[
            ("add", wgpu::BlendOperation::Add),
            ("subtract", wgpu::BlendOperation::Subtract),
            ("reverse-subtract", wgpu::BlendOperation::ReverseSubtract),
            ("min", wgpu::BlendOperation::Min),
            ("max", wgpu::BlendOperation::Max),
        ]);
        check_enum(&[
            ("zero", wgpu::BlendFactor::Zero),
            ("one", wgpu::BlendFactor::One),
            ("src", wgpu::BlendFactor::Src),
            ("one-minus-src", wgpu::BlendFactor::OneMinusSrc),
            ("src-alpha", wgpu::BlendFactor::SrcAlpha),
            ("one-minus-src-alpha", wgpu::BlendFactor::OneMinusSrcAlpha),
            ("dst", wgpu::BlendFactor::Dst),
            ("one-minus-dst", wgpu::BlendFactor::OneMinusDst),
            ("dst-alpha", wgpu::BlendFactor::DstAlpha),
            ("one-minus-dst-alpha", wgpu::BlendFactor::OneMinusDstAlpha),
            ("src-alpha-saturated", wgpu::BlendFactor::SrcAlphaSaturated),
            ("constant", wgpu::BlendFactor::Constant),
            ("one-minus-constant", wgpu::BlendFactor::OneMinusConstant),
            ("src1", wgpu::BlendFactor::Src1),
            ("one-minus-src1", wgpu::BlendFactor::OneMinusSrc1),
            ("src1-alpha", wgpu::BlendFactor::Src1Alpha),
            ("one-minus-src1-alpha", wgpu::BlendFactor::OneMinusSrc1Alpha),
        ]);
    }

    #[test]
    fn every_texture_format_round_trips_and_rejects_unknown() {
        use wgpu::{AstcBlock as B, AstcChannel as C, TextureFormat as F};

        let non_astc = [
            F::R8Unorm,
            F::R8Snorm,
            F::R8Uint,
            F::R8Sint,
            F::R16Unorm,
            F::R16Snorm,
            F::R16Uint,
            F::R16Sint,
            F::R16Float,
            F::Rg8Unorm,
            F::Rg8Snorm,
            F::Rg8Uint,
            F::Rg8Sint,
            F::R32Uint,
            F::R32Sint,
            F::R32Float,
            F::Rg16Unorm,
            F::Rg16Snorm,
            F::Rg16Uint,
            F::Rg16Sint,
            F::Rg16Float,
            F::Rgba8Unorm,
            F::Rgba8UnormSrgb,
            F::Rgba8Snorm,
            F::Rgba8Uint,
            F::Rgba8Sint,
            F::Bgra8Unorm,
            F::Bgra8UnormSrgb,
            F::Rgb9e5Ufloat,
            F::Rgb10a2Uint,
            F::Rgb10a2Unorm,
            F::Rg11b10Ufloat,
            F::R64Uint,
            F::Rg32Uint,
            F::Rg32Sint,
            F::Rg32Float,
            F::Rgba16Unorm,
            F::Rgba16Snorm,
            F::Rgba16Uint,
            F::Rgba16Sint,
            F::Rgba16Float,
            F::Rgba32Uint,
            F::Rgba32Sint,
            F::Rgba32Float,
            F::Stencil8,
            F::Depth16Unorm,
            F::Depth24Plus,
            F::Depth24PlusStencil8,
            F::Depth32Float,
            F::Depth32FloatStencil8,
            F::NV12,
            F::P010,
            F::Bc1RgbaUnorm,
            F::Bc1RgbaUnormSrgb,
            F::Bc2RgbaUnorm,
            F::Bc2RgbaUnormSrgb,
            F::Bc3RgbaUnorm,
            F::Bc3RgbaUnormSrgb,
            F::Bc4RUnorm,
            F::Bc4RSnorm,
            F::Bc5RgUnorm,
            F::Bc5RgSnorm,
            F::Bc6hRgbUfloat,
            F::Bc6hRgbFloat,
            F::Bc7RgbaUnorm,
            F::Bc7RgbaUnormSrgb,
            F::Etc2Rgb8Unorm,
            F::Etc2Rgb8UnormSrgb,
            F::Etc2Rgb8A1Unorm,
            F::Etc2Rgb8A1UnormSrgb,
            F::Etc2Rgba8Unorm,
            F::Etc2Rgba8UnormSrgb,
            F::EacR11Unorm,
            F::EacR11Snorm,
            F::EacRg11Unorm,
            F::EacRg11Snorm,
        ];
        let blocks = [
            B::B4x4,
            B::B5x4,
            B::B5x5,
            B::B6x5,
            B::B6x6,
            B::B8x5,
            B::B8x6,
            B::B8x8,
            B::B10x5,
            B::B10x6,
            B::B10x8,
            B::B10x10,
            B::B12x10,
            B::B12x12,
        ];
        let channels = [C::Unorm, C::UnormSrgb, C::Hdr];
        for format in non_astc
            .into_iter()
            .chain(blocks.into_iter().flat_map(|block| {
                channels
                    .into_iter()
                    .map(move |channel| F::Astc { block, channel })
            }))
        {
            let name = texture_format_name(format);
            assert_eq!(parse_texture_format(name).unwrap(), format, "{name}");
            assert_eq!(
                wgpu::TextureFormat::from_json(&json!(name)).unwrap(),
                format,
                "{name}"
            );
        }
        for bad in [
            "",
            "rgba8",
            "astc-",
            "astc-4x4",
            "astc-9x9-unorm",
            "astc-4x4-bad",
        ] {
            let err = parse_texture_format(bad).unwrap_err();
            assert!(err.contains(&format!("unknown variant `{bad}`")), "{err}");
        }
    }

    #[test]
    fn de_helpers_handle_values_options_and_vectors() {
        #[derive(Debug, Default, Deserialize, PartialEq)]
        #[serde(rename_all = "camelCase")]
        struct Sample {
            #[serde(deserialize_with = "de::value")]
            required: wgpu::FilterMode,
            #[serde(default, deserialize_with = "de::opt")]
            optional: Option<wgpu::TextureViewDimension>,
            #[serde(default, deserialize_with = "de::vec")]
            list: Vec<wgpu::TextureFormat>,
            #[serde(default, deserialize_with = "de::vec_opt")]
            opt_list: Vec<Option<wgpu::TextureFormat>>,
        }

        let parsed: Sample = parse(
            "Sample",
            json!({
                "required": "linear",
                "list": ["rgba8unorm", "bgra8unorm"],
                "optList": ["r8unorm", null, "astc-4x4-unorm-srgb"]
            }),
        )
        .unwrap();
        assert_eq!(
            parsed,
            Sample {
                required: wgpu::FilterMode::Linear,
                optional: None,
                list: vec![
                    wgpu::TextureFormat::Rgba8Unorm,
                    wgpu::TextureFormat::Bgra8Unorm
                ],
                opt_list: vec![
                    Some(wgpu::TextureFormat::R8Unorm),
                    None,
                    Some(wgpu::TextureFormat::Astc {
                        block: wgpu::AstcBlock::B4x4,
                        channel: wgpu::AstcChannel::UnormSrgb,
                    }),
                ],
            }
        );

        let with_null: Sample =
            parse("Sample", json!({ "required": "nearest", "optional": null })).unwrap();
        assert_eq!(with_null.optional, None);

        let with_opt: Sample = parse(
            "Sample",
            json!({ "required": "nearest", "optional": "cube-array" }),
        )
        .unwrap();
        assert_eq!(
            with_opt.optional,
            Some(wgpu::TextureViewDimension::CubeArray)
        );

        let err = parse::<Sample>("Sample", json!({ "required": "bicubic" })).unwrap_err();
        assert!(
            err.to_string().contains("unknown variant `bicubic`"),
            "{err}"
        );
    }
}

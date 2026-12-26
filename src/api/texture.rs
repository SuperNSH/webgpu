use std::sync::Arc;

use nsh_core::{JsonValue, prelude::*};
use serde::Deserialize;

use crate::{
    api::device::{DeviceEntry, TrackedBytes, TrackedKind, estimate_texture_bytes},
    convert::{Extent3d, de, parse},
    error::{GpuErrorKind, NativeError, guard},
    registry::{self, Id},
};

pub(crate) fn spec_format(format: wgpu::TextureFormat) -> Result<wgpu::TextureFormat, NativeError> {
    use wgpu::{AstcChannel, TextureFormat as F};
    match format {
        F::R64Uint | F::NV12 | F::P010 => Err(NativeError::type_error(format!(
            "'{format:?}' is not a valid GPUTextureFormat"
        ))),
        F::Astc {
            channel: AstcChannel::Hdr,
            ..
        } => Err(NativeError::type_error(
            "ASTC HDR formats are not valid GPUTextureFormats",
        )),
        other => Ok(other),
    }
}

const SPEC_USAGE: u32 = 0x1f;

pub(crate) fn spec_usage(entry: &DeviceEntry, usage: u32) -> wgpu::TextureUsages {
    if usage & !SPEC_USAGE != 0 {
        entry.report(
            GpuErrorKind::Validation,
            format!("createTexture: usage 0x{usage:x} has bits WebGPU does not define"),
        );
        return wgpu::TextureUsages::empty();
    }
    wgpu::TextureUsages::from_bits_truncate(usage)
}

#[derive(Clone)]
pub struct TextureEntry {
    pub texture: wgpu::Texture,
    pub device: Id,
    pub frame_of: Option<u32>,
    pub(crate) tracked: Option<Arc<TrackedBytes>>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TextureDescriptor {
    #[serde(default)]
    label: String,
    size: Extent3d,
    #[serde(default = "one")]
    mip_level_count: u32,
    #[serde(default = "one")]
    sample_count: u32,
    #[serde(default = "d2", deserialize_with = "de::value")]
    dimension: wgpu::TextureDimension,
    #[serde(deserialize_with = "de::value")]
    format: wgpu::TextureFormat,
    usage: u32,
    #[serde(default, deserialize_with = "de::vec")]
    view_formats: Vec<wgpu::TextureFormat>,
    #[serde(default, deserialize_with = "de::opt")]
    #[allow(dead_code)]
    texture_binding_view_dimension: Option<wgpu::TextureViewDimension>,
}

fn one() -> u32 {
    1
}

fn d2() -> wgpu::TextureDimension {
    wgpu::TextureDimension::D2
}

impl TextureEntry {
    pub fn lookup(id: u32) -> Option<Self> {
        registry::get::<TextureEntry>(id).ok()
    }
}

impl WgpuTexture {
    pub(crate) fn create_internal(entry: &DeviceEntry, desc: &wgpu::TextureDescriptor<'_>) -> Id {
        let texture = entry.device.create_texture(desc);
        let tracked = TrackedBytes::new(
            Arc::clone(&entry.memory),
            TrackedKind::Texture {
                msaa: desc.sample_count > 1,
                depth_stencil: desc.format.is_depth_stencil_format(),
            },
            estimate_texture_bytes(desc),
        );
        registry::insert(TextureEntry {
            texture,
            device: entry.id,
            frame_of: None,
            tracked,
        })
    }
}

#[module]
pub struct WgpuTexture;

#[module]
impl WgpuTexture {
    pub fn create(device: u32, descriptor: JsonValue) -> Result<u32, String> {
        guard(|| {
            let entry = DeviceEntry::get(device)?;
            let desc: TextureDescriptor = parse("GPUTextureDescriptor", descriptor)?;
            let format = spec_format(desc.format)?;
            for view_format in &desc.view_formats {
                spec_format(*view_format)?;
            }
            let usage = spec_usage(&entry, desc.usage);
            Ok(Self::create_internal(
                &entry,
                &wgpu::TextureDescriptor {
                    label: Some(desc.label.as_str()).filter(|l| !l.is_empty()),
                    size: desc.size.0,
                    mip_level_count: desc.mip_level_count,
                    sample_count: desc.sample_count,
                    dimension: desc.dimension,
                    format,
                    usage,
                    view_formats: &desc.view_formats,
                },
            ))
        })
    }

    pub fn destroy(texture: u32) -> Result<(), String> {
        guard(|| {
            let (handle, tracked) = registry::with(texture, |t: &TextureEntry| {
                (t.texture.clone(), t.tracked.clone())
            })?;
            handle.destroy();
            if let Some(tracked) = tracked {
                tracked.release();
            }
            Ok(())
        })
    }
}

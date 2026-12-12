use nsh_core::{JsonValue, prelude::*};
use serde::Deserialize;

use crate::{
    api::{
        canvas_context::track_frame,
        device::DeviceEntry,
        texture::{TextureEntry, spec_format},
    },
    convert::parse,
    error::{GpuErrorKind, NativeError, guard},
    registry::{self, Id},
};

const SPEC_USAGE: u32 = 0x1f;

#[derive(Clone)]
pub struct TextureViewEntry {
    pub view: wgpu::TextureView,
    pub device: Id,
    pub frame_of: Option<u32>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TextureViewDescriptor {
    #[serde(default)]
    label: String,
    format: Option<wgpu::TextureFormat>,
    dimension: Option<wgpu::TextureViewDimension>,
    #[serde(default)]
    usage: u32,
    #[serde(default)]
    aspect: wgpu::TextureAspect,
    #[serde(default)]
    base_mip_level: u32,
    mip_level_count: Option<u32>,
    #[serde(default)]
    base_array_layer: u32,
    array_layer_count: Option<u32>,
}

impl TextureViewEntry {
    pub fn lookup(id: u32) -> Option<Self> {
        registry::get::<TextureViewEntry>(id).ok()
    }

    pub(crate) fn default_of(texture: &TextureEntry) -> Self {
        TextureViewEntry {
            view: texture
                .texture
                .create_view(&wgpu::TextureViewDescriptor::default()),
            device: texture.device,
            frame_of: texture.frame_of,
        }
    }
}

#[module]
pub struct WgpuTextureView;

#[module]
impl WgpuTextureView {
    pub fn create(texture: u32, descriptor: JsonValue) -> Result<u32, String> {
        guard(|| {
            let entry = registry::get::<TextureEntry>(texture)?;
            let desc: TextureViewDescriptor = parse("GPUTextureViewDescriptor", descriptor)?;
            create_view(&entry, desc)
        })
    }

    pub fn create_default(texture: u32) -> Result<u32, String> {
        guard(|| {
            let entry = registry::get::<TextureEntry>(texture)?;
            create_view(&entry, TextureViewDescriptor::default())
        })
    }
}

fn create_view(entry: &TextureEntry, desc: TextureViewDescriptor) -> Result<u32, NativeError> {
    let format = desc.format.map(spec_format).transpose()?;
    if matches!(
        desc.aspect,
        wgpu::TextureAspect::Plane0 | wgpu::TextureAspect::Plane1 | wgpu::TextureAspect::Plane2
    ) {
        return Err(NativeError::type_error(
            "aspect: planes are not a valid GPUTextureAspect",
        ));
    }
    let usage = if desc.usage & !SPEC_USAGE != 0 {
        DeviceEntry::get(entry.device)?.report(
            GpuErrorKind::Validation,
            format!(
                "createView: usage 0x{:x} has bits WebGPU does not define",
                desc.usage
            ),
        );
        Some(wgpu::TextureUsages::empty())
    } else {
        (desc.usage != 0).then(|| wgpu::TextureUsages::from_bits_truncate(desc.usage))
    };
    let view = entry.texture.create_view(&wgpu::TextureViewDescriptor {
        label: Some(desc.label.as_str()).filter(|l| !l.is_empty()),
        format,
        dimension: desc.dimension,
        usage,
        aspect: desc.aspect,
        base_mip_level: desc.base_mip_level,
        mip_level_count: desc.mip_level_count,
        base_array_layer: desc.base_array_layer,
        array_layer_count: desc.array_layer_count,
    });
    let id = registry::insert(TextureViewEntry {
        view,
        device: entry.device,
        frame_of: entry.frame_of,
    });
    track_frame(entry.frame_of, id);
    Ok(id)
}

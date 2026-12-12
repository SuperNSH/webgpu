use nsh_core::{JsonValue, prelude::*};
use parking_lot::{Mutex, MutexGuard};
use rustc_hash::{FxBuildHasher, FxHashMap};
use serde::Deserialize;

use crate::{
    api::{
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

static FRAMES: Mutex<FxHashMap<u32, Vec<Id>>> = Mutex::new(FxHashMap::with_hasher(FxBuildHasher));

fn frames() -> MutexGuard<'static, FxHashMap<u32, Vec<Id>>> {
    FRAMES.lock()
}

pub(crate) fn track_frame(context: Option<u32>, id: Id) {
    if let Some(context) = context {
        let mut frames = frames();
        let ids = frames.entry(context).or_default();
        // why: a context can present for its whole life without a reconfigure draining this.
        if ids.len() >= 64 && ids.len().is_power_of_two() {
            ids.retain(|id| registry::contains(*id));
        }
        ids.push(id);
    }
}

pub(crate) fn forget_frames(context: u32) {
    frames().remove(&context);
}

pub(crate) fn expire_frames(context: u32) {
    let ids = frames().remove(&context).unwrap_or_default();
    let mut textures = Vec::new();
    let mut views = Vec::new();
    for id in ids {
        if let Ok(t) = registry::get::<TextureEntry>(id) {
            if t.frame_of == Some(context) {
                let texture = &t.texture;
                textures.push((
                    id,
                    (t.device, texture.size(), texture.format(), texture.usage()),
                ));
            }
        } else if let Ok(v) = registry::get::<TextureViewEntry>(id)
            && v.frame_of == Some(context)
        {
            views.push((id, (v.device, v.view.texture().format())));
        }
    }
    for (id, (device, size, format, usage)) in textures {
        let Ok(entry) = DeviceEntry::get(device) else {
            registry::release(id);
            continue;
        };
        let texture = expired(&entry.device, size, format, usage);
        texture.destroy();
        registry::replace(
            id,
            TextureEntry {
                texture,
                device,
                frame_of: None,
            },
        );
    }
    for (id, (device, format)) in views {
        let Ok(entry) = DeviceEntry::get(device) else {
            registry::release(id);
            continue;
        };
        let size = wgpu::Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        };
        let usage = wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING;
        let texture = expired(&entry.device, size, format, usage);
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        texture.destroy();
        registry::replace(
            id,
            TextureViewEntry {
                view,
                device,
                frame_of: None,
            },
        );
    }
}

fn expired(
    device: &wgpu::Device,
    size: wgpu::Extent3d,
    format: wgpu::TextureFormat,
    usage: wgpu::TextureUsages,
) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("an expired canvas frame"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage,
        view_formats: &[],
    })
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

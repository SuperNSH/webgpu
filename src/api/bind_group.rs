use std::num::NonZeroU64;

use nsh_core::{JsonValue, prelude::*};
use smallvec::SmallVec;

use crate::{
    api::{
        bind_group_layout::BindGroupLayoutEntry, buffer::BufferEntry, device::DeviceEntry,
        external_texture::ExternalTextureEntry, sampler::SamplerEntry, texture::TextureEntry,
        texture_view::TextureViewEntry,
    },
    convert::{Dict, FromJson, invalid, read},
    error::{GpuErrorKind, NativeError, guard},
    registry::{self, Entry as _, Id},
};

#[derive(Clone)]
pub struct BindGroupEntry {
    pub bind_group: wgpu::BindGroup,
    pub device: Id,
    pub valid: bool,
}

impl BindGroupEntry {
    pub fn lookup(id: u32) -> Option<Self> {
        registry::get::<BindGroupEntry>(id).ok()
    }
}

enum Resource {
    Object(Id),
    Buffer {
        buffer: Id,
        offset: u64,
        size: Option<u64>,
    },
}

impl FromJson<'_> for Resource {
    fn from_json(value: &JsonValue) -> Result<Self, String> {
        match value {
            JsonValue::Number(_) => u32::from_json(value).map(Resource::Object),
            JsonValue::Object(_) => {
                let d = Dict::from_json(value)?;
                Ok(Resource::Buffer {
                    buffer: d.req("buffer")?,
                    offset: d.or("offset", 0)?,
                    size: d.opt("size")?,
                })
            }
            other => Err(invalid(other, "a GPUBindingResource")),
        }
    }
}

struct Entry {
    binding: u32,
    resource: Resource,
}

impl FromJson<'_> for Entry {
    fn from_json(value: &JsonValue) -> Result<Self, String> {
        let d = Dict::from_json(value)?;
        Ok(Self {
            binding: d.req("binding")?,
            resource: d.req("resource")?,
        })
    }
}

struct BindGroupDescriptor<'a> {
    label: &'a str,
    layout: Id,
    entries: SmallVec<[Entry; 16]>,
}

impl<'a> FromJson<'a> for BindGroupDescriptor<'a> {
    fn from_json(value: &'a JsonValue) -> Result<Self, String> {
        let d = Dict::from_json(value)?;
        let entries: &[JsonValue] = d.req("entries")?;
        Ok(Self {
            label: d.or("label", "")?,
            layout: d.req("layout")?,
            entries: entries
                .iter()
                .map(Entry::from_json)
                .collect::<Result<_, _>>()
                .map_err(|e| format!("entries: {e}"))?,
        })
    }
}

enum Bound {
    Sampler(SamplerEntry),
    View(wgpu::TextureView),
    Buffer {
        buffer: wgpu::Buffer,
        offset: u64,
        size: Option<NonZeroU64>,
    },
    External(wgpu::ExternalTexture),
}

impl Bound {
    fn of(resource: &Resource) -> Result<Self, NativeError> {
        match resource {
            Resource::Buffer {
                buffer,
                offset,
                size,
            } => Ok(Bound::Buffer {
                buffer: registry::with(*buffer, |b: &BufferEntry| b.buffer.clone())?,
                offset: *offset,
                size: size.and_then(NonZeroU64::new),
            }),
            Resource::Object(id) => Self::object(*id),
        }
    }

    fn object(id: Id) -> Result<Self, NativeError> {
        let bound = match registry::tag_of(id) {
            SamplerEntry::TAG => registry::with(id, |s: &SamplerEntry| Bound::Sampler(s.clone())),
            TextureViewEntry::TAG => {
                registry::with(id, |v: &TextureViewEntry| Bound::View(v.view.clone()))
            }
            TextureEntry::TAG => registry::with(id, |t: &TextureEntry| {
                Bound::View(TextureViewEntry::default_of(t).view)
            }),
            BufferEntry::TAG => registry::with(id, |b: &BufferEntry| Bound::Buffer {
                buffer: b.buffer.clone(),
                offset: 0,
                size: None,
            }),
            ExternalTextureEntry::TAG => registry::with(id, |e: &ExternalTextureEntry| {
                Bound::External(e.external_texture.clone())
            }),
            _ => return Err(not_bindable(id)),
        };
        bound.map_err(|_| not_bindable(id))
    }

    fn resource(&self) -> wgpu::BindingResource<'_> {
        match self {
            Bound::Sampler(s) => wgpu::BindingResource::Sampler(&s.sampler),
            Bound::View(v) => wgpu::BindingResource::TextureView(v),
            Bound::Buffer {
                buffer,
                offset,
                size,
            } => wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                buffer,
                offset: *offset,
                size: *size,
            }),
            Bound::External(t) => wgpu::BindingResource::ExternalTexture(t),
        }
    }
}

fn not_bindable(id: Id) -> NativeError {
    if registry::contains(id) {
        NativeError::type_error(format!("object {id} is not a GPUBindingResource"))
    } else {
        NativeError::type_error(format!("no object {id} (released?)"))
    }
}

#[module]
pub struct WgpuBindGroup;

#[module]
impl WgpuBindGroup {
    pub fn create(device: u32, descriptor: JsonValue) -> Result<u32, String> {
        guard(|| {
            let entry = DeviceEntry::get(device)?;
            let desc: BindGroupDescriptor = read("GPUBindGroupDescriptor", &descriptor)?;
            let layout = registry::get::<BindGroupLayoutEntry>(desc.layout)?;
            let bound = desc
                .entries
                .iter()
                .map(|e| Bound::of(&e.resource))
                .collect::<Result<SmallVec<[Bound; 16]>, _>>()?;
            let mut valid = layout.valid;
            if let Some(e) = desc
                .entries
                .iter()
                .find(|e| matches!(e.resource, Resource::Buffer { size: Some(0), .. }))
            {
                valid = false;
                entry.report(
                    GpuErrorKind::Validation,
                    format!(
                        "createBindGroup: the buffer binding at {} has size 0",
                        e.binding
                    ),
                );
            }
            if !layout.valid {
                entry.report(
                    GpuErrorKind::Validation,
                    "createBindGroup: its layout is invalid",
                );
            }
            if let Some(e) = desc
                .entries
                .iter()
                .zip(&bound)
                .find(|(_, b)| matches!(b, Bound::Sampler(s) if !s.valid))
            {
                valid = false;
                entry.report(
                    GpuErrorKind::Validation,
                    format!(
                        "createBindGroup: the sampler at binding {} is invalid",
                        e.0.binding
                    ),
                );
            }
            let entries: SmallVec<[wgpu::BindGroupEntry<'_>; 16]> = desc
                .entries
                .iter()
                .zip(&bound)
                .map(|(e, b)| wgpu::BindGroupEntry {
                    binding: e.binding,
                    resource: b.resource(),
                })
                .collect();
            let bind_group = entry.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some(desc.label).filter(|l| !l.is_empty()),
                layout: &layout.layout,
                entries: &entries,
            });
            Ok(registry::insert(BindGroupEntry {
                bind_group,
                device,
                valid,
            }))
        })
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::Bound;
    use crate::{
        api::{device::DeviceEntry, sampler::SamplerEntry, texture::TextureEntry},
        registry,
    };

    #[test]
    fn a_bound_object_is_found_by_its_tag_and_a_wrong_one_is_named() {
        let adapter = crate::instance::request_adapter(&Default::default()).expect("an adapter");
        let (device, queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
                .expect("a device");
        let device_id = DeviceEntry::register(device.clone(), queue, Some(adapter));
        let sampler = registry::insert(SamplerEntry {
            sampler: device.create_sampler(&wgpu::SamplerDescriptor::default()),
            device: device_id,
            comparison: false,
            valid: true,
        });
        let texture = registry::insert(TextureEntry {
            texture: device.create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d {
                    width: 1,
                    height: 1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            }),
            device: device_id,
            frame_of: None,
            tracked: None,
        });
        assert!(matches!(Bound::object(sampler), Ok(Bound::Sampler(_))));
        let before = registry::locks_taken();
        assert!(matches!(Bound::object(texture), Ok(Bound::View(_))));
        let after = registry::locks_taken();
        assert_eq!((after.0 - before.0, after.1 - before.1), (1, 0));
        let message = |id| Bound::object(id).err().map(|e| e.message);
        assert_eq!(
            message(device_id),
            Some(format!("object {device_id} is not a GPUBindingResource"))
        );
        registry::release(sampler);
        assert_eq!(
            message(sampler),
            Some(format!("no object {sampler} (released?)"))
        );
        registry::release(texture);
        registry::release(device_id);
    }
}

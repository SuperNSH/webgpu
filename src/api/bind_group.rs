use std::num::NonZeroU64;

use nsh_core::{JsonValue, prelude::*};
use smallvec::SmallVec;

use crate::{
    api::{
        bind_group_layout::BindGroupLayoutEntry,
        buffer::BufferEntry,
        device::DeviceEntry,
        external_texture::{ExternalSource, ExternalTextureEntry},
        sampler::SamplerEntry,
        texture::TextureEntry,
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

#[derive(Clone, Copy)]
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

enum LookupError {
    Buffer(Id),
    NotBindable(Id),
}

impl LookupError {
    fn into_native(self) -> NativeError {
        match self {
            LookupError::Buffer(id) => registry::missing::<BufferEntry>(id),
            LookupError::NotBindable(id) => not_bindable(id),
        }
    }
}

enum Pending {
    Empty,
    Bound(Bound),
    Texture(wgpu::Texture),
}

fn record_error(first: &mut Option<(usize, LookupError)>, index: usize, error: LookupError) {
    if first.as_ref().is_none_or(|(i, _)| index < *i) {
        *first = Some((index, error));
    }
}

fn resolve_tag<T: registry::Entry>(
    entries: &[Entry],
    pending: &mut [Pending],
    first_error: &mut Option<(usize, LookupError)>,
    wrap: impl Fn(&T) -> Pending,
) {
    let guard = registry::read_table::<T>();
    let limit = first_error.as_ref().map_or(entries.len(), |(i, _)| *i);
    for (i, entry) in entries[..limit].iter().enumerate() {
        if let Resource::Object(id) = entry.resource
            && registry::tag_of(id) == T::TAG
        {
            match guard.get(id) {
                Some(item) => pending[i] = wrap(item),
                None => {
                    record_error(first_error, i, LookupError::NotBindable(id));
                    break;
                }
            }
        }
    }
    drop(guard);
}

impl Bound {
    fn resolve_all(entries: &[Entry]) -> Result<SmallVec<[Bound; 16]>, NativeError> {
        let mut pending: SmallVec<[Pending; 16]> = SmallVec::with_capacity(entries.len());
        pending.resize_with(entries.len(), || Pending::Empty);
        let mut need_buffer = false;
        let mut need_sampler = false;
        let mut need_view = false;
        let mut need_texture = false;
        let mut need_external = false;
        let mut first_error = None;
        for (i, entry) in entries.iter().enumerate() {
            match entry.resource {
                Resource::Buffer { .. } => need_buffer = true,
                Resource::Object(id) => match registry::tag_of(id) {
                    BufferEntry::TAG => need_buffer = true,
                    SamplerEntry::TAG => need_sampler = true,
                    TextureViewEntry::TAG => need_view = true,
                    TextureEntry::TAG => need_texture = true,
                    ExternalTextureEntry::TAG => need_external = true,
                    _ => {
                        first_error = Some((i, LookupError::NotBindable(id)));
                        break;
                    }
                },
            }
        }
        if need_buffer {
            let guard = registry::read_table::<BufferEntry>();
            let limit = first_error.as_ref().map_or(entries.len(), |(i, _)| *i);
            for (i, entry) in entries[..limit].iter().enumerate() {
                match entry.resource {
                    Resource::Buffer {
                        buffer,
                        offset,
                        size,
                    } => match guard.get(buffer) {
                        Some(b) => {
                            pending[i] = Pending::Bound(Bound::Buffer {
                                buffer: b.buffer.clone(),
                                offset,
                                size: size.and_then(NonZeroU64::new),
                            });
                        }
                        None => {
                            record_error(&mut first_error, i, LookupError::Buffer(buffer));
                            break;
                        }
                    },
                    Resource::Object(id) if registry::tag_of(id) == BufferEntry::TAG => {
                        match guard.get(id) {
                            Some(b) => {
                                pending[i] = Pending::Bound(Bound::Buffer {
                                    buffer: b.buffer.clone(),
                                    offset: 0,
                                    size: None,
                                });
                            }
                            None => {
                                record_error(&mut first_error, i, LookupError::NotBindable(id));
                                break;
                            }
                        }
                    }
                    _ => {}
                }
            }
            drop(guard);
        }
        if need_sampler {
            resolve_tag::<SamplerEntry>(entries, &mut pending, &mut first_error, |s| {
                Pending::Bound(Bound::Sampler(s.clone()))
            });
        }
        if need_view {
            resolve_tag::<TextureViewEntry>(entries, &mut pending, &mut first_error, |v| {
                Pending::Bound(Bound::View(v.view.clone()))
            });
        }
        if need_texture {
            resolve_tag::<TextureEntry>(entries, &mut pending, &mut first_error, |t| {
                Pending::Texture(t.texture.clone())
            });
        }
        if need_external {
            resolve_tag::<ExternalTextureEntry>(entries, &mut pending, &mut first_error, |e| {
                Pending::Bound(match &e.source {
                    ExternalSource::Native(external) => Bound::External(external.clone()),
                    ExternalSource::Copied(_, view) => Bound::View(view.clone()),
                })
            });
        }
        if let Some((_, error)) = first_error {
            return Err(error.into_native());
        }
        Ok(pending
            .into_iter()
            .map(|item| match item {
                Pending::Bound(bound) => bound,
                Pending::Texture(texture) => {
                    Bound::View(texture.create_view(&wgpu::TextureViewDescriptor::default()))
                }
                Pending::Empty => unreachable!("nsh-webgpu: every bind group entry was resolved"),
            })
            .collect())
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
            let bound = Bound::resolve_all(&desc.entries)?;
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
    use super::{Bound, Entry, Resource};
    use crate::{
        api::{
            buffer::WgpuBuffer, device::DeviceEntry, sampler::SamplerEntry, texture::TextureEntry,
            texture_view::TextureViewEntry,
        },
        registry,
    };

    fn test_texture(device: &wgpu::Device) -> wgpu::Texture {
        device.create_texture(&wgpu::TextureDescriptor {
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
        })
    }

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
            texture: test_texture(&device),
            device: device_id,
            frame_of: None,
            tracked: None,
        });
        let object = |id| {
            Bound::resolve_all(&[Entry {
                binding: 0,
                resource: Resource::Object(id),
            }])
            .map(|mut bound| bound.remove(0))
        };
        assert!(matches!(object(sampler), Ok(Bound::Sampler(_))));
        let before = registry::locks_taken();
        assert!(matches!(object(texture), Ok(Bound::View(_))));
        let after = registry::locks_taken();
        assert_eq!((after.0 - before.0, after.1 - before.1), (1, 0));
        let message = |id| object(id).err().map(|e| e.message);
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

    #[test]
    fn batched_lookup_takes_one_read_lock_per_resource_tag() {
        let adapter = crate::instance::request_adapter(&Default::default()).expect("an adapter");
        let (device, queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
                .expect("a device");
        let device_id = DeviceEntry::register(device.clone(), queue, Some(adapter));
        let sampler_a = registry::insert(SamplerEntry {
            sampler: device.create_sampler(&wgpu::SamplerDescriptor::default()),
            device: device_id,
            comparison: false,
            valid: true,
        });
        let sampler_b = registry::insert(SamplerEntry {
            sampler: device.create_sampler(&wgpu::SamplerDescriptor::default()),
            device: device_id,
            comparison: false,
            valid: true,
        });
        let buffer_a = WgpuBuffer::create_plain(
            device_id,
            64.0,
            wgpu::BufferUsages::UNIFORM.bits(),
            false,
            None,
        )
        .expect("buffer a");
        let buffer_b = WgpuBuffer::create_plain(
            device_id,
            64.0,
            wgpu::BufferUsages::UNIFORM.bits(),
            false,
            None,
        )
        .expect("buffer b");
        let tex_a = test_texture(&device);
        let tex_b = test_texture(&device);
        let view_a = registry::insert(TextureViewEntry {
            view: tex_a.create_view(&wgpu::TextureViewDescriptor::default()),
            device: device_id,
            frame_of: None,
        });
        let view_b = registry::insert(TextureViewEntry {
            view: tex_b.create_view(&wgpu::TextureViewDescriptor::default()),
            device: device_id,
            frame_of: None,
        });
        let texture_a = registry::insert(TextureEntry {
            texture: tex_a,
            device: device_id,
            frame_of: None,
            tracked: None,
        });
        let texture_b = registry::insert(TextureEntry {
            texture: tex_b,
            device: device_id,
            frame_of: None,
            tracked: None,
        });
        let entries = [
            Entry {
                binding: 0,
                resource: Resource::Object(sampler_a),
            },
            Entry {
                binding: 1,
                resource: Resource::Buffer {
                    buffer: buffer_a,
                    offset: 0,
                    size: Some(32),
                },
            },
            Entry {
                binding: 2,
                resource: Resource::Object(view_a),
            },
            Entry {
                binding: 3,
                resource: Resource::Object(texture_a),
            },
            Entry {
                binding: 4,
                resource: Resource::Object(sampler_b),
            },
            Entry {
                binding: 5,
                resource: Resource::Object(buffer_b),
            },
            Entry {
                binding: 6,
                resource: Resource::Object(view_b),
            },
            Entry {
                binding: 7,
                resource: Resource::Object(texture_b),
            },
        ];
        let before = registry::locks_taken();
        let bound = Bound::resolve_all(&entries).expect("resolved entries");
        let after = registry::locks_taken();
        assert_eq!((after.0 - before.0, after.1 - before.1), (4, 0));
        assert_eq!(bound.len(), 8);
        assert!(matches!(bound[0], Bound::Sampler(_)));
        assert!(matches!(bound[1], Bound::Buffer { .. }));
        assert!(matches!(bound[2], Bound::View(_)));
        assert!(matches!(bound[3], Bound::View(_)));
        assert!(matches!(bound[4], Bound::Sampler(_)));
        assert!(matches!(bound[5], Bound::Buffer { .. }));
        assert!(matches!(bound[6], Bound::View(_)));
        assert!(matches!(bound[7], Bound::View(_)));
        let missing_buffer = Bound::resolve_all(&[Entry {
            binding: 0,
            resource: Resource::Buffer {
                buffer: device_id,
                offset: 0,
                size: None,
            },
        }])
        .err()
        .map(|e| e.message);
        assert_eq!(
            missing_buffer,
            Some(format!("object {device_id} is not a BufferEntry"))
        );
        registry::release_many(&[
            sampler_a, sampler_b, buffer_a, buffer_b, texture_a, texture_b, view_a, view_b,
            device_id,
        ]);
    }
}

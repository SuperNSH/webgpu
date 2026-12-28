use std::num::NonZeroU64;

use nsh_core::{JsonValue, prelude::*};
use serde::Deserialize;

use crate::{
    api::{device::DeviceEntry, texture::spec_format},
    convert::{de, parse},
    emulate,
    error::{GpuErrorKind, guard},
    registry::{self, Id},
};

#[derive(Clone)]
pub struct BindGroupLayoutEntry {
    pub layout: wgpu::BindGroupLayout,
    pub device: Id,
    pub valid: bool,
}

impl BindGroupLayoutEntry {
    pub fn lookup(id: u32) -> Option<Self> {
        registry::get::<BindGroupLayoutEntry>(id).ok()
    }
}

const SPEC_STAGES: u32 = 0x7;

#[derive(Debug, Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum BufferBindingType {
    #[default]
    Uniform,
    Storage,
    ReadOnlyStorage,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct BufferLayout {
    #[serde(rename = "type")]
    ty: BufferBindingType,
    has_dynamic_offset: bool,
    min_binding_size: u64,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct SamplerLayout {
    #[serde(rename = "type", deserialize_with = "de::opt")]
    ty: Option<wgpu::SamplerBindingType>,
}

#[derive(Debug, Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum SampleType {
    #[default]
    Float,
    UnfilterableFloat,
    Depth,
    Sint,
    Uint,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct TextureLayout {
    sample_type: SampleType,
    #[serde(deserialize_with = "de::opt")]
    view_dimension: Option<wgpu::TextureViewDimension>,
    multisampled: bool,
}

#[derive(Debug, Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum StorageAccess {
    #[default]
    WriteOnly,
    ReadOnly,
    ReadWrite,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StorageTextureLayout {
    #[serde(default)]
    access: StorageAccess,
    #[serde(deserialize_with = "de::value")]
    format: wgpu::TextureFormat,
    #[serde(default, deserialize_with = "de::opt")]
    view_dimension: Option<wgpu::TextureViewDimension>,
}

#[derive(Debug, Default, Deserialize)]
struct ExternalTextureLayout {}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LayoutEntry {
    binding: u32,
    visibility: u32,
    buffer: Option<BufferLayout>,
    sampler: Option<SamplerLayout>,
    texture: Option<TextureLayout>,
    storage_texture: Option<StorageTextureLayout>,
    external_texture: Option<ExternalTextureLayout>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LayoutDescriptor {
    #[serde(default)]
    label: String,
    entries: Vec<LayoutEntry>,
}

impl LayoutEntry {
    fn to_wgpu(
        &self,
        external_textures: bool,
    ) -> Result<Result<wgpu::BindGroupLayoutEntry, String>, crate::error::NativeError> {
        let binding = self.binding;
        if self.visibility & !SPEC_STAGES != 0 {
            return Ok(Err(format!(
                "binding {binding}: visibility 0x{:x} has bits GPUShaderStage does not define",
                self.visibility
            )));
        }
        let set = [
            self.buffer.is_some(),
            self.sampler.is_some(),
            self.texture.is_some(),
            self.storage_texture.is_some(),
            self.external_texture.is_some(),
        ]
        .into_iter()
        .filter(|b| *b)
        .count();
        if set != 1 {
            return Ok(Err(format!(
                "binding {binding}: exactly one of buffer, sampler, texture, storageTexture and externalTexture must be given, not {set}"
            )));
        }
        let ty = if let Some(b) = &self.buffer {
            wgpu::BindingType::Buffer {
                ty: match b.ty {
                    BufferBindingType::Uniform => wgpu::BufferBindingType::Uniform,
                    BufferBindingType::Storage => {
                        wgpu::BufferBindingType::Storage { read_only: false }
                    }
                    BufferBindingType::ReadOnlyStorage => {
                        wgpu::BufferBindingType::Storage { read_only: true }
                    }
                },
                has_dynamic_offset: b.has_dynamic_offset,
                min_binding_size: NonZeroU64::new(b.min_binding_size),
            }
        } else if let Some(s) = &self.sampler {
            wgpu::BindingType::Sampler(s.ty.unwrap_or(wgpu::SamplerBindingType::Filtering))
        } else if let Some(t) = &self.texture {
            wgpu::BindingType::Texture {
                sample_type: match t.sample_type {
                    SampleType::Float => wgpu::TextureSampleType::Float { filterable: true },
                    SampleType::UnfilterableFloat => {
                        wgpu::TextureSampleType::Float { filterable: false }
                    }
                    SampleType::Depth => wgpu::TextureSampleType::Depth,
                    SampleType::Sint => wgpu::TextureSampleType::Sint,
                    SampleType::Uint => wgpu::TextureSampleType::Uint,
                },
                view_dimension: t.view_dimension.unwrap_or(wgpu::TextureViewDimension::D2),
                multisampled: t.multisampled,
            }
        } else if let Some(t) = &self.storage_texture {
            wgpu::BindingType::StorageTexture {
                access: match t.access {
                    StorageAccess::WriteOnly => wgpu::StorageTextureAccess::WriteOnly,
                    StorageAccess::ReadOnly => wgpu::StorageTextureAccess::ReadOnly,
                    StorageAccess::ReadWrite => wgpu::StorageTextureAccess::ReadWrite,
                },
                format: spec_format(t.format)?,
                view_dimension: t.view_dimension.unwrap_or(wgpu::TextureViewDimension::D2),
            }
        } else if external_textures {
            wgpu::BindingType::ExternalTexture
        } else {
            wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            }
        };
        Ok(Ok(wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::from_bits_truncate(self.visibility),
            ty,
            count: None,
        }))
    }
}

#[module]
pub struct WgpuBindGroupLayout;

#[module]
impl WgpuBindGroupLayout {
    pub fn create(device: u32, descriptor: JsonValue) -> Result<u32, String> {
        guard(|| {
            let entry = DeviceEntry::get(device)?;
            let desc: LayoutDescriptor = parse("GPUBindGroupLayoutDescriptor", descriptor)?;
            let mut entries = Vec::with_capacity(desc.entries.len());
            let mut problem = None;
            for e in &desc.entries {
                match e.to_wgpu(emulate::has_external_textures(&entry.device))? {
                    Ok(e) => entries.push(e),
                    Err(message) => {
                        problem.get_or_insert(message);
                    }
                }
            }
            if let Some(message) = &problem {
                entry.report(
                    GpuErrorKind::Validation,
                    format!("createBindGroupLayout: {message}"),
                );
            }
            let layout = entry
                .device
                .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                    label: Some(desc.label.as_str()).filter(|l| !l.is_empty()),
                    entries: if problem.is_some() { &[] } else { &entries },
                });
            Ok(registry::insert(BindGroupLayoutEntry {
                layout,
                device,
                valid: problem.is_none(),
            }))
        })
    }
}

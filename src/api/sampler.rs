use nsh_core::{JsonValue, prelude::*};
use serde::Deserialize;

use crate::{
    api::device::DeviceEntry,
    convert::{de, parse},
    error::{GpuErrorKind, guard},
    registry::{self, Id},
};

#[derive(Clone)]
pub struct SamplerEntry {
    pub sampler: wgpu::Sampler,
    pub device: Id,
    pub comparison: bool,
    pub valid: bool,
}

impl SamplerEntry {
    pub fn lookup(id: u32) -> Option<Self> {
        registry::get::<SamplerEntry>(id).ok()
    }
}

#[derive(Debug, Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum AddressMode {
    #[default]
    ClampToEdge,
    Repeat,
    MirrorRepeat,
}

impl AddressMode {
    fn to_wgpu(self) -> wgpu::AddressMode {
        match self {
            AddressMode::ClampToEdge => wgpu::AddressMode::ClampToEdge,
            AddressMode::Repeat => wgpu::AddressMode::Repeat,
            AddressMode::MirrorRepeat => wgpu::AddressMode::MirrorRepeat,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct SamplerDescriptor {
    label: String,
    address_mode_u: AddressMode,
    address_mode_v: AddressMode,
    address_mode_w: AddressMode,
    #[serde(deserialize_with = "de::value")]
    mag_filter: wgpu::FilterMode,
    #[serde(deserialize_with = "de::value")]
    min_filter: wgpu::FilterMode,
    #[serde(deserialize_with = "de::value")]
    mipmap_filter: wgpu::MipmapFilterMode,
    lod_min_clamp: f32,
    lod_max_clamp: f32,
    #[serde(deserialize_with = "de::opt")]
    compare: Option<wgpu::CompareFunction>,
    max_anisotropy: u16,
}

impl Default for SamplerDescriptor {
    fn default() -> Self {
        Self {
            label: String::new(),
            address_mode_u: AddressMode::default(),
            address_mode_v: AddressMode::default(),
            address_mode_w: AddressMode::default(),
            mag_filter: wgpu::FilterMode::Nearest,
            min_filter: wgpu::FilterMode::Nearest,
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
            lod_min_clamp: 0.0,
            lod_max_clamp: 32.0,
            compare: None,
            max_anisotropy: 1,
        }
    }
}

fn invalid(desc: &SamplerDescriptor) -> Option<String> {
    if desc.lod_min_clamp < 0.0 || desc.lod_max_clamp < desc.lod_min_clamp {
        return Some(format!(
            "createSampler: lodMinClamp {} must be >= 0 and lodMaxClamp {} >= lodMinClamp",
            desc.lod_min_clamp, desc.lod_max_clamp
        ));
    }
    if desc.max_anisotropy < 1 {
        return Some("createSampler: maxAnisotropy must be at least 1".into());
    }
    if desc.max_anisotropy > 1
        && (desc.mag_filter != wgpu::FilterMode::Linear
            || desc.min_filter != wgpu::FilterMode::Linear
            || desc.mipmap_filter != wgpu::MipmapFilterMode::Linear)
    {
        return Some(format!(
            "createSampler: maxAnisotropy {} needs magFilter, minFilter and mipmapFilter \"linear\"",
            desc.max_anisotropy
        ));
    }
    None
}

#[module]
pub struct WgpuSampler;

#[module]
impl WgpuSampler {
    pub fn create(device: u32, descriptor: JsonValue) -> Result<u32, String> {
        guard(|| {
            let entry = DeviceEntry::get(device)?;
            let desc: SamplerDescriptor = parse("GPUSamplerDescriptor", descriptor)?;
            let problem = invalid(&desc);
            if let Some(message) = &problem {
                entry.report(GpuErrorKind::Validation, message.clone());
            }
            let anisotropy = if problem.is_some() {
                1
            } else {
                desc.max_anisotropy.min(16)
            };
            let sampler = entry.device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some(desc.label.as_str()).filter(|l| !l.is_empty()),
                address_mode_u: desc.address_mode_u.to_wgpu(),
                address_mode_v: desc.address_mode_v.to_wgpu(),
                address_mode_w: desc.address_mode_w.to_wgpu(),
                mag_filter: desc.mag_filter,
                min_filter: desc.min_filter,
                mipmap_filter: desc.mipmap_filter,
                lod_min_clamp: if problem.is_some() {
                    0.0
                } else {
                    desc.lod_min_clamp
                },
                lod_max_clamp: if problem.is_some() {
                    32.0
                } else {
                    desc.lod_max_clamp
                },
                compare: desc.compare,
                anisotropy_clamp: anisotropy,
                border_color: None,
            });
            Ok(registry::insert(SamplerEntry {
                sampler,
                device,
                comparison: desc.compare.is_some(),
                valid: problem.is_none(),
            }))
        })
    }
}

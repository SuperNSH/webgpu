use nsh_core::{JsonValue, prelude::*};
use serde::Deserialize;
use serde_json::json;

#[cfg(target_arch = "wasm32")]
use crate::api::gpu::blocking;

use crate::{
    api::{
        bind_group_layout::BindGroupLayoutEntry,
        device::DeviceEntry,
        render_pipeline::{LayoutRef, Stage},
    },
    convert::parse,
    error::{NativeError, explaining_internal_errors, guard, in_pipeline_scopes},
    registry::{self, Id},
};

#[derive(Clone)]
pub struct ComputePipelineEntry {
    pub pipeline: wgpu::ComputePipeline,
    pub device: Id,
}

impl ComputePipelineEntry {
    pub fn lookup(id: u32) -> Option<Self> {
        registry::get::<ComputePipelineEntry>(id).ok()
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ComputePipelineDescriptor {
    #[serde(default)]
    label: String,
    layout: LayoutRef,
    compute: Stage,
}

struct Prepared {
    device: wgpu::Device,
    desc: ComputePipelineDescriptor,
    layout: Option<wgpu::PipelineLayout>,
    module: wgpu::ShaderModule,
    pipeline_cache: Option<wgpu::PipelineCache>,
}

fn prepare(entry: &DeviceEntry, descriptor: JsonValue) -> Result<Prepared, NativeError> {
    let desc: ComputePipelineDescriptor = parse("GPUComputePipelineDescriptor", descriptor)?;
    let layout = desc.layout.resolve()?;
    let module = desc.compute.resolve()?.0;
    Ok(Prepared {
        device: entry.device.clone(),
        desc,
        layout,
        module,
        pipeline_cache: entry.pipeline_cache.as_ref().map(|c| c.cache().clone()),
    })
}

impl Prepared {
    fn build(&self) -> wgpu::ComputePipeline {
        let constants = self.desc.compute.constants();
        self.device
            .create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(self.desc.label.as_str()).filter(|l| !l.is_empty()),
                layout: self.layout.as_ref(),
                module: &self.module,
                entry_point: self.desc.compute.entry_point.as_deref(),
                compilation_options: wgpu::PipelineCompilationOptions {
                    constants: &constants,
                    zero_initialize_workgroup_memory: true,
                },
                cache: self.pipeline_cache.as_ref(),
            })
    }
}

#[module]
pub struct WgpuComputePipeline;

#[module]
impl WgpuComputePipeline {
    pub fn create(device: u32, descriptor: JsonValue) -> Result<u32, String> {
        guard(|| {
            let entry = DeviceEntry::get(device)?;
            let prepared = prepare(&entry, descriptor)?;
            let (pipeline, error) = explaining_internal_errors(&entry.device, || prepared.build());
            if let Some((kind, message)) = error {
                entry.report(kind, message);
            }
            if let Some(cache) = &entry.pipeline_cache {
                cache.mark_dirty();
            }
            Ok(registry::insert(ComputePipelineEntry { pipeline, device }))
        })
    }

    pub async fn create_async(device: u32, descriptor: JsonValue) -> Result<JsonValue, String> {
        let (entry, prepared) = guard(|| {
            let entry = DeviceEntry::get(device)?;
            let prepared = prepare(&entry, descriptor)?;
            Ok((entry, prepared))
        })?;
        let compiled = blocking(move || in_pipeline_scopes(&prepared.device, || prepared.build()))
            .await
            .map_err(|e| NativeError::operation(format!("createComputePipelineAsync: {e}")))?;
        Ok(match compiled {
            Ok(pipeline) => {
                if let Some(cache) = &entry.pipeline_cache {
                    cache.mark_dirty();
                }
                json!({ "id": registry::insert(ComputePipelineEntry { pipeline, device }) })
            }
            Err(error) => error.to_json(),
        })
    }

    pub fn get_bind_group_layout(pipeline: u32, index: u32) -> Result<u32, String> {
        guard(|| {
            let entry = registry::get::<ComputePipelineEntry>(pipeline)?;
            let layout = entry.pipeline.get_bind_group_layout(index);
            Ok(registry::insert(BindGroupLayoutEntry {
                layout,
                device: entry.device,
                valid: true,
            }))
        })
    }
}

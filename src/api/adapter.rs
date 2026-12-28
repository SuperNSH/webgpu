use std::collections::BTreeMap;

#[cfg(any(target_os = "linux", target_os = "android", windows))]
use ash::vk;
use nsh_core::{JsonValue, prelude::*};
use parking_lot::Mutex;
use rustc_hash::{FxBuildHasher, FxHashSet};
use serde::{Deserialize, Serialize};
use serde_json::json;

#[cfg(target_arch = "wasm32")]
use crate::api::gpu::blocking;
use crate::{
    api::{device::DeviceEntry, features, limits},
    convert::parse,
    error::{NativeError, guard},
    registry::{self, Id},
};

const SPEC_IMMEDIATE_SIZE: u32 = 64;

fn architecture(adapter: &wgpu::Adapter) -> String {
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    if let Some(architecture) = crate::interop::apple::architecture(adapter) {
        return architecture;
    }
    let _ = adapter;
    String::new()
}

pub(crate) fn describe(
    info: &wgpu::AdapterInfo,
    adapter: Option<&wgpu::Adapter>,
    fallback: bool,
) -> JsonValue {
    let (vk_driver_version, memory_heaps) = adapter.map_or_else(Default::default, vulkan_details);
    json!({
        "vendor": vendor_name(info),
        "architecture": adapter.map(architecture).unwrap_or_default(),
        "device": if info.device == 0 { String::new() } else { format!("0x{:x}", info.device) },
        "description": info.name,
        "subgroupMinSize": info.subgroup_min_size,
        "subgroupMaxSize": info.subgroup_max_size,
        "isFallbackAdapter": fallback || info.device_type == wgpu::DeviceType::Cpu,
        "backend": backend_name(info.backend),
        "type": type_name(info.device_type),
        "vkDriverVersion": vk_driver_version,
        "memoryHeaps": memory_heaps,
    })
}

#[derive(Clone)]
pub struct AdapterEntry {
    pub adapter: wgpu::Adapter,
    pub fallback: bool,
}

static CONSUMED: Mutex<FxHashSet<Id>> = Mutex::new(FxHashSet::with_hasher(FxBuildHasher));

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DeviceDescriptor {
    #[serde(default)]
    label: String,
    #[serde(default)]
    required_features: Vec<String>,
    #[serde(default)]
    required_limits: BTreeMap<String, f64>,
}

fn vendor_name(info: &wgpu::AdapterInfo) -> String {
    let by_id = match info.vendor {
        0x106b => "apple",
        0x10de => "nvidia",
        0x1002 | 0x1022 => "amd",
        0x8086 => "intel",
        0x13b5 => "arm",
        0x5143 => "qualcomm",
        0x1010 => "img-tec",
        0x14e4 => "broadcom",
        0x1af4 => "red-hat",
        0x10005 => "mesa",
        0x1414 => "microsoft",
        0x15ad => "vmware",
        _ => "",
    };
    if !by_id.is_empty() {
        return by_id.into();
    }
    if info.backend == wgpu::Backend::Metal && info.name.starts_with("Apple") {
        return "apple".into();
    }
    String::new()
}

fn backend_name(backend: wgpu::Backend) -> &'static str {
    match backend {
        wgpu::Backend::Noop => "null",
        wgpu::Backend::BrowserWebGpu => "WebGPU",
        wgpu::Backend::Dx12 => "D3D12",
        wgpu::Backend::Metal => "metal",
        wgpu::Backend::Vulkan => "vulkan",
        wgpu::Backend::Gl => {
            if cfg!(target_os = "android") {
                "openGLES"
            } else {
                "openGL"
            }
        }
    }
}

fn type_name(ty: wgpu::DeviceType) -> &'static str {
    match ty {
        wgpu::DeviceType::DiscreteGpu => "discrete GPU",
        wgpu::DeviceType::IntegratedGpu => "integrated GPU",
        wgpu::DeviceType::Cpu => "CPU",
        wgpu::DeviceType::VirtualGpu | wgpu::DeviceType::Other => "unknown",
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
struct MemoryHeap {
    size: u64,
    properties: u32,
}

#[cfg(any(target_os = "linux", target_os = "android", windows))]
fn memory_heaps(heaps: &[vk::MemoryHeap], types: &[vk::MemoryType]) -> Vec<MemoryHeap> {
    // why: Chromium's GPUHeapProperty uses HOST_UNCACHED=8 and HOST_CACHED=16, unlike Vulkan.
    const DEVICE_LOCAL: u32 = 1;
    const HOST_VISIBLE: u32 = 2;
    const HOST_COHERENT: u32 = 4;
    const HOST_UNCACHED: u32 = 8;
    const HOST_CACHED: u32 = 16;

    let mut out: Vec<MemoryHeap> = heaps
        .iter()
        .map(|heap| MemoryHeap {
            size: heap.size,
            properties: if heap.flags.contains(vk::MemoryHeapFlags::DEVICE_LOCAL) {
                DEVICE_LOCAL
            } else {
                0
            },
        })
        .collect();

    for ty in types {
        let Some(heap) = out.get_mut(ty.heap_index as usize) else {
            continue;
        };
        let flags = ty.property_flags;
        if flags.contains(vk::MemoryPropertyFlags::DEVICE_LOCAL) {
            heap.properties |= DEVICE_LOCAL;
        }
        if flags.contains(vk::MemoryPropertyFlags::HOST_VISIBLE) {
            heap.properties |= HOST_VISIBLE;
            if !flags.contains(vk::MemoryPropertyFlags::HOST_CACHED) {
                heap.properties |= HOST_UNCACHED;
            }
        }
        if flags.contains(vk::MemoryPropertyFlags::HOST_COHERENT) {
            heap.properties |= HOST_COHERENT;
        }
        if flags.contains(vk::MemoryPropertyFlags::HOST_CACHED) {
            heap.properties |= HOST_CACHED;
        }
    }

    out
}

#[cfg(any(target_os = "linux", target_os = "android", windows))]
fn vulkan_details(adapter: &wgpu::Adapter) -> (Option<u32>, Vec<MemoryHeap>) {
    // SAFETY: only reads immutable physical-device metadata from the Vulkan adapter handle.
    let Some(hal) = (unsafe { adapter.as_hal::<wgpu::hal::api::Vulkan>() }) else {
        return (None, Vec::new());
    };
    let props = hal.physical_device_capabilities().properties();
    let driver_version = props.driver_version;
    let instance = hal.shared_instance().raw_instance();
    let physical_device = hal.raw_physical_device();
    // SAFETY: instance and physical_device remain valid while `hal` is held.
    let mem_props = unsafe { instance.get_physical_device_memory_properties(physical_device) };
    let heaps = memory_heaps(
        mem_props.memory_heaps_as_slice(),
        mem_props.memory_types_as_slice(),
    );
    (Some(driver_version), heaps)
}

#[cfg(not(any(target_os = "linux", target_os = "android", windows)))]
fn vulkan_details(_adapter: &wgpu::Adapter) -> (Option<u32>, Vec<MemoryHeap>) {
    (None, Vec::new())
}

#[module]
pub struct WgpuAdapter;

fn memory_hints() -> wgpu::MemoryHints {
    const MIB: u64 = 1 << 20;
    wgpu::MemoryHints::Manual {
        suballocated_device_memory_block_size: 8 * MIB..256 * MIB,
    }
}

#[module]
impl WgpuAdapter {
    pub fn info(adapter: u32) -> Result<JsonValue, String> {
        guard(|| {
            let entry = registry::get::<AdapterEntry>(adapter)?;
            Ok(describe(
                &entry.adapter.get_info(),
                Some(&entry.adapter),
                entry.fallback,
            ))
        })
    }

    pub fn features(adapter: u32) -> Result<Vec<String>, String> {
        guard(|| {
            Ok(features::names(
                registry::get::<AdapterEntry>(adapter)?.adapter.features(),
            ))
        })
    }

    pub fn limits(adapter: u32) -> Result<JsonValue, String> {
        guard(|| {
            let limits = registry::get::<AdapterEntry>(adapter)?.adapter.limits();
            Ok(json!(limits::to_map(&limits)))
        })
    }

    pub async fn request_device(adapter: u32, descriptor: JsonValue) -> Result<u32, String> {
        let entry = registry::get::<AdapterEntry>(adapter).map_err(String::from)?;
        let desc: DeviceDescriptor =
            parse("GPUDeviceDescriptor", descriptor).map_err(String::from)?;
        let required_features = features::parse(&desc.required_features).map_err(String::from)?;
        let missing = required_features - entry.adapter.features();
        if !missing.is_empty() {
            return Err(NativeError::type_error(format!(
                "requestDevice: the adapter does not support {:?}",
                features::names(missing)
            ))
            .into());
        }
        let offered = entry.adapter.limits();
        let base = crate::instance::default_limits(&entry.adapter);
        let mut required_limits =
            limits::apply(base, &desc.required_limits).map_err(String::from)?;
        if entry
            .adapter
            .features()
            .contains(wgpu::Features::IMMEDIATES)
        {
            required_limits.max_immediate_size = required_limits
                .max_immediate_size
                .max(SPEC_IMMEDIATE_SIZE.min(offered.max_immediate_size));
        }
        if !CONSUMED.lock().insert(adapter) {
            return Err(NativeError::operation(
                "requestDevice: this adapter already gave its device (it is consumed)",
            )
            .into());
        }
        let label = desc.label;
        let adapter_handle = entry.adapter.clone();
        let adapter_kept = entry.adapter.clone();
        let required_features = required_features
            | (adapter_handle.features()
                & (wgpu::Features::EXTERNAL_TEXTURE
                    | wgpu::Features::PIPELINE_CACHE
                    | wgpu::Features::IMMEDIATES));
        // why: nsh_core::cache_dir() reads the engine-thread context, so resolve before blocking().
        let cache_dir = crate::pipeline_cache::cache_dir();
        let (device, queue, pipeline_cache) = blocking(move || {
            let desc = wgpu::DeviceDescriptor {
                label: Some(label.as_str()).filter(|l| !l.is_empty()),
                required_features,
                required_limits,
                memory_hints: memory_hints(),
                ..Default::default()
            };
            pollster::block_on(adapter_handle.request_device(&desc)).map(|(device, queue)| {
                let pipeline_cache = crate::pipeline_cache::DevicePipelineCache::open(
                    &device,
                    &adapter_handle.get_info(),
                    cache_dir.as_deref(),
                );
                (device, queue, pipeline_cache)
            })
        })
        .await
        .map_err(|e| NativeError::operation(format!("requestDevice: {e}")))?
        .map_err(|e| NativeError::operation(format!("requestDevice: {e}")))?;
        Ok(DeviceEntry::register_with_cache(
            device,
            queue,
            Some(adapter_kept),
            pipeline_cache,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backend_names_match_chromium() {
        assert_eq!(backend_name(wgpu::Backend::Noop), "null");
        assert_eq!(backend_name(wgpu::Backend::BrowserWebGpu), "WebGPU");
        assert_eq!(backend_name(wgpu::Backend::Dx12), "D3D12");
        assert_eq!(backend_name(wgpu::Backend::Metal), "metal");
        assert_eq!(backend_name(wgpu::Backend::Vulkan), "vulkan");
        let expected_gl = if cfg!(target_os = "android") {
            "openGLES"
        } else {
            "openGL"
        };
        assert_eq!(backend_name(wgpu::Backend::Gl), expected_gl);
    }

    #[test]
    fn type_names_match_chromium() {
        assert_eq!(type_name(wgpu::DeviceType::DiscreteGpu), "discrete GPU");
        assert_eq!(type_name(wgpu::DeviceType::IntegratedGpu), "integrated GPU");
        assert_eq!(type_name(wgpu::DeviceType::Cpu), "CPU");
        assert_eq!(type_name(wgpu::DeviceType::VirtualGpu), "unknown");
        assert_eq!(type_name(wgpu::DeviceType::Other), "unknown");
    }

    #[cfg(any(target_os = "linux", target_os = "android", windows))]
    #[test]
    fn memory_heaps_accumulate_chromium_property_bits() {
        let heaps = [
            vk::MemoryHeap::default()
                .size(8 << 30)
                .flags(vk::MemoryHeapFlags::DEVICE_LOCAL),
            vk::MemoryHeap::default().size(16 << 30),
            vk::MemoryHeap::default().size(1 << 30),
            vk::MemoryHeap::default()
                .size(512)
                .flags(vk::MemoryHeapFlags::DEVICE_LOCAL),
        ];
        let types = [
            vk::MemoryType::default()
                .heap_index(0)
                .property_flags(vk::MemoryPropertyFlags::DEVICE_LOCAL),
            vk::MemoryType::default().heap_index(0).property_flags(
                vk::MemoryPropertyFlags::DEVICE_LOCAL
                    | vk::MemoryPropertyFlags::HOST_VISIBLE
                    | vk::MemoryPropertyFlags::HOST_COHERENT,
            ),
            vk::MemoryType::default().heap_index(1).property_flags(
                vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT,
            ),
            vk::MemoryType::default().heap_index(1).property_flags(
                vk::MemoryPropertyFlags::HOST_VISIBLE
                    | vk::MemoryPropertyFlags::HOST_COHERENT
                    | vk::MemoryPropertyFlags::HOST_CACHED,
            ),
            vk::MemoryType::default().heap_index(2).property_flags(
                vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_CACHED,
            ),
            vk::MemoryType::default()
                .heap_index(99)
                .property_flags(vk::MemoryPropertyFlags::DEVICE_LOCAL),
        ];
        assert_eq!(
            memory_heaps(&heaps, &types),
            vec![
                MemoryHeap {
                    size: 8 << 30,
                    properties: 1 | 2 | 4 | 8,
                },
                MemoryHeap {
                    size: 16 << 30,
                    properties: 2 | 4 | 8 | 16,
                },
                MemoryHeap {
                    size: 1 << 30,
                    properties: 2 | 16,
                },
                MemoryHeap {
                    size: 512,
                    properties: 1,
                },
            ]
        );
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn adapter_offering(limits: wgpu::Limits) -> u32 {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::NOOP,
            backend_options: wgpu::BackendOptions {
                noop: wgpu::NoopBackendOptions {
                    enable: true,
                    limits: Some(limits),
                    features: Some(wgpu::Features::empty()),
                    ..Default::default()
                },
                ..Default::default()
            },
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        let adapter = pollster::block_on(instance.enumerate_adapters(wgpu::Backends::NOOP))
            .pop()
            .expect("a noop adapter");
        registry::insert(AdapterEntry {
            adapter,
            fallback: false,
        })
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn an_adapter_below_a_default_limit_gives_a_device_and_refuses_more_only_when_asked() {
        use crate::api::device::WgpuDevice;

        let offered = wgpu::Limits {
            max_inter_stage_shader_variables: 15,
            ..wgpu::Limits::default()
        };
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("a tokio runtime");
        let request = |descriptor| {
            let adapter = adapter_offering(offered.clone());
            let device = runtime.block_on(WgpuAdapter::request_device(adapter, descriptor));
            registry::release(adapter);
            device
        };
        let device = request(json!({})).expect("a device with the adapter's own limit");
        assert_eq!(
            WgpuDevice::limits(device).unwrap()["maxInterStageShaderVariables"].as_f64(),
            Some(15.0)
        );
        registry::release(device);
        let error = request(json!({ "requiredLimits": { "maxInterStageShaderVariables": 16 } }))
            .expect_err("a limit the adapter cannot give");
        assert!(error.starts_with("OperationError"), "{error}");
        assert!(
            error.contains("max_inter_stage_shader_variables"),
            "{error}"
        );
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn immediates_device() -> Option<(u32, wgpu::Backend, tokio::runtime::Runtime)> {
        use crate::api::device::WgpuDevice;

        let adapter = crate::instance::request_adapter(&Default::default()).expect("an adapter");
        let offered = adapter.features().contains(wgpu::Features::IMMEDIATES);
        let backend = adapter.get_info().backend;
        let id = registry::insert(AdapterEntry {
            adapter,
            fallback: false,
        });
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("a tokio runtime");
        let descriptor = if offered {
            json!({})
        } else {
            json!({ "requiredLimits": { "maxImmediateSize": 64 } })
        };
        let device = runtime.block_on(WgpuAdapter::request_device(id, descriptor));
        registry::release(id);
        if !offered {
            let error = device.expect_err("a limit the adapter cannot give");
            assert!(error.contains("max_immediate_size"), "{error}");
            return None;
        }
        let device = device.expect("a device with immediates");
        assert!(WgpuDevice::limits(device).unwrap()["maxImmediateSize"].as_f64() >= Some(64.0));
        Some((device, backend, runtime))
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn an_immediate_that_is_not_a_struct_runs_or_is_refused_with_the_reason() {
        use crate::api::{
            compute_pipeline::WgpuComputePipeline, device::WgpuDevice,
            shader_module::WgpuShaderModule,
        };

        let Some((device, backend, runtime)) = immediates_device() else {
            return;
        };
        let module = WgpuShaderModule::create(
            device,
            json!({ "code": "var<immediate> value: vec4u;
                @group(0) @binding(0) var<storage, read_write> o: vec4u;
                @compute @workgroup_size(1) fn main() { o = value; }" }),
        )
        .unwrap();
        let descriptor =
            json!({ "layout": "auto", "compute": { "module": module, "entryPoint": "main" } });
        WgpuDevice::push_error_scope(device, "validation".to_owned()).unwrap();
        let pipeline = WgpuComputePipeline::create(device, descriptor.clone()).unwrap();
        WgpuComputePipeline::get_bind_group_layout(pipeline, 0).unwrap();
        let sync = WgpuDevice::pop_error_scope(device).unwrap();
        let made = runtime
            .block_on(WgpuComputePipeline::create_async(device, descriptor))
            .unwrap();
        if backend == wgpu::Backend::Dx12 {
            for message in [&sync["message"], &made["error"]["message"]] {
                let message = message.as_str().expect("an error");
                assert!(message.contains("needs a struct type"), "{message}");
            }
            assert_eq!(made["error"]["reason"], "internal");
        } else {
            assert!(sync.is_null(), "{sync}");
            assert!(made["id"].is_number(), "{made}");
        }
        WgpuDevice::release(device).unwrap();
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_requested_device_runs_a_shader_that_reads_immediates() {
        use crate::api::device::WgpuDevice;

        let Some((device, _, _)) = immediates_device() else {
            return;
        };
        let entry = DeviceEntry::get(device).unwrap();
        let (device_, queue) = (entry.device.clone(), entry.queue.clone());
        let out = device_.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 16,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let read = device_.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 16,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        crate::error::in_pipeline_scopes(&device_, || {
            let module = device_.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: None,
                source: wgpu::ShaderSource::Wgsl(
                    "struct Immediates { value: vec4u }
                 var<immediate> immediates: Immediates;
                 @group(0) @binding(0) var<storage, read_write> o: vec4u;
                 @compute @workgroup_size(1) fn main() { o = immediates.value; }"
                        .into(),
                ),
            });
            let pipeline = device_.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: None,
                layout: None,
                module: &module,
                entry_point: Some("main"),
                compilation_options: Default::default(),
                cache: None,
            });
            let group = device_.create_bind_group(&wgpu::BindGroupDescriptor {
                label: None,
                layout: &pipeline.get_bind_group_layout(0),
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: out.as_entire_binding(),
                }],
            });
            let mut encoder = device_.create_command_encoder(&Default::default());
            {
                let mut pass = encoder.begin_compute_pass(&Default::default());
                pass.set_pipeline(&pipeline);
                pass.set_bind_group(0, &group, &[]);
                pass.set_immediates(0, bytemuck::cast_slice(&[1u32, 2, 3, 4]));
                pass.dispatch_workgroups(1, 1, 1);
            }
            encoder.copy_buffer_to_buffer(&out, 0, &read, 0, None);
            crate::instance::submit(&queue, [encoder.finish()]);
        })
        .expect("a dispatch with immediates");
        read.slice(..)
            .map_async(wgpu::MapMode::Read, |r| r.unwrap());
        device_.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let words: Vec<u32> = read
            .slice(..)
            .get_mapped_range()
            .expect("a read mapping")
            .chunks(4)
            .map(|c| u32::from_le_bytes(c.try_into().unwrap()))
            .collect();
        assert_eq!(words, [1, 2, 3, 4]);
        WgpuDevice::release(device).unwrap();
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn adapter_info_reports_extra_fields() {
        let adapter = crate::instance::request_adapter(&Default::default()).expect("an adapter");
        let id = registry::insert(AdapterEntry {
            adapter,
            fallback: false,
        });
        let info = WgpuAdapter::info(id).expect("adapter info");
        registry::release(id);
        const BACKENDS: &[&str] = &[
            "null", "WebGPU", "D3D12", "metal", "vulkan", "openGL", "openGLES",
        ];
        let backend = info["backend"].as_str().expect("backend string");
        assert!(BACKENDS.contains(&backend), "unexpected backend: {backend}");
        let ty = info["type"].as_str().expect("type string");
        assert!(
            ["discrete GPU", "integrated GPU", "CPU", "unknown"].contains(&ty),
            "unexpected type: {ty}"
        );
        let heaps = info["memoryHeaps"].as_array().expect("memoryHeaps array");
        if backend == "vulkan" {
            assert!(info["vkDriverVersion"].is_u64());
            assert!(!heaps.is_empty());
            for heap in heaps {
                assert!(heap["size"].as_u64().is_some_and(|s| s > 0));
                assert!(heap["properties"].is_u64());
            }
        } else {
            assert!(info["vkDriverVersion"].is_null());
            assert!(heaps.is_empty());
        }
    }
}

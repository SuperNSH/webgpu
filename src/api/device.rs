use std::{
    ops::Deref,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use nsh_core::{JsonValue, prelude::*};
use parking_lot::{Mutex, MutexGuard};
use rustc_hash::{FxBuildHasher, FxHashMap};
use serde_json::json;

use crate::{
    api::{features, limits},
    error::{ErrorSink, GpuError, GpuErrorKind, NativeError, guard, post_lost},
    pipeline_cache::DevicePipelineCache,
    pump,
    registry::{self, Id},
};

pub(crate) type LostInfo = (String, String);

#[derive(Default)]
pub(crate) struct DeviceMemory {
    alive: bool,
    textures: u64,
    buffers: u64,
    msaa_textures: u64,
    depth_stencil_textures: u64,
}

#[derive(Clone, Copy)]
pub(crate) enum TrackedKind {
    Buffer,
    Texture { msaa: bool, depth_stencil: bool },
}

impl DeviceMemory {
    fn new() -> Self {
        Self {
            alive: true,
            ..Self::default()
        }
    }

    fn add(&mut self, kind: TrackedKind, bytes: u64) {
        match kind {
            TrackedKind::Buffer => self.buffers = self.buffers.saturating_add(bytes),
            TrackedKind::Texture {
                msaa,
                depth_stencil,
            } => {
                self.textures = self.textures.saturating_add(bytes);
                if msaa {
                    self.msaa_textures = self.msaa_textures.saturating_add(bytes);
                }
                if depth_stencil {
                    self.depth_stencil_textures = self.depth_stencil_textures.saturating_add(bytes);
                }
            }
        }
    }

    fn sub(&mut self, kind: TrackedKind, bytes: u64) {
        match kind {
            TrackedKind::Buffer => self.buffers = self.buffers.saturating_sub(bytes),
            TrackedKind::Texture {
                msaa,
                depth_stencil,
            } => {
                self.textures = self.textures.saturating_sub(bytes);
                if msaa {
                    self.msaa_textures = self.msaa_textures.saturating_sub(bytes);
                }
                if depth_stencil {
                    self.depth_stencil_textures = self.depth_stencil_textures.saturating_sub(bytes);
                }
            }
        }
    }

    fn clear(&mut self) {
        self.alive = false;
        self.textures = 0;
        self.buffers = 0;
        self.msaa_textures = 0;
        self.depth_stencil_textures = 0;
    }
}

pub(crate) struct TrackedBytes {
    memory: Arc<Mutex<DeviceMemory>>,
    kind: TrackedKind,
    bytes: u64,
    released: AtomicBool,
}

impl TrackedBytes {
    pub(crate) fn new(
        memory: Arc<Mutex<DeviceMemory>>,
        kind: TrackedKind,
        bytes: u64,
    ) -> Option<Arc<Self>> {
        let mut state = memory.lock();
        if !state.alive {
            return None;
        }
        state.add(kind, bytes);
        drop(state);
        Some(Arc::new(Self {
            memory,
            kind,
            bytes,
            released: AtomicBool::new(false),
        }))
    }

    pub(crate) fn release(&self) {
        if self.released.swap(true, Ordering::AcqRel) {
            return;
        }
        let mut state = self.memory.lock();
        if state.alive {
            state.sub(self.kind, self.bytes);
        }
    }
}

impl Drop for TrackedBytes {
    fn drop(&mut self) {
        self.release();
    }
}

pub(crate) fn estimate_texture_bytes(desc: &wgpu::TextureDescriptor<'_>) -> u64 {
    if desc.size.width == 0
        || desc.size.height == 0
        || desc.size.depth_or_array_layers == 0
        || desc.mip_level_count == 0
    {
        return 0;
    }
    let (bw, bh) = desc.format.block_dimensions();
    let bw = u64::from(bw.max(1));
    let bh = u64::from(bh.max(1));
    let bpp = u64::from(
        desc.format
            .block_copy_size(None)
            .unwrap_or(match desc.format {
                wgpu::TextureFormat::Stencil8 => 1,
                wgpu::TextureFormat::Depth16Unorm => 2,
                wgpu::TextureFormat::Depth24Plus
                | wgpu::TextureFormat::Depth24PlusStencil8
                | wgpu::TextureFormat::Depth32Float => 4,
                wgpu::TextureFormat::Depth32FloatStencil8 => 8,
                _ => 4,
            }),
    );
    let samples = u64::from(desc.sample_count.max(1));
    let mut total = 0u64;
    for mip in 0..desc.mip_level_count.min(32) {
        let w = u64::from(desc.size.width >> mip).max(1);
        let h = u64::from(desc.size.height >> mip).max(1);
        let d = if desc.dimension == wgpu::TextureDimension::D3 {
            u64::from(desc.size.depth_or_array_layers >> mip).max(1)
        } else {
            u64::from(desc.size.depth_or_array_layers).max(1)
        };
        let level = w
            .div_ceil(bw)
            .saturating_mul(h.div_ceil(bh))
            .saturating_mul(d)
            .saturating_mul(bpp)
            .saturating_mul(samples);
        total = total.saturating_add(level);
    }
    total
}

pub struct DeviceInner {
    pub id: Id,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub(crate) errors: Arc<ErrorSink>,
    pub(crate) lost: Arc<Mutex<Option<LostInfo>>>,
    pub(crate) adapter: Option<wgpu::Adapter>,
    pub(crate) staging: Arc<Mutex<Vec<wgpu::Buffer>>>,
    empty_vertex: OnceLock<wgpu::Buffer>,
    pub(crate) submits: Arc<pump::Submits>,
    pub(crate) memory: Arc<Mutex<DeviceMemory>>,
    pub(crate) pipeline_cache: Option<DevicePipelineCache>,
    #[cfg(target_os = "linux")]
    pub(crate) dmabuf_fd_device: OnceLock<Option<ash::khr::external_memory_fd::Device>>,
    pub(crate) external_copy: OnceLock<wgpu::RenderPipeline>,
}

impl Drop for DeviceInner {
    fn drop(&mut self) {
        if let Some(cache) = &self.pipeline_cache {
            cache.save();
        }
    }
}

#[derive(Clone)]
pub struct DeviceEntry(Arc<DeviceInner>);

impl Deref for DeviceEntry {
    type Target = DeviceInner;

    fn deref(&self) -> &DeviceInner {
        &self.0
    }
}

static RETIRED: Mutex<FxHashMap<Id, DeviceEntry>> =
    Mutex::new(FxHashMap::with_hasher(FxBuildHasher));

fn retired() -> MutexGuard<'static, FxHashMap<Id, DeviceEntry>> {
    RETIRED.lock()
}

const FORCED_LOSS: &str = "forceLossForTesting";

impl DeviceEntry {
    #[cfg(test)]
    pub(crate) fn register(
        device: wgpu::Device,
        queue: wgpu::Queue,
        adapter: Option<wgpu::Adapter>,
    ) -> Id {
        Self::register_inner(device, queue, adapter, true, None)
    }

    pub(crate) fn register_with_cache(
        device: wgpu::Device,
        queue: wgpu::Queue,
        adapter: Option<wgpu::Adapter>,
        pipeline_cache: Option<DevicePipelineCache>,
    ) -> Id {
        Self::register_inner(device, queue, adapter, true, pipeline_cache)
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn register_with(
        device: wgpu::Device,
        queue: wgpu::Queue,
        adapter: Option<wgpu::Adapter>,
        install_callbacks: bool,
    ) -> Id {
        Self::register_inner(device, queue, adapter, install_callbacks, None)
    }

    fn register_inner(
        device: wgpu::Device,
        queue: wgpu::Queue,
        adapter: Option<wgpu::Adapter>,
        install_callbacks: bool,
        pipeline_cache: Option<DevicePipelineCache>,
    ) -> Id {
        registry::insert_with(|id| {
            let errors = ErrorSink::new(id);
            let lost: Arc<Mutex<Option<LostInfo>>> = Arc::default();
            if install_callbacks {
                errors.install(&device);
                Self::forward_lost(&device, Arc::clone(&errors), Arc::clone(&lost));
            }
            DeviceEntry(Arc::new(DeviceInner {
                id,
                device,
                queue,
                errors,
                lost,
                adapter,
                staging: Arc::default(),
                empty_vertex: OnceLock::new(),
                submits: Arc::default(),
                memory: Arc::new(Mutex::new(DeviceMemory::new())),
                pipeline_cache,
                #[cfg(target_os = "linux")]
                dmabuf_fd_device: OnceLock::new(),
                external_copy: OnceLock::new(),
            }))
        })
    }

    fn forward_lost(
        device: &wgpu::Device,
        errors: Arc<ErrorSink>,
        lost_slot: Arc<Mutex<Option<LostInfo>>>,
    ) {
        device.set_device_lost_callback(move |reason, message| {
            let info = if errors.forced_loss() {
                ("unknown".to_owned(), FORCED_LOSS.to_owned())
            } else {
                let reason = match reason {
                    wgpu::DeviceLostReason::Destroyed => "destroyed",
                    _ => "unknown",
                };
                (reason.to_owned(), message)
            };
            let info = lost_slot.lock().get_or_insert(info).clone();
            if !post_lost(errors.device(), info) {
                errors.wake();
            }
        });
    }

    pub fn get(id: Id) -> Result<DeviceEntry, crate::error::NativeError> {
        registry::get::<DeviceEntry>(id).or_else(|e| retired().get(&id).cloned().ok_or(e))
    }

    pub(crate) fn every_device() -> Vec<wgpu::Device> {
        let mut devices: Vec<wgpu::Device> = retired().values().map(|d| d.device.clone()).collect();
        let live = registry::find::<DeviceEntry, _>(|d| Some(d.device.clone()));
        devices.extend(live.into_iter().map(|(_, device)| device));
        devices
    }

    pub(crate) fn empty_vertex_buffer(&self) -> wgpu::Buffer {
        self.empty_vertex
            .get_or_init(|| {
                self.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("nsh-webgpu: empty vertex buffer range"),
                    size: 4,
                    usage: wgpu::BufferUsages::VERTEX,
                    mapped_at_creation: false,
                })
            })
            .clone()
    }

    pub(crate) fn report(&self, kind: GpuErrorKind, message: impl Into<String>) {
        self.errors.report(GpuError {
            kind,
            message: message.into(),
        });
    }
}

#[module]
pub struct WgpuDevice;

#[module]
impl WgpuDevice {
    pub fn features(device: u32) -> Result<Vec<String>, String> {
        guard(|| Ok(features::names(DeviceEntry::get(device)?.device.features())))
    }

    pub fn adapter_info(device: u32) -> Result<JsonValue, String> {
        guard(|| {
            let entry = DeviceEntry::get(device)?;
            let info = match &entry.adapter {
                Some(adapter) => adapter.get_info(),
                None => entry.device.adapter_info(),
            };
            Ok(crate::api::adapter::describe(
                &info,
                entry.adapter.as_ref(),
                false,
            ))
        })
    }

    pub fn limits(device: u32) -> Result<JsonValue, String> {
        guard(|| {
            Ok(json!(limits::to_map(
                &DeviceEntry::get(device)?.device.limits()
            )))
        })
    }

    pub fn push_error_scope(device: u32, filter: String) -> Result<(), String> {
        guard(|| {
            let kind = GpuErrorKind::parse(&filter)?;
            DeviceEntry::get(device)?.errors.push(kind);
            Ok(())
        })
    }

    pub fn pop_error_scope(device: u32) -> Result<JsonValue, String> {
        guard(|| {
            Ok(match DeviceEntry::get(device)?.errors.pop()? {
                Some(e) => json!({ "kind": e.kind.as_str(), "message": e.message }),
                None => JsonValue::Null,
            })
        })
    }

    pub fn on_uncaptured_error(
        device: u32,
        #[args(kind, message)] listener: Callback<(String, String)>,
    ) {
        ErrorSink::listen(device, listener);
    }

    pub fn take_uncaptured_errors(device: u32) -> Result<Vec<JsonValue>, String> {
        guard(|| {
            Ok(DeviceEntry::get(device)?
                .errors
                .take_pending()
                .into_iter()
                .map(|e| json!({ "kind": e.kind.as_str(), "message": e.message }))
                .collect())
        })
    }

    pub fn on_lost(device: u32, #[args(reason, message)] listener: Callback<(String, String)>) {
        ErrorSink::listen_lost(device, listener);
    }

    // why: ModuleCx enters nsh's reactive runtime for spawn without marking async_calls_pending, unlike an async fn.
    pub fn watch(device: u32, _cx: &mut ModuleCx) {
        let Ok((errors, lost)) = DeviceEntry::get(device)
            .map(|entry| (Arc::clone(&entry.errors), Arc::clone(&entry.lost)))
        else {
            return;
        };
        Owner::detached().run(|| {
            spawn(async move {
                errors.watch(lost).await;
            });
        });
    }

    pub fn force_loss(device: u32) -> Result<(), String> {
        guard(|| {
            let entry = DeviceEntry::get(device)?;
            if entry.lost.lock().is_some() {
                return Ok(());
            }
            entry.errors.force_loss();
            entry.memory.lock().clear();
            let lost = Arc::clone(&entry.lost);
            let errors = Arc::clone(&entry.errors);
            let device = entry.device.clone();
            std::thread::Builder::new()
                .name("nsh-webgpu loss".into())
                .spawn(move || {
                    device.destroy();
                    let _ = device.poll(wgpu::PollType::Wait {
                        submission_index: None,
                        timeout: Some(Duration::from_secs(5)),
                    });
                    lost.lock()
                        .get_or_insert_with(|| ("unknown".into(), FORCED_LOSS.into()));
                    errors.wake();
                })
                .map_err(|e| NativeError::operation(format!("forceLossForTesting: {e}")))?;
            Ok(())
        })
    }

    pub fn lost_info(device: u32) -> Result<JsonValue, String> {
        guard(|| {
            let entry = DeviceEntry::get(device)?;
            let lost = entry.lost.lock().clone();
            Ok(match lost {
                Some((reason, message)) => json!({ "reason": reason, "message": message }),
                None => JsonValue::Null,
            })
        })
    }

    pub fn drain(device: u32) -> Result<Option<JsonValue>, String> {
        guard(|| {
            let entry = DeviceEntry::get(device)?;
            let errors = entry.errors.take_pending();
            let lost = entry.lost.lock().clone();
            if errors.is_empty() && lost.is_none() {
                return Ok(None);
            }
            let errors: Vec<JsonValue> = errors
                .into_iter()
                .map(|e| json!({ "kind": e.kind.as_str(), "message": e.message }))
                .collect();
            let lost = match lost {
                Some((reason, message)) => json!({ "reason": reason, "message": message }),
                None => JsonValue::Null,
            };
            Ok(Some(json!({ "errors": errors, "lost": lost })))
        })
    }

    pub fn get_gpu_memory(device: u32) -> Result<JsonValue, String> {
        guard(|| {
            let entry = DeviceEntry::get(device)?;
            let memory = entry.memory.lock();
            let (textures, buffers, msaa_textures, depth_stencil_textures) = (
                memory.textures,
                memory.buffers,
                memory.msaa_textures,
                memory.depth_stencil_textures,
            );
            drop(memory);
            let (allocated, used) = allocator_bytes(&entry.device);
            Ok(json!({
                "textures": textures,
                "buffers": buffers,
                "msaaTextures": msaa_textures,
                "depthStencilTextures": depth_stencil_textures,
                "allocated": allocated,
                "used": used,
            }))
        })
    }

    pub fn destroy(device: u32) -> Result<(), String> {
        guard(|| {
            let entry = DeviceEntry::get(device)?;
            if let Some(cache) = &entry.pipeline_cache {
                // why: wgpu-core returns None from PipelineCache::get_data() once the device is invalid.
                cache.save();
            }
            entry.device.destroy();
            entry.memory.lock().clear();
            entry
                .lost
                .lock()
                .get_or_insert_with(|| ("destroyed".into(), String::new()));
            entry.errors.silence();
            entry.errors.close();
            ErrorSink::forget(device);
            crate::api::canvas_context::forget_shown(device);
            if let Some(entry) = registry::take::<DeviceEntry>(device) {
                retired().insert(device, entry);
            }
            Ok(())
        })
    }

    pub fn release(device: u32) -> Result<(), String> {
        ErrorSink::forget(device);
        crate::api::canvas_context::forget_shown(device);
        guard(|| {
            if let Ok(entry) = DeviceEntry::get(device) {
                entry.errors.close();
            }
            let entry = retired().remove(&device);
            drop(entry);
            registry::release(device);
            Ok(())
        })
    }

    pub fn live_count() -> u32 {
        let destroyed = retired().len();
        (registry::count::<DeviceEntry>() + destroyed) as u32
    }
}

fn allocator_bytes(device: &wgpu::Device) -> (u64, u64) {
    // why: wgpu 30's generate_allocator_report returns None on Metal and GL, and GL has no memory query.
    if let Some(report) = device.generate_allocator_report() {
        return (report.total_reserved_bytes, report.total_allocated_bytes);
    }
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    if let Some(bytes) = crate::interop::apple::allocated_bytes(device) {
        return (bytes, bytes);
    }
    (0, 0)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use parking_lot::Mutex;

    use super::{DeviceEntry, DeviceMemory, TrackedBytes, TrackedKind, estimate_texture_bytes};

    fn desc(
        width: u32,
        height: u32,
        depth_or_array_layers: u32,
        mip_level_count: u32,
        sample_count: u32,
        dimension: wgpu::TextureDimension,
        format: wgpu::TextureFormat,
    ) -> wgpu::TextureDescriptor<'static> {
        wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers,
            },
            mip_level_count,
            sample_count,
            dimension,
            format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        }
    }

    #[test]
    fn a_device_entry_clones_one_reference() {
        assert_eq!(size_of::<DeviceEntry>(), size_of::<usize>());
    }

    #[test]
    fn estimate_texture_bytes_covers_mips_3d_arrays_msaa_depth_and_compressed() {
        use wgpu::{TextureDimension as D, TextureFormat as F};

        assert_eq!(
            estimate_texture_bytes(&desc(256, 256, 1, 1, 1, D::D2, F::Rgba8Unorm)),
            256 * 256 * 4
        );
        assert_eq!(
            estimate_texture_bytes(&desc(4, 4, 1, 3, 1, D::D2, F::Rgba8Unorm)),
            (16 + 4 + 1) * 4
        );
        assert_eq!(
            estimate_texture_bytes(&desc(4, 4, 4, 3, 1, D::D3, F::Rgba8Unorm)),
            (64 + 8 + 1) * 4
        );
        assert_eq!(
            estimate_texture_bytes(&desc(4, 4, 6, 3, 1, D::D2, F::Rgba8Unorm)),
            (96 + 24 + 6) * 4
        );
        assert_eq!(
            estimate_texture_bytes(&desc(64, 64, 1, 1, 4, D::D2, F::Rgba8Unorm)),
            64 * 64 * 4 * 4
        );
        assert_eq!(
            estimate_texture_bytes(&desc(64, 64, 1, 1, 1, D::D2, F::Stencil8)),
            64 * 64
        );
        assert_eq!(
            estimate_texture_bytes(&desc(64, 64, 1, 1, 1, D::D2, F::Depth16Unorm)),
            64 * 64 * 2
        );
        assert_eq!(
            estimate_texture_bytes(&desc(64, 64, 1, 1, 1, D::D2, F::Depth24Plus)),
            64 * 64 * 4
        );
        assert_eq!(
            estimate_texture_bytes(&desc(64, 64, 1, 1, 1, D::D2, F::Depth24PlusStencil8)),
            64 * 64 * 4
        );
        assert_eq!(
            estimate_texture_bytes(&desc(64, 64, 1, 1, 1, D::D2, F::Depth32Float)),
            64 * 64 * 4
        );
        assert_eq!(
            estimate_texture_bytes(&desc(64, 64, 1, 1, 1, D::D2, F::Depth32FloatStencil8)),
            64 * 64 * 8
        );
        assert_eq!(
            estimate_texture_bytes(&desc(10, 10, 1, 1, 1, D::D2, F::Bc1RgbaUnorm)),
            3 * 3 * 8
        );
        assert_eq!(
            estimate_texture_bytes(&desc(8, 8, 1, 2, 1, D::D2, F::Bc3RgbaUnorm)),
            4 * 16 + 16
        );
        assert_eq!(
            estimate_texture_bytes(&desc(8, 8, 1, 1, 1, D::D2, F::Etc2Rgb8Unorm)),
            4 * 8
        );
        assert_eq!(
            estimate_texture_bytes(&desc(0, 64, 1, 1, 1, D::D2, F::Rgba8Unorm)),
            0
        );
        assert_eq!(
            estimate_texture_bytes(&desc(1, 1, 1, u32::MAX, 1, D::D2, F::Rgba8Unorm)),
            32 * 4
        );
        let max = u32::MAX;
        assert_eq!(
            estimate_texture_bytes(&desc(max, max, max, 1, 4, D::D3, F::Rgba32Float)),
            u64::MAX
        );
    }

    #[test]
    fn tracked_bytes_handles_release_double_release_and_drop_after_destroy() {
        let memory = Arc::new(Mutex::new(DeviceMemory::new()));
        let buffer = TrackedBytes::new(Arc::clone(&memory), TrackedKind::Buffer, 1024).unwrap();
        let msaa_depth = TrackedBytes::new(
            Arc::clone(&memory),
            TrackedKind::Texture {
                msaa: true,
                depth_stencil: true,
            },
            2048,
        )
        .unwrap();
        let state = memory.lock();
        assert_eq!(state.buffers, 1024);
        assert_eq!(state.textures, 2048);
        assert_eq!(state.msaa_textures, 2048);
        assert_eq!(state.depth_stencil_textures, 2048);
        drop(state);

        buffer.release();
        buffer.release();
        assert_eq!(memory.lock().buffers, 0);
        drop(buffer);
        assert_eq!(memory.lock().buffers, 0);

        memory.lock().clear();
        assert!(TrackedBytes::new(Arc::clone(&memory), TrackedKind::Buffer, 64).is_none());
        msaa_depth.release();
        drop(msaa_depth);
        let state = memory.lock();
        assert!(!state.alive);
        assert_eq!(state.textures, 0);
        assert_eq!(state.buffers, 0);
        assert_eq!(state.msaa_textures, 0);
        assert_eq!(state.depth_stencil_textures, 0);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn get_gpu_memory_tracks_live_resources_and_resets_on_destroy() {
        use serde_json::json;

        use super::WgpuDevice;
        use crate::api::{buffer::WgpuBuffer, texture::WgpuTexture};

        let adapter = crate::instance::request_adapter(&Default::default()).expect("an adapter");
        let backend = adapter.get_info().backend;
        let (device, queue) = crate::instance::test_device(&adapter);
        let device = DeviceEntry::register(device, queue, Some(adapter));

        let read = |id| WgpuDevice::get_gpu_memory(id).unwrap();
        let before = read(device);

        let tex = WgpuTexture::create(
            device,
            json!({ "size": [256, 256], "format": "rgba8unorm", "usage": 0x10 }),
        )
        .unwrap();
        let msaa = WgpuTexture::create(
            device,
            json!({ "size": [64, 64], "format": "rgba8unorm", "sampleCount": 4, "usage": 0x10 }),
        )
        .unwrap();
        let depth = WgpuTexture::create(
            device,
            json!({ "size": [64, 64], "format": "depth32float", "usage": 0x10 }),
        )
        .unwrap();
        let buffer = WgpuBuffer::create(device, json!({ "size": 4096, "usage": 0x08 })).unwrap();

        let during = read(device);
        let plain_bytes = 256u64 * 256 * 4;
        let msaa_bytes = 64u64 * 64 * 4 * 4;
        let depth_bytes = 64u64 * 64 * 4;
        assert_eq!(
            during["textures"].as_u64().unwrap() - before["textures"].as_u64().unwrap(),
            plain_bytes + msaa_bytes + depth_bytes
        );
        assert_eq!(
            during["msaaTextures"].as_u64().unwrap() - before["msaaTextures"].as_u64().unwrap(),
            msaa_bytes
        );
        assert_eq!(
            during["depthStencilTextures"].as_u64().unwrap()
                - before["depthStencilTextures"].as_u64().unwrap(),
            depth_bytes
        );
        assert!(during["buffers"].as_u64().unwrap() - before["buffers"].as_u64().unwrap() >= 4096);
        assert!(during["allocated"].as_u64().unwrap() >= during["used"].as_u64().unwrap());
        if backend == wgpu::Backend::Metal {
            // why: the iOS simulator's Metal device reports a currentAllocatedSize of 0.
            assert!(cfg!(target_abi = "sim") || during["allocated"].as_u64().unwrap() > 0);
        } else if !matches!(backend, wgpu::Backend::Vulkan | wgpu::Backend::Dx12) {
            assert_eq!(during["allocated"], 0);
            assert_eq!(during["used"], 0);
        }

        WgpuTexture::destroy(tex).unwrap();
        WgpuTexture::destroy(msaa).unwrap();
        WgpuTexture::destroy(depth).unwrap();
        WgpuBuffer::destroy(buffer).unwrap();

        let after = read(device);
        assert_eq!(after["textures"], before["textures"]);
        assert_eq!(after["msaaTextures"], before["msaaTextures"]);
        assert_eq!(
            after["depthStencilTextures"],
            before["depthStencilTextures"]
        );
        assert_eq!(after["buffers"], before["buffers"]);

        WgpuDevice::destroy(device).unwrap();
        let destroyed = read(device);
        assert_eq!(destroyed["textures"], 0);
        assert_eq!(destroyed["msaaTextures"], 0);
        assert_eq!(destroyed["depthStencilTextures"], 0);
        assert_eq!(destroyed["buffers"], 0);

        WgpuDevice::release(device).unwrap();
    }

    #[test]
    fn a_registered_device_without_an_adapter_still_describes_it() {
        let adapter = crate::instance::request_adapter(&Default::default()).expect("an adapter");
        let (device, queue) = crate::instance::test_device(&adapter);
        let with = crate::interop::register_external_device(
            device.clone(),
            queue.clone(),
            Some(adapter.clone()),
        );
        let without = crate::interop::register_external_device(device, queue, None);
        let described = super::WgpuDevice::adapter_info(without).unwrap();
        assert_eq!(
            described["backend"],
            super::WgpuDevice::adapter_info(with).unwrap()["backend"]
        );
        assert!(!described["backend"].as_str().unwrap().is_empty());
        super::WgpuDevice::release(with).unwrap();
        super::WgpuDevice::release(without).unwrap();
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn an_error_or_loss_on_another_thread_wakes_the_listener() {
        let adapter = crate::instance::request_adapter(&Default::default()).expect("an adapter");
        let (device, queue) = crate::instance::test_device(&adapter);
        let id = DeviceEntry::register(device.clone(), queue, None);
        let entry = DeviceEntry::get(id).unwrap();
        let (errors, lost) = (Arc::clone(&entry.errors), Arc::clone(&entry.lost));
        drop(entry);
        let wait = || pollster::block_on(std::future::poll_fn(|cx| errors.poll_events(&lost, cx)));
        let failing = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(50));
            let _ = device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: 4,
                usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::MAP_WRITE,
                mapped_at_creation: false,
            });
        });
        let (got, lost_now) = wait().expect("the device is open");
        failing.join().unwrap();
        assert_eq!(got[0].kind, crate::error::GpuErrorKind::Validation);
        assert_eq!(lost_now, None);
        super::WgpuDevice::force_loss(id).unwrap();
        let (got, lost_now) = wait().expect("the device is open");
        assert!(got.is_empty());
        assert_eq!(
            lost_now,
            Some(("unknown".into(), "forceLossForTesting".into()))
        );
        super::WgpuDevice::release(id).unwrap();
        assert_eq!(wait(), None);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn drain_returns_none_when_clean_then_reports_errors_and_lost() {
        use serde_json::json;

        use super::WgpuDevice;
        use crate::error::GpuErrorKind;

        let adapter = crate::instance::request_adapter(&Default::default()).expect("an adapter");
        let (device, queue) = crate::instance::test_device(&adapter);
        let id = DeviceEntry::register(device, queue, Some(adapter));

        assert_eq!(WgpuDevice::drain(id).unwrap(), None);

        DeviceEntry::get(id)
            .unwrap()
            .report(GpuErrorKind::Validation, "bad draw");
        assert_eq!(
            WgpuDevice::drain(id).unwrap(),
            Some(json!({
                "errors": [{ "kind": "validation", "message": "bad draw" }],
                "lost": null,
            }))
        );
        assert_eq!(WgpuDevice::drain(id).unwrap(), None);

        WgpuDevice::destroy(id).unwrap();
        let drained = WgpuDevice::drain(id).unwrap().expect("lost report");
        assert_eq!(drained["errors"], json!([]));
        assert_eq!(drained["lost"]["reason"], "destroyed");
        assert!(drained["lost"]["message"].is_string());

        WgpuDevice::release(id).unwrap();
        assert!(WgpuDevice::drain(id).is_err());
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn watch_leaves_core_idle_and_delivers_off_thread_error_and_loss() {
        use std::{
            cell::RefCell,
            rc::Rc,
            sync::{Arc, Condvar, Mutex as StdMutex},
            time::{Duration, Instant},
        };

        use nsh_core::{
            ApproxTextEngine, Core, JsonValue, NodeId, Op, Points, Size, StylePatch,
            element::{
                CallbackHandle, ClassInstance, FunctionCall, JsCall, JsHost, JsKind, JsRaw, Module,
                PropError, RustCall, RustOp,
            },
        };

        use super::WgpuDevice;

        struct RecordingCallback {
            calls: Rc<RefCell<Vec<(String, String)>>>,
        }

        impl CallbackHandle for RecordingCallback {
            fn call_now(&self, _call: JsCall) {
                unimplemented!()
            }

            fn post(&self, mut call: JsCall) {
                let host = TestHost::empty();
                let args = call.args(&host).expect("decode callback args");
                assert_eq!(args.len(), 2);
                let first = args[0].get().as_string().expect("first arg string");
                let second = args[1].get().as_string().expect("second arg string");
                self.calls.borrow_mut().push((first, second));
            }
        }

        struct TestHost {
            args: Vec<JsRaw>,
            callbacks: Vec<Rc<dyn CallbackHandle>>,
            strings: RefCell<Vec<String>>,
        }

        impl TestHost {
            fn empty() -> Self {
                Self {
                    args: Vec::new(),
                    callbacks: Vec::new(),
                    strings: RefCell::new(Vec::new()),
                }
            }

            fn with_id(id: u32) -> Self {
                Self {
                    args: vec![JsRaw([1, f64::from(id).to_bits()])],
                    callbacks: Vec::new(),
                    strings: RefCell::new(Vec::new()),
                }
            }

            fn with_id_and_callback(id: u32, cb: Rc<dyn CallbackHandle>) -> Self {
                Self {
                    args: vec![JsRaw([1, f64::from(id).to_bits()]), JsRaw([2, 0])],
                    callbacks: vec![cb],
                    strings: RefCell::new(Vec::new()),
                }
            }
        }

        impl JsHost for TestHost {
            fn kind(&self, v: JsRaw) -> JsKind {
                match v.0[0] {
                    1 => JsKind::Number,
                    2 => JsKind::Function,
                    3 => JsKind::String,
                    _ => JsKind::Undefined,
                }
            }
            fn bool(&self, _: JsRaw) -> Option<bool> {
                None
            }
            fn number(&self, v: JsRaw) -> Option<f64> {
                (v.0[0] == 1).then(|| f64::from_bits(v.0[1]))
            }
            fn string(&self, v: JsRaw) -> Option<String> {
                (v.0[0] == 3).then(|| self.strings.borrow()[v.0[1] as usize].clone())
            }
            fn bytes(&self, _: JsRaw) -> Option<Vec<u8>> {
                None
            }
            fn len(&self, _: JsRaw) -> Result<Option<usize>, PropError> {
                Ok(None)
            }
            fn index(&self, _: JsRaw, _: usize) -> Result<JsRaw, PropError> {
                unimplemented!()
            }
            fn field(&self, _: JsRaw, _: &str) -> Result<JsRaw, PropError> {
                unimplemented!()
            }
            fn keys(&self, _: JsRaw) -> Result<Vec<String>, PropError> {
                Ok(Vec::new())
            }
            fn date(&self, _: JsRaw) -> Option<f64> {
                None
            }
            fn to_json(&self, _: JsRaw) -> Result<JsonValue, PropError> {
                unimplemented!()
            }
            fn describe(&self, v: JsRaw) -> String {
                format!("{:?}", self.kind(v))
            }
            fn style(&self, _: JsRaw) -> Result<StylePatch, PropError> {
                unimplemented!()
            }
            fn node(&self, _: JsRaw) -> Option<NodeId> {
                None
            }
            fn node_value(&self, _: NodeId) -> JsRaw {
                JsRaw([0, 0])
            }
            fn instance(&self, _: JsRaw) -> Option<Rc<dyn ClassInstance>> {
                None
            }
            fn callback(&self, v: JsRaw) -> Option<Rc<dyn CallbackHandle>> {
                (v.0[0] == 2).then(|| self.callbacks[v.0[1] as usize].clone())
            }
            fn free(&self, _: JsRaw) {}
            fn undefined(&self) -> JsRaw {
                JsRaw([0, 0])
            }
            fn null(&self) -> JsRaw {
                JsRaw([0, 0])
            }
            fn new_bool(&self, _: bool) -> JsRaw {
                unimplemented!()
            }
            fn new_number(&self, n: f64) -> JsRaw {
                JsRaw([1, n.to_bits()])
            }
            fn new_string(&self, s: &str) -> Result<JsRaw, PropError> {
                let mut strings = self.strings.borrow_mut();
                let index = strings.len() as u64;
                strings.push(s.to_owned());
                Ok(JsRaw([3, index]))
            }
            fn new_bytes(&self, _: &[u8]) -> Result<JsRaw, PropError> {
                unimplemented!()
            }
            fn new_date(&self, _: f64) -> Result<JsRaw, PropError> {
                unimplemented!()
            }
            fn new_array(&self, _: Vec<JsRaw>) -> Result<JsRaw, PropError> {
                unimplemented!()
            }
            fn new_object(&self) -> Result<JsRaw, PropError> {
                unimplemented!()
            }
            fn set_field(&self, _: JsRaw, _: &str, _: JsRaw) -> Result<(), PropError> {
                unimplemented!()
            }
            fn json(&self, _: &JsonValue) -> Result<JsRaw, PropError> {
                unimplemented!()
            }
            fn wrap(&self, _: Rc<dyn ClassInstance>) -> Result<JsRaw, PropError> {
                unimplemented!()
            }
            fn arg(&self, i: usize) -> JsRaw {
                self.args.get(i).copied().unwrap_or(JsRaw([0, 0]))
            }
            fn this(&self) -> JsRaw {
                JsRaw([0, 0])
            }
            fn construct(&self, _: Rc<dyn ClassInstance>) -> Result<JsRaw, PropError> {
                unimplemented!()
            }
        }

        let adapter = crate::instance::request_adapter(&Default::default()).expect("an adapter");
        let (device, queue) = crate::instance::test_device(&adapter);
        let id = DeviceEntry::register(device.clone(), queue, None);

        let uncaptured = Rc::new(RefCell::new(Vec::new()));
        let lost = Rc::new(RefCell::new(Vec::new()));

        let register_listener = |name: &str, calls: &Rc<RefCell<Vec<(String, String)>>>| {
            let func = <WgpuDevice as Module>::FUNCTIONS
                .iter()
                .find(|f| f.name == name)
                .expect(name);
            let FunctionCall::Sync(call) = func.call else {
                panic!("expected sync listener registration for {name}");
            };
            let host = TestHost::with_id_and_callback(
                id,
                Rc::new(RecordingCallback {
                    calls: Rc::clone(calls),
                }),
            );
            call(&host).expect("register listener");
        };
        register_listener("onUncapturedError", &uncaptured);
        register_listener("onLost", &lost);

        let mut core = Core::new(ApproxTextEngine, Size::new(Points(100.0), Points(100.0)));
        let wake = Arc::new((StdMutex::new(false), Condvar::new()));
        let wake_notify = Arc::clone(&wake);
        core.set_task_notify(Arc::new(move || {
            let (lock, cvar) = &*wake_notify;
            *lock.lock().unwrap() = true;
            cvar.notify_all();
        }));

        let watch = <WgpuDevice as Module>::FUNCTIONS
            .iter()
            .find(|f| f.name == "watch")
            .expect("WgpuDevice::watch");
        let watch_host = TestHost::with_id(id);
        let op = match watch.call {
            FunctionCall::Op(make) => Op::Rust(RustOp {
                call: 0,
                run: RustCall::Op(make(&watch_host).expect("watch op")),
            }),
            FunctionCall::Async(start) => Op::Rust(RustOp {
                call: 1,
                run: RustCall::Task(start(&watch_host).expect("watch task")),
            }),
            other => panic!("unexpected watch call kind: {other:?}"),
        };
        core.apply(op).unwrap();
        core.run_component_tasks();
        assert!(
            !core.async_calls_pending(),
            "watch must not keep async_calls_pending true while the device is alive"
        );

        let wait_until = |core: &mut Core<ApproxTextEngine>, check: &dyn Fn() -> bool| {
            let deadline = Instant::now() + Duration::from_secs(5);
            while !check() {
                let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                    break;
                };
                let (lock, cvar) = &*wake;
                let mut woken = lock.lock().unwrap();
                if !*woken {
                    let (guard, _) = cvar.wait_timeout(woken, remaining).unwrap();
                    woken = guard;
                }
                *woken = false;
                drop(woken);
                core.run_component_tasks();
            }
        };

        let failing = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            let _ = device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: 4,
                usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::MAP_WRITE,
                mapped_at_creation: false,
            });
        });
        wait_until(&mut core, &|| !uncaptured.borrow().is_empty());
        failing.join().unwrap();
        assert_eq!(uncaptured.borrow().len(), 1);
        assert_eq!(uncaptured.borrow()[0].0, "validation");
        assert!(!uncaptured.borrow()[0].1.is_empty());
        assert!(!core.async_calls_pending());

        WgpuDevice::force_loss(id).unwrap();
        wait_until(&mut core, &|| !lost.borrow().is_empty());
        assert_eq!(
            *lost.borrow(),
            vec![("unknown".to_owned(), "forceLossForTesting".to_owned())]
        );
        assert!(!core.async_calls_pending());

        WgpuDevice::release(id).unwrap();
        core.run_component_tasks();
        assert!(!core.async_calls_pending());
    }
}

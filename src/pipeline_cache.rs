use std::path::{Path, PathBuf};
#[cfg(not(target_arch = "wasm32"))]
use std::{
    ffi::OsString,
    fs,
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
};

#[cfg(not(target_arch = "wasm32"))]
static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

pub(crate) fn cache_dir() -> Option<PathBuf> {
    #[cfg(target_arch = "wasm32")]
    {
        None
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        cache_dir_from(
            nsh_core::cache_dir(),
            std::env::var_os("XDG_CACHE_HOME"),
            std::env::var_os("HOME"),
            std::env::var_os("LOCALAPPDATA"),
        )
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn cache_dir_from(
    override_dir: Option<PathBuf>,
    xdg: Option<OsString>,
    home: Option<OsString>,
    local_app_data: Option<OsString>,
) -> Option<PathBuf> {
    if let Some(dir) = override_dir {
        return Some(dir.join("webgpu"));
    }
    if cfg!(windows) {
        return local_app_data
            .filter(|v| !v.is_empty())
            .map(|v| PathBuf::from(v).join("nsh-webgpu"));
    }
    if cfg!(unix) {
        if let Some(dir) = xdg
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
        {
            return Some(dir.join("nsh-webgpu"));
        }
        return home
            .filter(|v| !v.is_empty())
            .map(|v| PathBuf::from(v).join(".cache").join("nsh-webgpu"));
    }
    None
}

pub(crate) struct DevicePipelineCache {
    cache: wgpu::PipelineCache,
    #[cfg(not(target_arch = "wasm32"))]
    path: PathBuf,
    #[cfg(not(target_arch = "wasm32"))]
    dirty: AtomicBool,
}

impl DevicePipelineCache {
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn open(
        device: &wgpu::Device,
        adapter_info: &wgpu::AdapterInfo,
        dir: Option<&Path>,
    ) -> Option<Self> {
        if !device.features().contains(wgpu::Features::PIPELINE_CACHE) {
            return None;
        }
        let key = wgpu::util::pipeline_cache_key(adapter_info)?;
        let path = dir?.join(key);
        let bytes = fs::read(&path).ok();
        // why: wgpu validates the WGPUPLCH header and falls back to an empty cache on corrupt or stale data.
        // SAFETY: bytes come only from our atomically written per-adapter key file with fallback enabled.
        let cache = unsafe {
            device.create_pipeline_cache(&wgpu::PipelineCacheDescriptor {
                label: Some("nsh-webgpu pipeline cache"),
                data: bytes.as_deref(),
                fallback: true,
            })
        };
        Some(Self {
            cache,
            path,
            dirty: AtomicBool::new(false),
        })
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn open(
        _device: &wgpu::Device,
        _adapter_info: &wgpu::AdapterInfo,
        _dir: Option<&Path>,
    ) -> Option<Self> {
        None
    }

    pub(crate) fn cache(&self) -> &wgpu::PipelineCache {
        &self.cache
    }

    pub(crate) fn mark_dirty(&self) {
        #[cfg(not(target_arch = "wasm32"))]
        self.dirty.store(true, Ordering::Release);
    }

    pub(crate) fn save(&self) {
        #[cfg(not(target_arch = "wasm32"))]
        {
            if !self.dirty.swap(false, Ordering::AcqRel) {
                return;
            }
            let Some(data) = self.cache.get_data().filter(|d| !d.is_empty()) else {
                return;
            };
            let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
            let _ = write_atomic_with_seq(&self.path, &data, seq);
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn temp_path(path: &Path, seq: u64) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".{}.{seq}.tmp", std::process::id()));
    match path.parent() {
        Some(parent) => parent.join(name),
        None => PathBuf::from(name),
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn write_atomic_with_seq(path: &Path, data: &[u8], seq: u64) -> std::io::Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    let tmp = temp_path(path, seq);
    if let Err(err) = fs::write(&tmp, data).and_then(|()| fs::rename(&tmp, path)) {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    Ok(())
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use std::sync::Arc;

    use serde_json::json;

    use super::*;
    use crate::{
        api::{
            adapter::{AdapterEntry, WgpuAdapter},
            compute_pipeline::WgpuComputePipeline,
            device::{DeviceEntry, WgpuDevice},
            render_pipeline::WgpuRenderPipeline,
            shader_module::WgpuShaderModule,
        },
        registry,
    };

    static TEST_DIR_SEQ: AtomicU64 = AtomicU64::new(0);

    const COMPUTE_WGSL: &str = "@compute @workgroup_size(1) fn main() {}";
    const RENDER_WGSL: &str = r#"
@vertex fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
    return vec4f(0.0, 0.0, 0.0, 1.0);
}
@fragment fn fs() -> @location(0) vec4f {
    return vec4f(1.0, 0.0, 0.0, 1.0);
}
"#;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let seq = TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "nsh-webgpu-pipeline-cache-{}-{tag}-{seq}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).expect("create temp dir");
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn vulkan_adapter_with_pipeline_cache() -> Option<(wgpu::Adapter, wgpu::AdapterInfo, String)> {
        let adapter = crate::instance::request_adapter(&Default::default())?;
        let info = adapter.get_info();
        if !adapter.features().contains(wgpu::Features::PIPELINE_CACHE) {
            eprintln!("skipped: adapter does not support PIPELINE_CACHE");
            return None;
        }
        let key = wgpu::util::pipeline_cache_key(&info)?;
        Some((adapter, info, key))
    }

    fn request_device_with_cache(
        adapter: &wgpu::Adapter,
        info: &wgpu::AdapterInfo,
        dir: &Path,
    ) -> (wgpu::Device, wgpu::Queue, DevicePipelineCache) {
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            required_features: wgpu::Features::PIPELINE_CACHE,
            required_limits: crate::instance::default_limits(adapter),
            ..Default::default()
        }))
        .expect("device with pipeline cache");
        let cache =
            DevicePipelineCache::open(&device, info, Some(dir)).expect("pipeline cache opened");
        (device, queue, cache)
    }

    fn create_compute_pipeline_raw(device: &wgpu::Device, cache: &wgpu::PipelineCache) {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: None,
            source: wgpu::ShaderSource::Wgsl(COMPUTE_WGSL.into()),
        });
        let _pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: None,
            layout: None,
            module: &module,
            entry_point: Some("main"),
            compilation_options: wgpu::PipelineCompilationOptions {
                constants: &[],
                zero_initialize_workgroup_memory: true,
            },
            cache: Some(cache),
        });
    }

    #[test]
    fn cache_dir_resolution() {
        let override_dir = PathBuf::from("/app/cache");
        assert_eq!(
            cache_dir_from(
                Some(override_dir),
                Some(OsString::from("/xdg")),
                Some(OsString::from("/home/user")),
                Some(OsString::from("C:\\Local")),
            ),
            Some(PathBuf::from("/app/cache/webgpu"))
        );

        #[cfg(unix)]
        {
            assert_eq!(
                cache_dir_from(
                    None,
                    Some(OsString::from("/tmp/xdg-cache")),
                    Some(OsString::from("/home/user")),
                    None,
                ),
                Some(PathBuf::from("/tmp/xdg-cache/nsh-webgpu"))
            );
            assert_eq!(
                cache_dir_from(
                    None,
                    Some(OsString::from("relative/cache")),
                    Some(OsString::from("/home/user")),
                    None,
                ),
                Some(PathBuf::from("/home/user/.cache/nsh-webgpu"))
            );
            assert_eq!(
                cache_dir_from(
                    None,
                    Some(OsString::new()),
                    Some(OsString::from("/home/user")),
                    None,
                ),
                Some(PathBuf::from("/home/user/.cache/nsh-webgpu"))
            );
            assert_eq!(
                cache_dir_from(None, Some(OsString::from("relative/cache")), None, None),
                None
            );
            assert_eq!(
                cache_dir_from(None, None, Some(OsString::new()), None),
                None
            );
            assert_eq!(
                cache_dir_from(None, None, None, Some(OsString::from("C:\\Local"))),
                None
            );
            assert_eq!(cache_dir_from(None, None, None, None), None);
        }

        #[cfg(windows)]
        {
            assert_eq!(
                cache_dir_from(
                    None,
                    Some(OsString::from("/tmp/xdg-cache")),
                    Some(OsString::from("/home/user")),
                    Some(OsString::from("C:\\Users\\test\\AppData\\Local")),
                ),
                Some(PathBuf::from("C:\\Users\\test\\AppData\\Local\\nsh-webgpu"))
            );
            assert_eq!(
                cache_dir_from(None, None, None, Some(OsString::new())),
                None
            );
            assert_eq!(cache_dir_from(None, None, None, None), None);
        }
    }

    #[test]
    fn round_trip_persists_and_reloads_pipelines() {
        let Some((adapter, info, key)) = vulkan_adapter_with_pipeline_cache() else {
            return;
        };
        let dir = TempDir::new("round-trip");
        let cache_path = dir.0.join(&key);

        for _ in 0..2 {
            let (device, queue, cache) = request_device_with_cache(&adapter, &info, &dir.0);
            let device_id = DeviceEntry::register_with_cache(
                device.clone(),
                queue,
                Some(adapter.clone()),
                Some(cache),
            );
            let compute_shader =
                WgpuShaderModule::create(device_id, json!({ "code": COMPUTE_WGSL })).unwrap();
            let compute_pipeline = WgpuComputePipeline::create(
                device_id,
                json!({
                    "layout": "auto",
                    "compute": { "module": compute_shader, "entryPoint": "main" }
                }),
            )
            .unwrap();
            let render_shader =
                WgpuShaderModule::create(device_id, json!({ "code": RENDER_WGSL })).unwrap();
            let render_pipeline = WgpuRenderPipeline::create(
                device_id,
                json!({
                    "layout": "auto",
                    "vertex": { "module": render_shader, "entryPoint": "vs" },
                    "fragment": {
                        "module": render_shader,
                        "entryPoint": "fs",
                        "targets": [{ "format": "rgba8unorm" }]
                    }
                }),
            )
            .unwrap();
            device
                .poll(wgpu::PollType::wait_indefinitely())
                .expect("poll");
            assert!(
                WgpuDevice::take_uncaptured_errors(device_id)
                    .unwrap()
                    .is_empty()
            );
            WgpuDevice::destroy(device_id).unwrap();
            WgpuDevice::release(device_id).unwrap();
            registry::release(compute_pipeline);
            registry::release(compute_shader);
            registry::release(render_pipeline);
            registry::release(render_shader);

            let saved = fs::read(&cache_path).expect("saved pipeline cache file");
            assert!(saved.starts_with(b"WGPUPLCH"));
            for entry in fs::read_dir(&dir.0).expect("read cache dir") {
                let name = entry.expect("dir entry").file_name();
                assert!(
                    !name.to_string_lossy().ends_with(".tmp"),
                    "leftover temp file: {name:?}"
                );
            }
        }
    }

    #[test]
    fn corruption_falls_back_without_errors_and_overwrites() {
        let Some((adapter, info, key)) = vulkan_adapter_with_pipeline_cache() else {
            return;
        };
        let dir = TempDir::new("corrupt");
        let cache_path = dir.0.join(&key);

        let (seed_device, _seed_queue, seed_cache) =
            request_device_with_cache(&adapter, &info, &dir.0);
        create_compute_pipeline_raw(&seed_device, seed_cache.cache());
        seed_cache.mark_dirty();
        seed_cache.save();
        let valid = fs::read(&cache_path).expect("seed cache file");
        drop(seed_cache);
        drop(seed_device);

        let mut extended = valid;
        extended.push(0xAB);

        let cases = [
            b"not a valid pipeline cache".to_vec(),
            b"WGPUPLCH\x00\x00\x00\x01".to_vec(),
            extended,
        ];

        for corrupt in cases {
            fs::write(&cache_path, &corrupt).expect("write corrupt cache");
            let (device, _queue) =
                pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
                    required_features: wgpu::Features::PIPELINE_CACHE,
                    required_limits: crate::instance::default_limits(&adapter),
                    ..Default::default()
                }))
                .expect("device with pipeline cache");
            let errored = Arc::new(AtomicBool::new(false));
            let flag = Arc::clone(&errored);
            device.on_uncaptured_error(Arc::new(move |_| flag.store(true, Ordering::SeqCst)));
            let cache = DevicePipelineCache::open(&device, &info, Some(&dir.0))
                .expect("pipeline cache opened");
            create_compute_pipeline_raw(&device, cache.cache());
            cache.mark_dirty();
            cache.save();
            device
                .poll(wgpu::PollType::wait_indefinitely())
                .expect("poll");
            assert!(!errored.load(Ordering::SeqCst));
            let overwritten = fs::read(&cache_path).expect("overwritten cache file");
            assert!(overwritten.starts_with(b"WGPUPLCH"));
            assert_ne!(overwritten, corrupt);
        }
    }

    #[test]
    fn pipeline_cache_feature_stays_hidden() {
        let Some((adapter, _, _)) = vulkan_adapter_with_pipeline_cache() else {
            return;
        };
        let adapter_id = registry::insert(AdapterEntry {
            adapter,
            fallback: false,
        });
        assert!(
            !WgpuAdapter::features(adapter_id)
                .unwrap()
                .iter()
                .any(|f| f.contains("pipeline-cache"))
        );
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .build()
            .expect("a tokio runtime");
        let device_id = runtime
            .block_on(WgpuAdapter::request_device(adapter_id, json!({})))
            .unwrap();
        assert!(
            DeviceEntry::get(device_id)
                .unwrap()
                .device
                .features()
                .contains(wgpu::Features::PIPELINE_CACHE)
        );
        assert!(
            !WgpuDevice::features(device_id)
                .unwrap()
                .iter()
                .any(|f| f.contains("pipeline-cache"))
        );
        WgpuDevice::destroy(device_id).unwrap();
        WgpuDevice::release(device_id).unwrap();
        registry::release(adapter_id);
    }

    #[test]
    fn atomic_save_failure_preserves_existing_file() {
        let dir = TempDir::new("atomic-fail");
        let path = dir.0.join("cache_key");
        fs::write(&path, b"existing").expect("write existing cache");
        fs::create_dir(temp_path(&path, 42)).expect("block temp path with dir");
        assert!(write_atomic_with_seq(&path, b"replacement", 42).is_err());
        assert_eq!(fs::read(&path).expect("read existing cache"), b"existing");

        let blocked_dest = dir.0.join("dir_dest");
        fs::create_dir(&blocked_dest).expect("create destination dir");
        let tmp = temp_path(&blocked_dest, 43);
        assert!(write_atomic_with_seq(&blocked_dest, b"replacement", 43).is_err());
        assert!(!tmp.exists());
    }
}

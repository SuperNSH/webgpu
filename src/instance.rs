use std::sync::LazyLock;
#[cfg(windows)]
use std::sync::OnceLock;

#[cfg(not(target_arch = "wasm32"))]
use parking_lot::Mutex;

#[cfg(not(target_arch = "wasm32"))]
type CachedAdapters = (Vec<wgpu::Adapter>, Vec<wgpu::DeviceType>);

#[cfg(not(target_arch = "wasm32"))]
// why: wgpu-hal GL adapters share one EGL context with separate locks, so re-enumerating concurrently panics with EGL_BAD_ACCESS.
static ADAPTERS: Mutex<Option<CachedAdapters>> = Mutex::new(None);

#[cfg(windows)]
static DX12_ONLY: OnceLock<bool> = OnceLock::new();

static INSTANCE: LazyLock<wgpu::Instance> = LazyLock::new(|| {
    #[cfg(target_os = "android")]
    {
        let mut probed: Option<(wgpu::Instance, Vec<wgpu::Adapter>)> = None;
        // why: ANativeWindow allows one producer API, so mixing Vulkan and GL makes GL surface creation fail with EGL_BAD_ALLOC.
        let backends = android_backends(std::env::var_os("WGPU_BACKEND").is_some(), || {
            let (vulkan, adapters) = android_instance(Some(wgpu::Backends::VULKAN));
            if adapters.is_empty() {
                false
            } else {
                probed = Some((vulkan, adapters));
                true
            }
        });
        if backends == Some(wgpu::Backends::VULKAN)
            && let Some((vulkan, adapters)) = probed
        {
            seed_adapters(adapters);
            return vulkan;
        }
        android_instance(backends).0
    }
    #[cfg(windows)]
    {
        if std::env::var_os("WGPU_BACKEND").is_some() {
            let _ = DX12_ONLY.set(false);
            return wgpu::Instance::new(
                wgpu::InstanceDescriptor::new_without_display_handle_from_env(),
            );
        }
        let mut desc = wgpu::InstanceDescriptor::new_without_display_handle_from_env();
        desc.backends = wgpu::Backends::DX12;
        let dx12 = wgpu::Instance::new(desc);
        let adapters = pollster::block_on(dx12.enumerate_adapters(wgpu::Backends::DX12));
        if !adapters.is_empty() {
            let _ = DX12_ONLY.set(true);
            seed_adapters(adapters);
            return dx12;
        }
        let _ = DX12_ONLY.set(false);
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env())
    }
    #[cfg(not(any(target_os = "android", windows)))]
    {
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env())
    }
});

#[cfg(target_os = "android")]
fn android_instance(backends: Option<wgpu::Backends>) -> (wgpu::Instance, Vec<wgpu::Adapter>) {
    let make = |check_indirect_calls: bool| {
        let mut desc = wgpu::InstanceDescriptor::new_without_display_handle_from_env();
        if let Some(backends) = backends {
            desc.backends = backends;
        }
        if !check_indirect_calls {
            desc.flags = desc
                .flags
                .difference(wgpu::InstanceFlags::VALIDATION_INDIRECT_CALL)
                .with_env();
        }
        let vulkan = desc.backends & wgpu::Backends::VULKAN;
        let instance = wgpu::Instance::new(desc);
        let adapters = pollster::block_on(instance.enumerate_adapters(vulkan));
        (instance, adapters)
    };
    let (instance, adapters) = make(true);
    if adapters
        .iter()
        .any(|adapter| indirect_call_check_hangs(&adapter.get_info()))
    {
        drop((instance, adapters));
        return make(false);
    }
    (instance, adapters)
}

// why: Qualcomm's Vulkan driver for Adreno 5xx never returns from wgpu's indirect-call check pipelines (seen on an Adreno 540, Android 15), which hangs requestDevice.
pub fn indirect_call_check_hangs(info: &wgpu::AdapterInfo) -> bool {
    info.backend == wgpu::Backend::Vulkan && info.vendor == 0x5143 && info.device >> 24 == 5
}

#[cfg(windows)]
pub fn dx12_only() -> bool {
    let _ = LazyLock::force(&INSTANCE);
    *DX12_ONLY.get().unwrap_or(&false)
}

pub fn instance() -> &'static wgpu::Instance {
    &INSTANCE
}

#[doc(hidden)]
pub fn default_limits(adapter: &wgpu::Adapter) -> wgpu::Limits {
    wgpu::Limits::default().or_worse_values_from(&adapter.limits())
}

#[cfg(test)]
pub(crate) fn test_device(adapter: &wgpu::Adapter) -> (wgpu::Device, wgpu::Queue) {
    pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_limits: default_limits(adapter),
        ..Default::default()
    }))
    .expect("a device")
}

#[cfg(not(target_arch = "wasm32"))]
fn cache_entry(adapters: Vec<wgpu::Adapter>) -> CachedAdapters {
    let types = adapters
        .iter()
        .map(|adapter| adapter.get_info().device_type)
        .collect();
    (adapters, types)
}

#[cfg(any(windows, target_os = "android"))]
fn seed_adapters(adapters: Vec<wgpu::Adapter>) {
    *ADAPTERS.lock() = Some(cache_entry(adapters));
}

#[cfg(not(target_arch = "wasm32"))]
fn enumerate(instance: &wgpu::Instance) -> Vec<wgpu::Adapter> {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    if std::env::var_os("WGPU_BACKEND").is_none() {
        let vulkan = pollster::block_on(instance.enumerate_adapters(wgpu::Backends::VULKAN));
        if !vulkan.is_empty() {
            return vulkan;
        }
        return pollster::block_on(instance.enumerate_adapters(wgpu::Backends::GL));
    }
    pollster::block_on(instance.enumerate_adapters(wgpu::Backends::all()))
}

pub fn request_adapter(options: &RequestAdapter) -> Option<wgpu::Adapter> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let instance = instance();
        let mut cache = ADAPTERS.lock();
        let (adapters, types) = cache.get_or_insert_with(|| cache_entry(enumerate(instance)));
        choose(types, options).map(|index| adapters[index].clone())
    }
    #[cfg(target_arch = "wasm32")]
    {
        pollster::block_on(instance().request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: options.power_preference,
            force_fallback_adapter: options.force_fallback_adapter,
            compatible_surface: None,
            apply_limit_buckets: false,
        }))
        .ok()
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct RequestAdapter {
    pub power_preference: wgpu::PowerPreference,
    pub force_fallback_adapter: bool,
}

pub fn choose(types: &[wgpu::DeviceType], options: &RequestAdapter) -> Option<usize> {
    use wgpu::{DeviceType as T, PowerPreference as P};
    let order = |t: T| match (t, options.power_preference) {
        (T::IntegratedGpu | T::DiscreteGpu, P::None) => 0,
        (T::IntegratedGpu, P::LowPower) | (T::DiscreteGpu, P::HighPerformance) => 1,
        (T::DiscreteGpu, P::LowPower) | (T::IntegratedGpu, P::HighPerformance) => 2,
        (T::Other, _) => 3,
        (T::VirtualGpu, _) => 4,
        (T::Cpu, _) => 5,
    };
    types
        .iter()
        .enumerate()
        .filter(|(_, t)| !options.force_fallback_adapter || **t == T::Cpu)
        .min_by_key(|(_, t)| order(**t))
        .map(|(index, _)| index)
}

pub fn android_backends(
    env_backend_set: bool,
    vulkan_has_adapter: impl FnOnce() -> bool,
) -> Option<wgpu::Backends> {
    if env_backend_set {
        return None;
    }
    Some(if vulkan_has_adapter() {
        wgpu::Backends::VULKAN
    } else {
        wgpu::Backends::GL
    })
}

#[cfg(test)]
mod tests {
    use wgpu::{DeviceType as T, PowerPreference as P};

    use super::{RequestAdapter, android_backends, choose, indirect_call_check_hangs};

    fn options(power_preference: P, force_fallback_adapter: bool) -> RequestAdapter {
        RequestAdapter {
            power_preference,
            force_fallback_adapter,
        }
    }

    #[test]
    fn chooses_hardware_before_software() {
        let types = [T::Cpu, T::IntegratedGpu, T::DiscreteGpu, T::Other];
        let none = options(P::None, false);
        assert_eq!(choose(&types, &none), Some(1));
        assert_eq!(choose(&[T::VirtualGpu, T::DiscreteGpu], &none), Some(1));
        assert_eq!(choose(&[T::Cpu, T::VirtualGpu], &none), Some(1));
        assert_eq!(choose(&[T::Other, T::IntegratedGpu], &none), Some(1));
        assert_eq!(choose(&[T::Cpu], &none), Some(0));
        assert_eq!(choose(&types, &options(P::LowPower, false)), Some(1));
        assert_eq!(choose(&types, &options(P::HighPerformance, false)), Some(2));
        let twice = [T::Cpu, T::Cpu];
        assert_eq!(choose(&twice, &options(P::LowPower, false)), Some(0));
        assert_eq!(choose(&types, &options(P::None, true)), Some(0));
        assert_eq!(choose(&types[1..], &options(P::None, true)), None);
        assert_eq!(choose(&types, &options(P::HighPerformance, true)), Some(0));
        assert_eq!(choose(&[], &none), None);
    }

    #[test]
    fn many_threads_can_ask_at_once() {
        std::thread::scope(|scope| {
            for _ in 0..16 {
                scope.spawn(|| {
                    for _ in 0..8 {
                        drop(super::request_adapter(&RequestAdapter::default()));
                    }
                });
            }
        });
    }

    #[test]
    fn only_adreno_5xx_on_vulkan_goes_without_the_indirect_call_check() {
        use wgpu::Backend::{Gl, Vulkan};
        let hangs = |backend, vendor, device| {
            indirect_call_check_hangs(&wgpu::AdapterInfo {
                vendor,
                device,
                ..wgpu::AdapterInfo::new(T::IntegratedGpu, backend)
            })
        };
        assert!(hangs(Vulkan, 0x5143, 0x0504_0001));
        assert!(hangs(Vulkan, 0x5143, 0x0500_0000));
        assert!(hangs(Vulkan, 0x5143, 0x05ff_ffff));
        assert!(!hangs(Vulkan, 0x5143, 0x0403_0002));
        assert!(!hangs(Vulkan, 0x5143, 0x0601_0001));
        assert!(!hangs(Vulkan, 0x5143, 0x0704_0001));
        assert!(!hangs(Vulkan, 0x13b5, 0x0504_0001));
        assert!(!hangs(Gl, 0x5143, 0x0504_0001));
    }

    #[test]
    fn android_takes_one_backend() {
        assert_eq!(
            android_backends(false, || true),
            Some(wgpu::Backends::VULKAN)
        );
        assert_eq!(android_backends(false, || false), Some(wgpu::Backends::GL));
    }

    #[test]
    fn wgpu_backend_decides_when_set() {
        assert_eq!(
            android_backends(true, || panic!("probed though WGPU_BACKEND is set")),
            None
        );
    }
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
pub(crate) mod apple;
#[cfg(target_os = "linux")]
pub(crate) mod linux;
#[cfg(windows)]
mod windows;

use crate::{
    api::{device::DeviceEntry, texture::TextureEntry},
    error::{ErrorName, NativeError},
    registry::{self, Id},
    surface::offscreen,
};

#[derive(Debug, Clone)]
pub struct HalDeviceInfo {
    pub backend: wgpu::Backend,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub adapter: Option<wgpu::Adapter>,
}

pub fn register_external_device(
    device: wgpu::Device,
    queue: wgpu::Queue,
    adapter: Option<wgpu::Adapter>,
) -> Id {
    register_external_device_with(device, queue, adapter, ExternalCallbacks::Keep)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExternalCallbacks {
    Keep,
    Install,
}

pub fn register_external_device_with(
    device: wgpu::Device,
    queue: wgpu::Queue,
    adapter: Option<wgpu::Adapter>,
    callbacks: ExternalCallbacks,
) -> Id {
    DeviceEntry::register_with(
        device,
        queue,
        adapter,
        callbacks == ExternalCallbacks::Install,
    )
}

pub fn device_info(device_id: Id) -> Result<HalDeviceInfo, NativeError> {
    let entry = DeviceEntry::get(device_id)?;
    let backend = match &entry.adapter {
        Some(adapter) => adapter.get_info().backend,
        None => entry.device.adapter_info().backend,
    };
    Ok(HalDeviceInfo {
        backend,
        device: entry.device.clone(),
        queue: entry.queue.clone(),
        adapter: entry.adapter.clone(),
    })
}

pub fn texture_handle(texture_id: Id) -> Result<(Id, wgpu::Texture), NativeError> {
    let entry = registry::get::<TextureEntry>(texture_id)?;
    Ok((entry.device, entry.texture))
}

pub fn presented_texture(context_id: u32) -> Option<(Id, wgpu::Texture)> {
    offscreen::presented_texture(context_id)
}

pub fn texture_metal_ptr(texture: &wgpu::Texture) -> Option<*mut core::ffi::c_void> {
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    return apple::texture_ptr(texture);
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    {
        let _ = texture;
        None
    }
}

/// # Safety
///
/// `iosurface` is null or a live `IOSurfaceRef` for the duration of the call. The texture
/// retains it; the caller synchronises any CPU or other-API access with the GPU work using it.
pub unsafe fn import_iosurface(
    device_id: Id,
    iosurface: *mut core::ffi::c_void,
    desc: &wgpu::TextureDescriptor<'_>,
) -> Result<Id, NativeError> {
    let entry = DeviceEntry::get(device_id)?;
    single_plane_2d("import_iosurface", desc)?;
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    // SAFETY: forwarded from this function's contract.
    let texture = unsafe { apple::import_iosurface(&entry, iosurface, desc) };
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    let texture = {
        let _ = iosurface;
        Err(unsupported("import_iosurface needs Metal on macOS or iOS"))
    };
    texture.map(|t| register(&entry, t))
}

/// # Safety
///
/// `fd` is a DMA-BUF whose layout is described by `stride`, `modifier` and `desc` (size and
/// format), large enough for that layout. The caller synchronises other writers with the GPU work
/// using the texture.
#[cfg(unix)]
pub unsafe fn import_dmabuf(
    device_id: Id,
    fd: std::os::fd::BorrowedFd<'_>,
    stride: u32,
    modifier: u64,
    desc: &wgpu::TextureDescriptor<'_>,
) -> Result<Id, NativeError> {
    let entry = DeviceEntry::get(device_id)?;
    single_plane_2d("import_dmabuf", desc)?;
    #[cfg(target_os = "linux")]
    // SAFETY: forwarded from this function's contract.
    let texture = unsafe { linux::import_dmabuf(&entry, fd, stride, modifier, desc) };
    #[cfg(not(target_os = "linux"))]
    let texture = {
        let _ = (fd, stride, modifier);
        Err(unsupported("import_dmabuf needs Vulkan on Linux"))
    };
    texture.map(|t| register(&entry, t))
}

/// # Safety
///
/// `handle` is a live NT handle to a shareable D3D12 resource for the duration of the call. The
/// caller synchronises other users of the resource (for example with a shared fence) with the GPU
/// work using the texture, and keeps the resource in `D3D12_RESOURCE_STATE_COMMON` between them.
pub unsafe fn import_dx12_shared_handle(
    device_id: Id,
    handle: isize,
    desc: &wgpu::TextureDescriptor<'_>,
) -> Result<Id, NativeError> {
    let entry = DeviceEntry::get(device_id)?;
    single_plane_2d("import_dx12_shared_handle", desc)?;
    #[cfg(windows)]
    // SAFETY: forwarded from this function's contract.
    let texture = unsafe { windows::import_shared_handle(&entry, handle, desc) };
    #[cfg(not(windows))]
    let texture = {
        let _ = (handle, desc);
        Err(unsupported(
            "import_dx12_shared_handle needs Direct3D 12 on Windows",
        ))
    };
    texture.map(|t| register(&entry, t))
}

fn register(entry: &DeviceEntry, texture: wgpu::Texture) -> Id {
    registry::insert(TextureEntry {
        texture,
        device: entry.id,
        frame_of: None,
        tracked: None,
    })
}

fn unsupported(message: &str) -> NativeError {
    NativeError::new(ErrorName::Unsupported, message)
}

fn single_plane_2d(what: &str, desc: &wgpu::TextureDescriptor<'_>) -> Result<(), NativeError> {
    if desc.dimension != wgpu::TextureDimension::D2
        || desc.size.depth_or_array_layers != 1
        || desc.mip_level_count != 1
        || desc.sample_count != 1
    {
        return Err(NativeError::type_error(format!(
            "{what}: only a 2D texture with one layer, one mip level and one sample can be imported"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::api::{gpu::Wgpu, texture::WgpuTexture};

    fn external() -> (wgpu::Device, wgpu::Queue, wgpu::Adapter) {
        let adapter = crate::instance::request_adapter(&Default::default()).expect("an adapter");
        let (device, queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
                .expect("a device");
        (device, queue, adapter)
    }

    #[test]
    fn an_external_device_is_registered_and_reported() {
        let (device, queue, adapter) = external();
        let backend = adapter.get_info().backend;
        let id = register_external_device(device.clone(), queue.clone(), Some(adapter));
        let info = device_info(id).unwrap();
        assert_eq!(info.backend, backend);
        assert_eq!(info.device, device);
        assert_eq!(info.queue, queue);
        assert!(info.adapter.is_some());
        assert!(Wgpu::alive(id));
    }

    #[test]
    fn an_external_device_keeps_the_hosts_callbacks() {
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        };

        let (device, queue, _) = external();
        let (errored, lost) = (
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicBool::new(false)),
        );
        let flag = Arc::clone(&errored);
        device.on_uncaptured_error(Arc::new(move |_| flag.store(true, Ordering::SeqCst)));
        let flag = Arc::clone(&lost);
        device.set_device_lost_callback(move |_, _| flag.store(true, Ordering::SeqCst));
        register_external_device(device.clone(), queue, None);
        let _ = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 4,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::MAP_WRITE,
            mapped_at_creation: false,
        });
        assert!(errored.load(Ordering::SeqCst));
        device.destroy();
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        assert!(lost.load(Ordering::SeqCst));
    }

    #[test]
    fn a_device_without_an_adapter_reports_its_own_backend() {
        let (device, queue, adapter) = external();
        let id = register_external_device(device, queue, None);
        let info = device_info(id).unwrap();
        assert_eq!(info.backend, adapter.get_info().backend);
        assert!(info.adapter.is_none());
    }

    #[test]
    fn a_texture_handle_is_the_registered_texture() {
        let (device, queue, _) = external();
        let id = register_external_device(device, queue, None);
        let texture = WgpuTexture::create(
            id,
            json!({ "size": [4, 2], "format": "rgba8unorm", "usage": 0x10 }),
        )
        .unwrap();
        let (owner, handle) = texture_handle(texture).unwrap();
        assert_eq!(owner, id);
        assert_eq!((handle.width(), handle.height()), (4, 2));
        assert_eq!(handle.format(), wgpu::TextureFormat::Rgba8Unorm);
        assert!(
            texture_handle(id)
                .unwrap_err()
                .to_string()
                .starts_with("TypeError")
        );
        assert!(device_info(texture).is_err());
    }

    #[test]
    fn the_presented_texture_is_the_last_frame_an_offscreen_context_presented() {
        let (device, queue, _) = external();
        let id = register_external_device(device, queue, None);
        let context = 9_101;
        offscreen::configure(
            context,
            json!({ "device": id, "format": "rgba8unorm" }),
            8,
            4,
        )
        .unwrap();
        assert!(presented_texture(context).is_none());
        let frame = offscreen::current_texture(context).unwrap();
        offscreen::present(context).unwrap();
        let (presented, texture) = presented_texture(context).expect("a presented frame");
        assert_eq!(presented, frame);
        assert_eq!((texture.width(), texture.height()), (8, 4));
        offscreen::unconfigure(context);
        assert!(presented_texture(context).is_none());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_dmabuf_import_is_refused_cleanly_where_vulkan_cannot_take_one() {
        use std::os::fd::AsFd;

        let (device, queue, _) = external();
        let id =
            register_external_device_with(device.clone(), queue, None, ExternalCallbacks::Install);
        let file = std::fs::File::open("/dev/null").expect("/dev/null");
        let mut desc = wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width: 4,
                height: 4,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D3,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        };
        // SAFETY: a 3D descriptor is refused before the fd is touched.
        let error = unsafe { import_dmabuf(id, file.as_fd(), 16, 0, &desc) }.unwrap_err();
        assert!(error.to_string().starts_with("TypeError"), "{error}");
        desc.dimension = wgpu::TextureDimension::D2;
        desc.format = wgpu::TextureFormat::Depth32Float;
        // SAFETY: a format with no DMA-BUF mapping is refused before the fd is touched.
        let error = unsafe { import_dmabuf(id, file.as_fd(), 16, 0, &desc) }.unwrap_err();
        assert!(
            error.to_string().contains("ERR_WEBGPU_UNSUPPORTED"),
            "{error}"
        );
        desc.format = wgpu::TextureFormat::Rgba8Unorm;
        // SAFETY: only the device handle is read.
        let capable = unsafe { device.as_hal::<wgpu::hal::api::Vulkan>() }.is_some_and(|hal| {
            [
                ash::khr::external_memory_fd::NAME,
                ash::ext::external_memory_dma_buf::NAME,
                ash::ext::image_drm_format_modifier::NAME,
            ]
            .iter()
            .all(|name| hal.enabled_device_extensions().contains(name))
        });
        if capable {
            eprintln!(
                "skipped: this Vulkan device can import DMA-BUFs, and the test has none to give it"
            );
            return;
        }
        // SAFETY: a device that cannot import is refused before the fd is touched.
        let error = unsafe { import_dmabuf(id, file.as_fd(), 16, 0, &desc) }.unwrap_err();
        assert!(
            error.to_string().contains("ERR_WEBGPU_UNSUPPORTED"),
            "{error}"
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_dx12_shared_texture_imports_when_its_description_matches() {
        use ::windows::{
            Win32::{
                Foundation::{CloseHandle, GENERIC_ALL},
                Graphics::{
                    Direct3D12::{
                        D3D12_HEAP_FLAG_SHARED, D3D12_HEAP_PROPERTIES, D3D12_HEAP_TYPE_DEFAULT,
                        D3D12_RESOURCE_DESC, D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                        D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET, D3D12_RESOURCE_STATE_COMMON,
                        D3D12_TEXTURE_LAYOUT_UNKNOWN, ID3D12Device, ID3D12Resource,
                    },
                    Dxgi::Common::{DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_SAMPLE_DESC},
                },
            },
            core::PCWSTR,
        };

        let (device, queue, _) = external();
        let id =
            register_external_device_with(device.clone(), queue, None, ExternalCallbacks::Install);
        let desc = |width| wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width,
                height: 8,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        };
        // SAFETY: the device handle is cloned out and the guard dropped at once.
        let raw: Option<ID3D12Device> =
            unsafe { device.as_hal::<wgpu::hal::api::Dx12>() }.map(|hal| hal.raw_device().clone());
        let Some(raw) = raw else {
            // SAFETY: a device that is not Direct3D 12 is refused before the handle is touched.
            let error = unsafe { import_dx12_shared_handle(id, 0, &desc(16)) }.unwrap_err();
            assert!(
                error.to_string().contains("ERR_WEBGPU_UNSUPPORTED"),
                "{error}"
            );
            eprintln!("skipped: the device is not Direct3D 12");
            return;
        };
        let heap = D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_DEFAULT,
            ..Default::default()
        };
        let resource_desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Alignment: 0,
            Width: 16,
            Height: 8,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
            Flags: D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
        };
        let mut resource: Option<ID3D12Resource> = None;
        // SAFETY: the descriptions outlive the call.
        unsafe {
            raw.CreateCommittedResource(
                &heap,
                D3D12_HEAP_FLAG_SHARED,
                &resource_desc,
                D3D12_RESOURCE_STATE_COMMON,
                None,
                &mut resource,
            )
        }
        .expect("a shared texture");
        let resource = resource.expect("a shared texture");
        // SAFETY: `resource` lives on `raw` and was made shareable.
        let handle =
            unsafe { raw.CreateSharedHandle(&resource, None, GENERIC_ALL.0, PCWSTR::null()) }
                .expect("a shared handle");
        // SAFETY: `handle` is the live shared handle made above.
        let wrong =
            unsafe { import_dx12_shared_handle(id, handle.0 as isize, &desc(32)) }.unwrap_err();
        assert!(wrong.to_string().starts_with("TypeError"), "{wrong}");
        // SAFETY: as above.
        let imported = unsafe { import_dx12_shared_handle(id, handle.0 as isize, &desc(16)) }
            .expect("an imported texture");
        let (_, texture) = texture_handle(imported).unwrap();
        assert_eq!((texture.width(), texture.height()), (16, 8));
        // SAFETY: the import opened its own reference; the handle is ours to close.
        unsafe { CloseHandle(handle) }.expect("closed");
    }

    #[cfg(target_os = "macos")]
    mod iosurface {
        use objc2::runtime::ProtocolObject;
        use objc2_core_foundation::{CFDictionary, CFNumber, CFRetained, CFString, CFType};
        use objc2_io_surface::{
            IOSurfaceLockOptions, IOSurfaceRef, kIOSurfaceBytesPerElement, kIOSurfaceBytesPerRow,
            kIOSurfaceHeight, kIOSurfacePixelFormat, kIOSurfaceWidth,
        };
        use objc2_metal::MTLTexture;

        use super::*;

        const WIDTH: u32 = 64;
        const HEIGHT: u32 = 4;
        const ROW: u32 = WIDTH * 4;
        const BGRA: i32 = i32::from_be_bytes(*b"BGRA");

        fn surface() -> CFRetained<IOSurfaceRef> {
            // SAFETY: the keys are IOSurface's own constant CFStrings.
            let keys: [&CFString; 5] = unsafe {
                [
                    kIOSurfaceWidth,
                    kIOSurfaceHeight,
                    kIOSurfaceBytesPerElement,
                    kIOSurfaceBytesPerRow,
                    kIOSurfacePixelFormat,
                ]
            };
            let values = [WIDTH as i32, HEIGHT as i32, 4, ROW as i32, BGRA].map(CFNumber::new_i32);
            let values: Vec<&CFType> = values.iter().map(|v| v.as_ref()).collect();
            let keys: Vec<&CFType> = keys.iter().map(|k| k.as_ref()).collect();
            let properties = CFDictionary::<CFType, CFType>::from_slices(&keys, &values);
            // SAFETY: the dictionary holds the keys and value types IOSurfaceCreate documents.
            unsafe { IOSurfaceRef::new(properties.as_opaque()) }.expect("an IOSurface")
        }

        fn with_pixels<R>(surface: &IOSurfaceRef, f: impl FnOnce(&mut [u8]) -> R) -> R {
            // SAFETY: the surface is locked for the slice's lifetime, and the slice spans its rows.
            unsafe {
                assert_eq!(
                    surface.lock(IOSurfaceLockOptions::empty(), std::ptr::null_mut()),
                    0
                );
                let base = surface.base_address().cast::<u8>().as_ptr();
                let out = f(std::slice::from_raw_parts_mut(
                    base,
                    surface.bytes_per_row() * HEIGHT as usize,
                ));
                assert_eq!(
                    surface.unlock(IOSurfaceLockOptions::empty(), std::ptr::null_mut()),
                    0
                );
                out
            }
        }

        fn read_back(
            device: &wgpu::Device,
            queue: &wgpu::Queue,
            texture: &wgpu::Texture,
        ) -> Vec<u8> {
            let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: u64::from(ROW * HEIGHT),
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            let mut encoder = device.create_command_encoder(&Default::default());
            encoder.copy_texture_to_buffer(
                texture.as_image_copy(),
                wgpu::TexelCopyBufferInfo {
                    buffer: &buffer,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(ROW),
                        rows_per_image: None,
                    },
                },
                texture.size(),
            );
            queue.submit([encoder.finish()]);
            buffer.map_async(wgpu::MapMode::Read, .., |r| r.expect("mapped"));
            device
                .poll(wgpu::PollType::wait_indefinitely())
                .expect("polled");
            buffer
                .get_mapped_range(..)
                .expect("a mapped range")
                .to_vec()
        }

        #[test]
        fn an_iosurface_imports_reads_renders_and_reports_its_metal_texture() {
            let (device, queue, adapter) = external();
            assert_eq!(adapter.get_info().backend, wgpu::Backend::Metal);
            let id = register_external_device(device.clone(), queue.clone(), None);
            let surface = surface();
            let pattern: Vec<u8> = (0..ROW * HEIGHT).map(|i| (i % 251) as u8).collect();
            with_pixels(&surface, |pixels| pixels.copy_from_slice(&pattern));
            let desc = wgpu::TextureDescriptor {
                label: Some("iosurface"),
                size: wgpu::Extent3d {
                    width: WIDTH,
                    height: HEIGHT,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Bgra8Unorm,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            };
            let raw: *const IOSurfaceRef = &*surface;
            // SAFETY: `surface` is a live IOSurface.
            let imported = unsafe { import_iosurface(id, raw.cast_mut().cast(), &desc) }
                .expect("an imported texture");
            let (owner, texture) = texture_handle(imported).unwrap();
            assert_eq!(owner, id);
            assert_eq!(read_back(&device, &queue, &texture), pattern);

            let metal = texture_metal_ptr(&texture).expect("a Metal texture");
            // SAFETY: the pointer is the live MTLTexture behind `texture`.
            let metal = unsafe { &*metal.cast::<ProtocolObject<dyn MTLTexture>>() };
            let backing = metal.iosurface().expect("an IOSurface-backed texture");
            assert_eq!(backing.id(), surface.id());

            let view = texture.create_view(&Default::default());
            let mut encoder = device.create_command_encoder(&Default::default());
            encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::RED),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            queue.submit([encoder.finish()]);
            device
                .poll(wgpu::PollType::wait_indefinitely())
                .expect("polled");
            let red = [0, 0, 255, 255].repeat((WIDTH * HEIGHT) as usize);
            assert_eq!(with_pixels(&surface, |pixels| pixels.to_vec()), red);
            assert_eq!(read_back(&device, &queue, &texture), red);
        }

        #[test]
        fn a_surface_held_by_the_library_outlives_the_outside_reference() {
            use crate::api::native_buffer::WgpuNativeBuffer;

            #[link(name = "CoreFoundation", kind = "framework")]
            unsafe extern "C" {
                fn CFGetRetainCount(object: *const std::ffi::c_void) -> isize;
            }

            let (device, queue, _) = external();
            let id = register_external_device(device, queue, None);
            let surface = surface();
            let pattern: Vec<u8> = (0..ROW * HEIGHT).map(|i| (i % 251) as u8).collect();
            with_pixels(&surface, |pixels| pixels.copy_from_slice(&pattern));
            let raw: *const IOSurfaceRef = &*surface;
            let handle = (raw as usize).to_string();
            // SAFETY: every count is read while at least one reference is held.
            let count = || unsafe { CFGetRetainCount(raw.cast()) };
            let before = count();
            let held = WgpuNativeBuffer::retain(handle.clone()).unwrap();
            assert_eq!(held, handle);
            assert_eq!(count(), before + 1);
            WgpuNativeBuffer::hold(handle.clone()).unwrap();
            assert_eq!(count(), before + 2);
            WgpuNativeBuffer::unhold(held).unwrap();
            assert_eq!(count(), before + 1);
            drop(surface);
            let made = WgpuNativeBuffer::import_handle(id, handle.clone(), serde_json::json!({}))
                .expect("an imported texture");
            let texture = made["id"].as_u64().unwrap() as u32;
            assert_eq!(WgpuNativeBuffer::read(id, texture).unwrap().0, pattern);
            WgpuNativeBuffer::unhold(handle).unwrap();
        }

        #[test]
        fn a_null_iosurface_or_a_3d_texture_is_refused() {
            let (device, queue, _) = external();
            let id = register_external_device(device, queue, None);
            let mut desc = wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d {
                    width: 4,
                    height: 4,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Bgra8Unorm,
                usage: wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            };
            // SAFETY: a null IOSurface is allowed.
            let null = unsafe { import_iosurface(id, std::ptr::null_mut(), &desc) }.unwrap_err();
            assert!(null.to_string().starts_with("TypeError"), "{null}");
            desc.dimension = wgpu::TextureDimension::D3;
            // SAFETY: as above.
            assert!(unsafe { import_iosurface(id, std::ptr::null_mut(), &desc) }.is_err());
        }

        #[test]
        fn an_iosurface_that_does_not_match_the_descriptor_is_refused() {
            let (device, queue, _) = external();
            let id = register_external_device(device, queue, None);
            let surface = surface();
            assert!(surface.plane_count() <= 1);
            let raw: *const IOSurfaceRef = &*surface;
            let import = |width, height, format| {
                let desc = wgpu::TextureDescriptor {
                    label: None,
                    size: wgpu::Extent3d {
                        width,
                        height,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage: wgpu::TextureUsages::COPY_SRC,
                    view_formats: &[],
                };
                // SAFETY: `surface` is a live IOSurface.
                unsafe { import_iosurface(id, raw.cast_mut().cast(), &desc) }
            };
            let bgra = wgpu::TextureFormat::Bgra8Unorm;
            for (width, height, format) in [
                (WIDTH / 2, HEIGHT, bgra),
                (WIDTH, HEIGHT + 1, bgra),
                (WIDTH, HEIGHT, wgpu::TextureFormat::Rgba8Unorm),
                (WIDTH, HEIGHT, wgpu::TextureFormat::Rgba16Float),
            ] {
                let error = import(width, height, format).unwrap_err().to_string();
                assert!(error.starts_with("TypeError"), "{error}");
            }
            assert!(import(WIDTH, HEIGHT, bgra).is_ok());
        }
    }
}

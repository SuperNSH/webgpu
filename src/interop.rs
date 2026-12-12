#[cfg(any(target_os = "macos", target_os = "ios"))]
mod apple;
#[cfg(target_os = "linux")]
mod linux;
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
    DeviceEntry::register(device, queue, adapter)
}

pub fn device_info(device_id: Id) -> Result<HalDeviceInfo, NativeError> {
    let entry = DeviceEntry::get(device_id)?;
    let backend = match &entry.adapter {
        Some(adapter) => adapter.get_info().backend,
        None => entry.device.adapter_info().backend,
    };
    Ok(HalDeviceInfo {
        backend,
        device: entry.device,
        queue: entry.queue,
        adapter: entry.adapter,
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

pub fn import_iosurface(
    device_id: Id,
    iosurface: *mut core::ffi::c_void,
    desc: &wgpu::TextureDescriptor<'_>,
) -> Result<Id, NativeError> {
    let entry = DeviceEntry::get(device_id)?;
    single_plane_2d("import_iosurface", desc)?;
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    let texture = apple::import_iosurface(&entry, iosurface, desc);
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    let texture = {
        let _ = iosurface;
        Err(unsupported("import_iosurface needs Metal on macOS or iOS"))
    };
    texture.map(|t| register(&entry, t))
}

#[cfg(unix)]
pub fn import_dmabuf(
    device_id: Id,
    fd: std::os::fd::BorrowedFd<'_>,
    stride: u32,
    modifier: u64,
    desc: &wgpu::TextureDescriptor<'_>,
) -> Result<Id, NativeError> {
    let entry = DeviceEntry::get(device_id)?;
    single_plane_2d("import_dmabuf", desc)?;
    #[cfg(target_os = "linux")]
    let texture = linux::import_dmabuf(&entry, fd, stride, modifier, desc);
    #[cfg(not(target_os = "linux"))]
    let texture = {
        let _ = (fd, stride, modifier);
        Err(unsupported("import_dmabuf needs Vulkan on Linux"))
    };
    texture.map(|t| register(&entry, t))
}

pub fn import_dx12_shared_handle(
    device_id: Id,
    handle: isize,
    desc: &wgpu::TextureDescriptor<'_>,
) -> Result<Id, NativeError> {
    let entry = DeviceEntry::get(device_id)?;
    #[cfg(windows)]
    let texture = windows::import_shared_handle(&entry, handle, desc);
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
            let imported =
                import_iosurface(id, raw.cast_mut().cast(), &desc).expect("an imported texture");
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
            let null = import_iosurface(id, std::ptr::null_mut(), &desc).unwrap_err();
            assert!(null.to_string().starts_with("TypeError"), "{null}");
            desc.dimension = wgpu::TextureDimension::D3;
            assert!(import_iosurface(id, std::ptr::null_mut(), &desc).is_err());
        }
    }
}

use crate::{
    api::{device::DeviceEntry, texture::TextureEntry},
    error::NativeError,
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
}

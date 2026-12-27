use nsh_webgpu::interop::{device_info, register_external_device};

pub fn share(device: wgpu::Device, queue: wgpu::Queue) -> bool {
    let id = register_external_device(device, queue, None);
    device_info(id).is_ok()
}

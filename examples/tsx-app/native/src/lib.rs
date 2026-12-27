use nsh_core::prelude::*;
use nsh_webgpu::interop;

#[module]
pub struct Probe;

#[module]
impl Probe {
    pub fn share(device: u32) -> Result<u32, String> {
        let info = interop::device_info(device).map_err(|e| e.to_string())?;
        Ok(interop::register_external_device(
            info.device,
            info.queue,
            info.adapter,
        ))
    }

    pub fn fail_off_thread(device: u32) -> Result<(), String> {
        let device = interop::device_info(device)
            .map_err(|e| e.to_string())?
            .device;
        std::thread::spawn(move || {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: 4,
                usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::MAP_WRITE,
                mapped_at_creation: false,
            });
        });
        Ok(())
    }
}

#[native_module("headless/native")]
fn native(registry: &mut Registry) {
    registry.module::<Probe>();
}

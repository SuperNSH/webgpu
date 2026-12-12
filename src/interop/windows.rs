use wgpu::hal::api::Dx12;
use windows::Win32::{Foundation::HANDLE, Graphics::Direct3D12::ID3D12Resource};

use super::unsupported;
use crate::{api::device::DeviceEntry, error::NativeError};

pub(super) fn import_shared_handle(
    entry: &DeviceEntry,
    handle: isize,
    desc: &wgpu::TextureDescriptor<'_>,
) -> Result<wgpu::Texture, NativeError> {
    let hal_texture = {
        // SAFETY: the guard is only read and is dropped before wgpu is called again.
        let hal = unsafe { entry.device.as_hal::<Dx12>() }.ok_or_else(|| {
            unsupported("import_dx12_shared_handle: the device is not a Direct3D 12 device")
        })?;
        let mut resource: Option<ID3D12Resource> = None;
        // SAFETY: the caller's NT handle is only opened; D3D12 does not take ownership of it.
        unsafe {
            hal.raw_device()
                .OpenSharedHandle(HANDLE(handle as *mut core::ffi::c_void), &mut resource)
        }
        .map_err(|e| NativeError::operation(format!("import_dx12_shared_handle: {e}")))?;
        let resource = resource.ok_or_else(|| {
            NativeError::operation("import_dx12_shared_handle: the handle opened no resource")
        })?;
        // SAFETY: `resource` is a texture on this device described by `desc`.
        unsafe {
            wgpu::hal::dx12::Device::texture_from_raw(
                resource,
                desc.format,
                desc.dimension,
                desc.size,
                desc.mip_level_count,
                desc.sample_count,
            )
        }
    };
    // SAFETY: `hal_texture` came from this device and starts in the common state.
    Ok(unsafe {
        entry.device.create_texture_from_hal::<Dx12>(
            hal_texture,
            desc,
            wgpu::TextureUses::UNINITIALIZED,
        )
    })
}

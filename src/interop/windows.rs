use wgpu::hal::api::Dx12;
use windows::Win32::{
    Foundation::HANDLE,
    Graphics::{
        Direct3D12::{D3D12_RESOURCE_DIMENSION_TEXTURE2D, ID3D12Resource},
        Dxgi::Common::{
            DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_B8G8R8A8_UNORM_SRGB,
            DXGI_FORMAT_R8_UNORM, DXGI_FORMAT_R8G8_UNORM, DXGI_FORMAT_R8G8B8A8_UNORM,
            DXGI_FORMAT_R8G8B8A8_UNORM_SRGB, DXGI_FORMAT_R10G10B10A2_UNORM, DXGI_FORMAT_R16_FLOAT,
            DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_FORMAT_R32_FLOAT,
        },
    },
};

use super::unsupported;
use crate::{api::device::DeviceEntry, error::NativeError};

fn dxgi_format(format: wgpu::TextureFormat) -> Option<DXGI_FORMAT> {
    use wgpu::TextureFormat as F;
    Some(match format {
        F::Bgra8Unorm => DXGI_FORMAT_B8G8R8A8_UNORM,
        F::Bgra8UnormSrgb => DXGI_FORMAT_B8G8R8A8_UNORM_SRGB,
        F::Rgba8Unorm => DXGI_FORMAT_R8G8B8A8_UNORM,
        F::Rgba8UnormSrgb => DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
        F::Rgba16Float => DXGI_FORMAT_R16G16B16A16_FLOAT,
        F::Rgb10a2Unorm => DXGI_FORMAT_R10G10B10A2_UNORM,
        F::R8Unorm => DXGI_FORMAT_R8_UNORM,
        F::Rg8Unorm => DXGI_FORMAT_R8G8_UNORM,
        F::R16Float => DXGI_FORMAT_R16_FLOAT,
        F::R32Float => DXGI_FORMAT_R32_FLOAT,
        _ => return None,
    })
}

fn check_resource(
    resource: &ID3D12Resource,
    desc: &wgpu::TextureDescriptor<'_>,
) -> Result<(), NativeError> {
    let format = dxgi_format(desc.format);
    // SAFETY: GetDesc only reads the live resource's description.
    let got = unsafe { resource.GetDesc() };
    let fits = got.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE2D
        && got.Width == u64::from(desc.size.width)
        && got.Height == desc.size.height
        && got.DepthOrArraySize == 1
        && got.MipLevels == 1
        && got.SampleDesc.Count == 1
        && format == Some(got.Format);
    if !fits {
        return Err(NativeError::type_error(format!(
            "import_dx12_shared_handle: the resource ({:?} {}x{}, {} layers, {} mips, {} samples, DXGI format {}) does not match a 2D {:?} of {}x{}",
            got.Dimension,
            got.Width,
            got.Height,
            got.DepthOrArraySize,
            got.MipLevels,
            got.SampleDesc.Count,
            got.Format.0,
            desc.format,
            desc.size.width,
            desc.size.height
        )));
    }
    Ok(())
}

/// # Safety
///
/// `handle` is a live NT handle to a shareable D3D12 resource.
pub(super) unsafe fn import_shared_handle(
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
        check_resource(&resource, desc)?;
        // SAFETY: `resource` is a texture on this device described by `desc`, checked above.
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

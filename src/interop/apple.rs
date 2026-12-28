use std::{ffi::c_void, ptr::NonNull};

use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_io_surface::IOSurfaceRef;
use objc2_metal::{
    MTLDevice, MTLPixelFormat, MTLTexture, MTLTextureDescriptor, MTLTextureType, MTLTextureUsage,
};
use wgpu::hal::api::Metal;

use super::unsupported;
use crate::{api::device::DeviceEntry, error::NativeError};

pub(super) fn texture_ptr(texture: &wgpu::Texture) -> Option<*mut c_void> {
    // SAFETY: the raw handle is only read, and it lives as long as `texture`.
    let hal = unsafe { texture.as_hal::<Metal>() }?;
    let raw: *const ProtocolObject<dyn MTLTexture> = hal.raw_handle();
    Some(raw.cast_mut().cast())
}

pub(crate) fn allocated_bytes(device: &wgpu::Device) -> Option<u64> {
    // SAFETY: the raw device is only queried, and it lives as long as `device`.
    let hal = unsafe { device.as_hal::<Metal>() }?;
    Some(hal.raw_device().currentAllocatedSize() as u64)
}

pub(crate) fn architecture(adapter: &wgpu::Adapter) -> Option<String> {
    use objc2_metal::MTLGPUFamily as Family;

    // SAFETY: the raw device is only queried, and it lives as long as `adapter`.
    let hal = unsafe { adapter.as_hal::<Metal>() }?;
    let device = hal.raw_device();
    let apple = [
        Family::Apple10,
        Family::Apple9,
        Family::Apple8,
        Family::Apple7,
        Family::Apple6,
        Family::Apple5,
        Family::Apple4,
        Family::Apple3,
        Family::Apple2,
        Family::Apple1,
    ];
    match apple.into_iter().find(|f| device.supportsFamily(*f)) {
        Some(family) => Some(format!("apple-{}", family.0 - 1000)),
        None => device
            .supportsFamily(Family::Mac2)
            .then(|| "mac-2".to_owned()),
    }
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFGetTypeID(object: *const c_void) -> usize;
    fn CFRetain(object: *const c_void) -> *const c_void;
    fn CFRelease(object: *const c_void);
}

#[link(name = "CoreVideo", kind = "framework")]
unsafe extern "C" {
    fn CVPixelBufferGetTypeID() -> usize;
    fn CVPixelBufferGetIOSurface(buffer: *const c_void) -> *mut c_void;
}

#[link(name = "IOSurface", kind = "framework")]
unsafe extern "C" {
    fn IOSurfaceGetTypeID() -> usize;
}

pub(crate) struct Surface {
    pub(crate) surface: *mut c_void,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) format: wgpu::TextureFormat,
}

/// # Safety
///
/// `object` is a live `IOSurfaceRef` or `CVPixelBufferRef`.
pub(crate) unsafe fn surface_of(object: *const c_void) -> Result<Surface, NativeError> {
    // SAFETY: the caller passes a live Core Foundation object.
    let kind = unsafe { CFGetTypeID(object) };
    // SAFETY: the type queries take no arguments.
    let (iosurface, pixel_buffer) = unsafe { (IOSurfaceGetTypeID(), CVPixelBufferGetTypeID()) };
    let surface = if kind == iosurface {
        object.cast_mut()
    } else if kind == pixel_buffer {
        // SAFETY: the object is a CVPixelBuffer.
        unsafe { CVPixelBufferGetIOSurface(object) }
    } else {
        return Err(NativeError::type_error(
            "the handle is not a CVPixelBufferRef or an IOSurfaceRef",
        ));
    };
    if surface.is_null() {
        return Err(NativeError::type_error(
            "the CVPixelBuffer has no IOSurface behind it",
        ));
    }
    // SAFETY: `surface` is a live IOSurface, owned by `object`.
    let reference = unsafe { &*surface.cast::<IOSurfaceRef>() };
    let code = reference.pixel_format().to_be_bytes();
    let format = match &code {
        b"BGRA" => wgpu::TextureFormat::Bgra8Unorm,
        b"RGBA" => wgpu::TextureFormat::Rgba8Unorm,
        b"RGhA" => wgpu::TextureFormat::Rgba16Float,
        _ => {
            return Err(unsupported(&format!(
                "a surface with pixel format '{}': only single-plane BGRA, RGBA and RGhA import",
                String::from_utf8_lossy(&code)
            )));
        }
    };
    Ok(Surface {
        surface,
        width: reference.width() as u32,
        height: reference.height() as u32,
        format,
    })
}

/// # Safety
///
/// As for [`surface_of`]. Each success is paired with one [`release_object`].
pub(crate) unsafe fn retain_surface(object: *const c_void) -> Result<Surface, NativeError> {
    // SAFETY: forwarded from this function's contract.
    let surface = unsafe { surface_of(object) }?;
    // SAFETY: the object is live.
    unsafe { CFRetain(object) };
    Ok(surface)
}

/// # Safety
///
/// `object` was retained by [`retain_surface`] and not yet released.
pub(crate) unsafe fn release_object(object: *const c_void) {
    // SAFETY: forwarded from this function's contract.
    unsafe { CFRelease(object) };
}

fn pixel_format(format: wgpu::TextureFormat) -> Option<MTLPixelFormat> {
    use wgpu::TextureFormat as F;
    Some(match format {
        F::Bgra8Unorm => MTLPixelFormat::BGRA8Unorm,
        F::Bgra8UnormSrgb => MTLPixelFormat::BGRA8Unorm_sRGB,
        F::Rgba8Unorm => MTLPixelFormat::RGBA8Unorm,
        F::Rgba8UnormSrgb => MTLPixelFormat::RGBA8Unorm_sRGB,
        F::Rgba16Float => MTLPixelFormat::RGBA16Float,
        F::Rgb10a2Unorm => MTLPixelFormat::RGB10A2Unorm,
        F::R8Unorm => MTLPixelFormat::R8Unorm,
        F::Rg8Unorm => MTLPixelFormat::RG8Unorm,
        F::R16Float => MTLPixelFormat::R16Float,
        F::R32Float => MTLPixelFormat::R32Float,
        _ => return None,
    })
}

fn fourcc(code: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*code)
}

fn surface_formats(format: wgpu::TextureFormat) -> &'static [&'static [u8; 4]] {
    use wgpu::TextureFormat as F;
    match format {
        F::Bgra8Unorm | F::Bgra8UnormSrgb => &[b"BGRA"],
        F::Rgba8Unorm | F::Rgba8UnormSrgb => &[b"RGBA"],
        F::Rgba16Float => &[b"RGhA"],
        F::R8Unorm => &[b"L008"],
        F::Rg8Unorm => &[b"2C08"],
        F::R16Float => &[b"L00h"],
        F::R32Float => &[b"L00f"],
        _ => &[],
    }
}

fn check_surface(
    surface: &IOSurfaceRef,
    desc: &wgpu::TextureDescriptor<'_>,
) -> Result<(), NativeError> {
    let size = (surface.width(), surface.height());
    if size != (desc.size.width as usize, desc.size.height as usize) {
        return Err(NativeError::type_error(format!(
            "import_iosurface: the IOSurface is {}x{}, the descriptor asks for {}x{}",
            size.0, size.1, desc.size.width, desc.size.height
        )));
    }
    // why: a chunky single-plane IOSurface reports zero planes.
    if surface.plane_count() > 1 {
        return Err(NativeError::type_error(format!(
            "import_iosurface: the IOSurface has {} planes; only a single-plane one can be imported",
            surface.plane_count()
        )));
    }
    let pixel_format = surface.pixel_format();
    let matches = if pixel_format == 0 {
        desc.format.block_copy_size(None) == Some(surface.bytes_per_element() as u32)
    } else {
        surface_formats(desc.format)
            .iter()
            .any(|code| fourcc(code) == pixel_format)
    };
    if !matches {
        let code = pixel_format.to_be_bytes().map(char::from);
        return Err(NativeError::type_error(format!(
            "import_iosurface: the IOSurface's pixel format '{}' ({} bytes per element) is not {:?}",
            code.iter().collect::<String>(),
            surface.bytes_per_element(),
            desc.format
        )));
    }
    Ok(())
}

fn metal_usage(desc: &wgpu::TextureDescriptor<'_>) -> MTLTextureUsage {
    let mut usage = MTLTextureUsage::ShaderRead;
    if desc.usage.contains(wgpu::TextureUsages::STORAGE_BINDING) {
        usage |= MTLTextureUsage::ShaderWrite;
    }
    if desc.usage.contains(wgpu::TextureUsages::RENDER_ATTACHMENT) {
        usage |= MTLTextureUsage::RenderTarget;
    }
    if !desc.view_formats.is_empty() {
        usage |= MTLTextureUsage::PixelFormatView;
    }
    usage
}

/// # Safety
///
/// `iosurface` is null or a live `IOSurfaceRef`.
pub(super) unsafe fn import_iosurface(
    entry: &DeviceEntry,
    iosurface: *mut c_void,
    desc: &wgpu::TextureDescriptor<'_>,
) -> Result<wgpu::Texture, NativeError> {
    let surface = NonNull::new(iosurface.cast::<IOSurfaceRef>())
        .ok_or_else(|| NativeError::type_error("import_iosurface: the IOSurface is null"))?;
    let format = pixel_format(desc.format).ok_or_else(|| {
        unsupported(&format!(
            "import_iosurface: {:?} has no IOSurface-backed Metal format here",
            desc.format
        ))
    })?;
    // SAFETY: the caller hands over a live IOSurfaceRef; Metal retains it for the texture's lifetime.
    let surface = unsafe { surface.as_ref() };
    check_surface(surface, desc)?;
    let raw = {
        // SAFETY: only the device handle is read; the guard is dropped before wgpu is called again.
        let hal = unsafe { entry.device.as_hal::<Metal>() }
            .ok_or_else(|| unsupported("import_iosurface: the device is not a Metal device"))?;
        // SAFETY: the format and size are plain values Metal validates itself.
        let descriptor = unsafe {
            MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                format,
                desc.size.width as usize,
                desc.size.height as usize,
                false,
            )
        };
        descriptor.setUsage(metal_usage(desc));
        hal.raw_device()
            .newTextureWithDescriptor_iosurface_plane(&descriptor, surface, 0)
            .ok_or_else(|| {
                NativeError::operation(
                    "import_iosurface: Metal could not make a texture of the IOSurface",
                )
            })?
    };
    Ok(wrap(entry, raw, desc))
}

fn wrap(
    entry: &DeviceEntry,
    raw: Retained<ProtocolObject<dyn MTLTexture>>,
    desc: &wgpu::TextureDescriptor<'_>,
) -> wgpu::Texture {
    // SAFETY: `raw` is a single-plane 2D texture made for `desc` on this device.
    let hal = unsafe {
        wgpu::hal::metal::Device::texture_from_raw(
            raw,
            desc.format,
            MTLTextureType::Type2D,
            1,
            1,
            wgpu::hal::CopyExtent {
                width: desc.size.width,
                height: desc.size.height,
                depth: 1,
            },
            None,
        )
    };
    // SAFETY: `hal` came from this device's MTLDevice and matches `desc`.
    unsafe {
        entry
            .device
            .create_texture_from_hal::<Metal>(hal, desc, wgpu::TextureUses::UNINITIALIZED)
    }
}

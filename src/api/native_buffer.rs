use std::time::Duration;

use nsh_core::{JsonValue, prelude::*};
use serde::Deserialize;
use serde_json::json;

use crate::{
    api::{
        device::DeviceEntry,
        texture::{TextureEntry, spec_usage},
    },
    bytes::Bytes,
    convert::{Extent3d, de, parse, texture_format_name},
    error::{NativeError, guard},
    pixels::{self, PixelFormat, Yuv},
    registry,
};

const WAIT: Duration = Duration::from_secs(5);

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct HandleTexture {
    #[serde(default)]
    label: String,
    #[serde(default)]
    size: Option<Extent3d>,
    #[serde(default, deserialize_with = "de::opt")]
    format: Option<wgpu::TextureFormat>,
    #[serde(default)]
    usage: Option<u32>,
}

fn pointer(handle: &str) -> Result<u64, NativeError> {
    handle
        .parse::<u64>()
        .ok()
        .filter(|p| *p != 0)
        .ok_or_else(|| NativeError::type_error(format!("'{handle}' is not a native handle")))
}

fn read_back(entry: &DeviceEntry, texture: &wgpu::Texture) -> Result<Vec<u8>, NativeError> {
    let failed = |what: String| NativeError::operation(format!("reading the texture back: {what}"));
    let size = texture.size();
    let pixel = texture
        .format()
        .block_copy_size(None)
        .filter(|_| !texture.format().is_compressed() && size.depth_or_array_layers == 1)
        .ok_or_else(|| failed(format!("{:?} has no single plane", texture.format())))?;
    let row = size.width * pixel;
    let padded = row.next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
    let buffer = entry.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("nsh-webgpu shared memory readback"),
        size: u64::from(padded) * u64::from(size.height),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = entry.device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded),
                rows_per_image: None,
            },
        },
        size,
    );
    let submission = crate::instance::submit(&entry.queue, [encoder.finish()]);
    let (send, mapped) = std::sync::mpsc::channel();
    buffer
        .slice(..)
        .map_async(wgpu::MapMode::Read, move |result| {
            let _ = send.send(result);
        });
    entry
        .device
        .poll(wgpu::PollType::Wait {
            submission_index: Some(submission),
            timeout: Some(WAIT),
        })
        .map_err(|e| failed(e.to_string()))?;
    mapped
        .recv_timeout(WAIT)
        .map_err(|e| failed(e.to_string()))?
        .map_err(|e| failed(e.to_string()))?;
    let view = buffer
        .slice(..)
        .get_mapped_range()
        .map_err(|e| failed(e.to_string()))?;
    Ok(view
        .chunks_exact(padded as usize)
        .flat_map(|line| line[..row as usize].iter().copied())
        .collect())
}

#[module]
pub struct WgpuNativeBuffer;

#[module]
impl WgpuNativeBuffer {
    pub fn frame(
        data: Bytes,
        format: String,
        width: u32,
        height: u32,
        options: JsonValue,
    ) -> Result<Bytes, String> {
        guard(|| {
            let format = PixelFormat::parse(&format)?;
            format.check(width, height, &data.0)?;
            let yuv = Yuv::from_json(&options["colorSpace"]);
            let rgba = pixels::to_rgba8(format, width, height, &data.0, yuv);
            let rotation = options["rotation"].as_f64().unwrap_or(0.0);
            if ![0.0, 90.0, 180.0, 270.0].contains(&rotation) {
                return Err(NativeError::type_error(format!(
                    "rotation {rotation} is not 0, 90, 180 or 270"
                )));
            }
            let mirrored = options["mirrored"].as_bool().unwrap_or(false);
            Ok(Bytes(
                pixels::orient(&rgba, width, height, rotation as u32, mirrored).0,
            ))
        })
    }

    pub fn supports_handles() -> bool {
        cfg!(any(target_os = "macos", target_os = "ios", windows))
    }

    pub fn read(device: u32, texture: u32) -> Result<Bytes, String> {
        guard(|| {
            let entry = DeviceEntry::get(device)?;
            let (texture, owner) =
                registry::with(texture, |t: &TextureEntry| (t.texture.clone(), t.device))?;
            if owner != entry.id {
                return Err(NativeError::operation(
                    "the texture belongs to another device",
                ));
            }
            read_back(&entry, &texture).map(Bytes)
        })
    }

    pub fn hold(handle: String) -> Result<JsonValue, String> {
        guard(|| {
            let (size, format) = platform::hold(pointer(&handle)?)?;
            Ok(json!({
                "width": size.width,
                "height": size.height,
                "pixelFormat": format.name(),
            }))
        })
    }

    pub fn retain(handle: String) -> Result<String, String> {
        guard(|| Ok(platform::retain(pointer(&handle)?)?.to_string()))
    }

    pub fn unhold(handle: String) -> Result<(), String> {
        guard(|| {
            platform::unhold(pointer(&handle)?);
            Ok(())
        })
    }

    pub fn import_handle(
        device: u32,
        handle: String,
        descriptor: JsonValue,
    ) -> Result<JsonValue, String> {
        guard(|| {
            let entry = DeviceEntry::get(device)?;
            let pointer = pointer(&handle)?;
            let asked: HandleTexture = parse("GPUTextureDescriptor", descriptor)?;
            let usage = match asked.usage {
                Some(usage) => spec_usage(&entry, usage),
                None => {
                    wgpu::TextureUsages::TEXTURE_BINDING
                        | wgpu::TextureUsages::COPY_SRC
                        | wgpu::TextureUsages::COPY_DST
                        | wgpu::TextureUsages::RENDER_ATTACHMENT
                }
            };
            let (id, size, format) = platform::import(
                device,
                pointer,
                Some(asked.label.as_str()).filter(|l| !l.is_empty()),
                asked.size.map(|s| s.0),
                asked.format,
                usage,
            )?;
            Ok(json!({
                "id": id,
                "width": size.width,
                "height": size.height,
                "format": texture_format_name(format),
                "usage": usage.bits(),
            }))
        })
    }
}

type Held = (wgpu::Extent3d, PixelFormat);

#[cfg(any(target_os = "macos", target_os = "ios", windows))]
fn descriptor<'a>(
    label: Option<&'a str>,
    size: wgpu::Extent3d,
    format: wgpu::TextureFormat,
    usage: wgpu::TextureUsages,
) -> wgpu::TextureDescriptor<'a> {
    wgpu::TextureDescriptor {
        label,
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage,
        view_formats: &[],
    }
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
mod platform {
    use std::ffi::c_void;

    use super::*;
    use crate::interop::{apple, import_iosurface};

    fn size_of(surface: &apple::Surface) -> wgpu::Extent3d {
        wgpu::Extent3d {
            width: surface.width,
            height: surface.height,
            depth_or_array_layers: 1,
        }
    }

    pub(super) fn hold(pointer: u64) -> Result<Held, NativeError> {
        // SAFETY: createNativeBufferFromPointer's caller passes a live CVPixelBufferRef or
        // IOSurfaceRef.
        let surface = unsafe { apple::retain_surface(pointer as *const c_void) }?;
        let format = match surface.format {
            wgpu::TextureFormat::Bgra8Unorm => PixelFormat::Bgra8,
            wgpu::TextureFormat::Rgba16Float => PixelFormat::Rgba16Float,
            _ => PixelFormat::Rgba8,
        };
        Ok((size_of(&surface), format))
    }

    pub(super) fn retain(pointer: u64) -> Result<u64, NativeError> {
        hold(pointer)?;
        Ok(pointer)
    }

    pub(super) fn unhold(pointer: u64) {
        // SAFETY: TSX calls this once for each successful hold() or retain() of this object.
        unsafe { apple::release_object(pointer as *const c_void) };
    }

    pub(super) fn import(
        device: u32,
        pointer: u64,
        label: Option<&str>,
        size: Option<wgpu::Extent3d>,
        format: Option<wgpu::TextureFormat>,
        usage: wgpu::TextureUsages,
    ) -> Result<(u32, wgpu::Extent3d, wgpu::TextureFormat), NativeError> {
        // SAFETY: the caller passes a live IOSurfaceRef or CVPixelBufferRef.
        let surface = unsafe { apple::surface_of(pointer as *const c_void) }?;
        let size = size.unwrap_or_else(|| size_of(&surface));
        let format = format.unwrap_or(surface.format);
        let desc = descriptor(label, size, format, usage);
        // SAFETY: the surface is live for this call, and the texture retains it.
        let id = unsafe { import_iosurface(device, surface.surface, &desc) }?;
        Ok((id, size, format))
    }
}

#[cfg(not(any(target_os = "macos", target_os = "ios")))]
mod platform {
    use super::*;

    pub(super) fn hold(_pointer: u64) -> Result<Held, NativeError> {
        Err(NativeError::unsupported(
            "createNativeBufferFromPointer needs an IOSurface or CVPixelBuffer (macOS and iOS)",
        ))
    }

    #[cfg(not(windows))]
    pub(super) fn retain(pointer: u64) -> Result<u64, NativeError> {
        Ok(pointer)
    }

    #[cfg(not(windows))]
    pub(super) fn unhold(_pointer: u64) {}

    #[cfg(windows)]
    pub(super) fn retain(pointer: u64) -> Result<u64, NativeError> {
        use windows::Win32::{
            Foundation::{DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE},
            System::Threading::GetCurrentProcess,
        };

        let mut copy = HANDLE::default();
        // SAFETY: Windows checks the handle and writes the copy to a live local.
        unsafe {
            DuplicateHandle(
                GetCurrentProcess(),
                HANDLE(pointer as usize as *mut core::ffi::c_void),
                GetCurrentProcess(),
                &mut copy,
                0,
                false,
                DUPLICATE_SAME_ACCESS,
            )
        }
        .map_err(|e| NativeError::type_error(format!("'{pointer}' is not a shared handle: {e}")))?;
        Ok(copy.0 as usize as u64)
    }

    #[cfg(windows)]
    pub(super) fn unhold(pointer: u64) {
        use windows::Win32::Foundation::{CloseHandle, HANDLE};

        // SAFETY: TSX calls this once for each handle retain() made.
        let closed = unsafe { CloseHandle(HANDLE(pointer as usize as *mut core::ffi::c_void)) };
        debug_assert!(closed.is_ok(), "{closed:?}");
    }

    #[cfg(windows)]
    pub(super) fn import(
        device: u32,
        pointer: u64,
        label: Option<&str>,
        size: Option<wgpu::Extent3d>,
        format: Option<wgpu::TextureFormat>,
        usage: wgpu::TextureUsages,
    ) -> Result<(u32, wgpu::Extent3d, wgpu::TextureFormat), NativeError> {
        let (Some(size), Some(format)) = (size, format) else {
            return Err(NativeError::type_error(
                "a shared D3D12 handle needs a descriptor with the size and format",
            ));
        };
        let desc = descriptor(label, size, format, usage);
        // SAFETY: the caller passes a live shared NT handle to a D3D12 resource.
        let id =
            unsafe { crate::interop::import_dx12_shared_handle(device, pointer as isize, &desc) }?;
        Ok((id, size, format))
    }

    #[cfg(not(windows))]
    pub(super) fn import(
        _device: u32,
        _pointer: u64,
        _label: Option<&str>,
        _size: Option<wgpu::Extent3d>,
        _format: Option<wgpu::TextureFormat>,
        _usage: wgpu::TextureUsages,
    ) -> Result<(u32, wgpu::Extent3d, wgpu::TextureFormat), NativeError> {
        Err(NativeError::unsupported(
            "importSharedTextureMemory from a native handle: a DMA-BUF or AHardwareBuffer handle alone carries no layout",
        ))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_frame_is_converted_turned_and_mirrored() {
        let pixels = Bytes(vec![0, 0, 255, 255, 0, 255, 0, 255]);
        let out = WgpuNativeBuffer::frame(pixels.clone(), "bgra8".into(), 2, 1, json!({})).unwrap();
        assert_eq!(out.0, [255, 0, 0, 255, 0, 255, 0, 255]);
        let out = WgpuNativeBuffer::frame(
            pixels.clone(),
            "bgra8".into(),
            2,
            1,
            json!({ "mirrored": true }),
        )
        .unwrap();
        assert_eq!(out.0, [0, 255, 0, 255, 255, 0, 0, 255]);
        let e = WgpuNativeBuffer::frame(pixels, "bgra8".into(), 2, 2, json!({})).unwrap_err();
        assert!(e.starts_with("TypeError:"), "{e}");
        let e = WgpuNativeBuffer::hold("0".into()).unwrap_err();
        assert!(e.starts_with("TypeError:"), "{e}");
        let e = WgpuNativeBuffer::retain("0".into()).unwrap_err();
        assert!(e.starts_with("TypeError:"), "{e}");
    }

    #[cfg(windows)]
    #[test]
    fn a_retained_shared_handle_outlives_the_one_it_was_made_from() {
        use windows::{
            Win32::{
                Foundation::{CloseHandle, HANDLE},
                System::Threading::{CreateEventW, SetEvent},
            },
            core::PCWSTR,
        };

        // SAFETY: an unnamed event with default security.
        let original =
            unsafe { CreateEventW(None, true, false, PCWSTR::null()) }.expect("an event");
        let held = WgpuNativeBuffer::retain((original.0 as usize).to_string()).unwrap();
        // SAFETY: the handle is this test's own.
        unsafe { CloseHandle(original) }.expect("closed");
        let copy = HANDLE(held.parse::<usize>().unwrap() as *mut core::ffi::c_void);
        // SAFETY: the copy is open until unhold.
        unsafe { SetEvent(copy) }.expect("the retained handle is still open");
        WgpuNativeBuffer::unhold(held).unwrap();
    }
}

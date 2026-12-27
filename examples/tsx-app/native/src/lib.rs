use nsh_core::prelude::*;
use nsh_webgpu::interop;

#[module]
pub struct Probe;

#[module]
impl Probe {
    pub fn has_pixel_buffers() -> bool {
        cfg!(any(target_os = "macos", target_os = "ios"))
    }

    pub fn pixel_buffer() -> Result<String, String> {
        pixel_buffers::create()
    }

    pub fn retain_count(handle: String) -> Result<u32, String> {
        pixel_buffers::retain_count(&handle)
    }

    pub fn release_pixel_buffer(handle: String) -> Result<(), String> {
        pixel_buffers::release(&handle)
    }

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

#[cfg(any(target_os = "macos", target_os = "ios"))]
mod pixel_buffers {
    use std::ffi::c_void;

    #[allow(non_upper_case_globals)]
    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        static kCFTypeDictionaryKeyCallBacks: u8;
        static kCFTypeDictionaryValueCallBacks: u8;
        fn CFDictionaryCreate(
            allocator: *const c_void,
            keys: *const *const c_void,
            values: *const *const c_void,
            count: isize,
            key_callbacks: *const u8,
            value_callbacks: *const u8,
        ) -> *const c_void;
        fn CFGetRetainCount(object: *const c_void) -> isize;
        fn CFRelease(object: *const c_void);
    }

    #[allow(non_upper_case_globals)]
    #[link(name = "CoreVideo", kind = "framework")]
    unsafe extern "C" {
        static kCVPixelBufferIOSurfacePropertiesKey: *const c_void;
        fn CVPixelBufferCreate(
            allocator: *const c_void,
            width: usize,
            height: usize,
            format: u32,
            attributes: *const c_void,
            out: *mut *const c_void,
        ) -> i32;
    }

    unsafe fn dictionary(entries: &[(*const c_void, *const c_void)]) -> *const c_void {
        let (keys, values): (Vec<_>, Vec<_>) = entries.iter().copied().unzip();
        // SAFETY: the arrays have `entries.len()` live CF objects, matched by the CF callbacks.
        unsafe {
            CFDictionaryCreate(
                std::ptr::null(),
                keys.as_ptr(),
                values.as_ptr(),
                entries.len() as isize,
                &raw const kCFTypeDictionaryKeyCallBacks,
                &raw const kCFTypeDictionaryValueCallBacks,
            )
        }
    }

    fn object(handle: &str) -> Result<*const c_void, String> {
        handle
            .parse::<usize>()
            .map(|p| p as *const c_void)
            .map_err(|e| e.to_string())
    }

    pub(super) fn create() -> Result<String, String> {
        let mut buffer = std::ptr::null();
        // SAFETY: the dictionaries and the key are live, and `buffer` receives a new object.
        let status = unsafe {
            let surface = dictionary(&[]);
            let attributes = dictionary(&[(kCVPixelBufferIOSurfacePropertiesKey, surface)]);
            let status = CVPixelBufferCreate(
                std::ptr::null(),
                4,
                4,
                u32::from_be_bytes(*b"BGRA"),
                attributes,
                &mut buffer,
            );
            CFRelease(attributes);
            CFRelease(surface);
            status
        };
        if status != 0 {
            return Err(format!("CVPixelBufferCreate failed with {status}"));
        }
        Ok((buffer as usize).to_string())
    }

    pub(super) fn retain_count(handle: &str) -> Result<u32, String> {
        // SAFETY: the test asks only while it still owns its reference.
        Ok(unsafe { CFGetRetainCount(object(handle)?) } as u32)
    }

    pub(super) fn release(handle: &str) -> Result<(), String> {
        // SAFETY: the test drops the one reference create() gave it, once.
        unsafe { CFRelease(object(handle)?) };
        Ok(())
    }
}

#[cfg(not(any(target_os = "macos", target_os = "ios")))]
mod pixel_buffers {
    const NONE: &str = "pixel buffers exist on macOS and iOS only";

    pub(super) fn create() -> Result<String, String> {
        Err(NONE.to_owned())
    }

    pub(super) fn retain_count(_handle: &str) -> Result<u32, String> {
        Err(NONE.to_owned())
    }

    pub(super) fn release(_handle: &str) -> Result<(), String> {
        Err(NONE.to_owned())
    }
}

#[native_module("headless/native")]
fn native(registry: &mut Registry) {
    registry.module::<Probe>();
}

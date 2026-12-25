use core::ffi::{CStr, c_char, c_void};

use objc2::{
    msg_send,
    runtime::{AnyObject, NSObjectProtocol},
    sel,
};
use objc2_core_foundation::{CGFloat, CGSize};
use objc2_core_graphics::{
    CGColorSpace, kCGColorSpaceExtendedDisplayP3, kCGColorSpaceExtendedSRGB,
};
use objc2_quartz_core::CAMetalLayer;
use serde_json::Value as JsonValue;

use crate::{api::canvas_context, surface::views};

pub const COMPONENT: &str = "webgpu.canvas";

#[derive(Debug, Default)]
pub(crate) struct CanvasProps {
    pub(crate) context_id: Option<u32>,
    pub(crate) display_p3: bool,
    pub(crate) extended: bool,
}

impl CanvasProps {
    pub(crate) fn set(&mut self, name: &str, value: Option<&JsonValue>) -> bool {
        match name {
            "contextId" => {
                let id = value
                    .and_then(JsonValue::as_u64)
                    .and_then(|v| u32::try_from(v).ok());
                if self.context_id.is_none() && id.is_some() {
                    self.context_id = id;
                    return true;
                }
                false
            }
            "appleDisplayP3" => {
                self.display_p3 = value.and_then(JsonValue::as_bool).unwrap_or(false);
                false
            }
            "appleExtendedDynamicRange" => {
                self.extended = value.and_then(JsonValue::as_bool).unwrap_or(false);
                false
            }
            _ => false,
        }
    }
}

const RTLD_DEFAULT: *mut c_void = -2isize as *mut c_void;

// why: strong extern statics fail dyld on macOS < 15 and iOS < 18, so resolve them via dlsym.
unsafe extern "C" {
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
}

fn lookup_ca_string(symbol: &CStr) -> Option<&'static AnyObject> {
    // SAFETY: symbol is NUL-terminated and QuartzCore exports immutable NSString* globals.
    unsafe {
        let slot = dlsym(RTLD_DEFAULT, symbol.as_ptr()).cast::<*const AnyObject>();
        if slot.is_null() {
            return None;
        }
        (*slot).as_ref()
    }
}

pub(crate) fn tag_colorspace(layer: &CAMetalLayer, display_p3: bool, extended: bool) {
    // SAFETY: the extern statics are CoreGraphics' constant names.
    let name = unsafe {
        if display_p3 {
            kCGColorSpaceExtendedDisplayP3
        } else {
            kCGColorSpaceExtendedSRGB
        }
    };
    let space = CGColorSpace::with_name(Some(name));
    layer.setColorspace(space.as_deref());
    if layer.respondsToSelector(sel!(setWantsExtendedDynamicRangeContent:)) {
        layer.setWantsExtendedDynamicRangeContent(extended);
    }
    // why: wantsExtendedDynamicRangeContent = NO still clamps to display headroom while another layer shows EDR.
    if layer.respondsToSelector(sel!(setToneMapMode:)) {
        let symbol = if extended {
            c"CAToneMapModeNever"
        } else {
            c"CAToneMapModeIfSupported"
        };
        if let Some(mode) = lookup_ca_string(symbol) {
            // SAFETY: guarded by respondsToSelector: with CALayer's NSString argument type.
            let _: () = unsafe { msg_send![layer, setToneMapMode: mode] };
        }
    }
    if layer.respondsToSelector(sel!(setPreferredDynamicRange:)) {
        let symbol = if extended {
            c"CADynamicRangeHigh"
        } else {
            c"CADynamicRangeStandard"
        };
        if let Some(range) = lookup_ca_string(symbol) {
            // SAFETY: guarded by respondsToSelector: with CALayer's NSString argument type.
            let _: () = unsafe { msg_send![layer, setPreferredDynamicRange: range] };
        }
    }
    // why: preferredDynamicRange lights EDR only above contentsHeadroom 1.0; 16.0 exceeds display headroom.
    if layer.respondsToSelector(sel!(setContentsHeadroom:)) {
        let headroom: CGFloat = if extended { 16.0 } else { 1.0 };
        // SAFETY: guarded by respondsToSelector: with CALayer's CGFloat argument type.
        let _: () = unsafe { msg_send![layer, setContentsHeadroom: headroom] };
    }
}

pub(crate) fn attach(context_id: u32, layer: &CAMetalLayer, width: f64, height: f64, scale: f64) {
    layer.setContentsScale(scale);
    let pointer = std::ptr::from_ref(layer) as *mut core::ffi::c_void;
    // SAFETY: `layer` is a live CAMetalLayer; wgpu retains it for as long as
    let surface = unsafe {
        crate::instance::instance()
            .create_surface_unsafe(wgpu::SurfaceTargetUnsafe::CoreAnimationLayer(pointer))
    };
    let surface = match surface {
        Ok(surface) => surface,
        Err(error) => {
            eprintln!("nsh-webgpu: canvas {context_id}: no surface for its layer: {error}");
            return;
        }
    };
    let (w, h) = pixels(width, height, scale);
    views::attach(context_id, surface, w, h);
    canvas_context::set_native(context_id, pointer as usize, width, height, scale);
    canvas_context::surface_attached(context_id);
}

pub(crate) fn resize(context_id: u32, layer: &CAMetalLayer, width: f64, height: f64, scale: f64) {
    layer.setContentsScale(scale);
    let (w, h) = pixels(width, height, scale);
    views::resize(context_id, w, h);
    let pointer = std::ptr::from_ref(layer) as usize;
    canvas_context::set_native(context_id, pointer, width, height, scale);
}

pub(crate) fn detach(context_id: u32) {
    canvas_context::view_gone(context_id);
}

fn pixels(width: f64, height: f64, scale: f64) -> (u32, u32) {
    let size = CGSize::new(width * scale, height * scale);
    (
        size.width.round().max(0.0) as u32,
        size.height.round().max(0.0) as u32,
    )
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use objc2::rc::Retained;

    use super::*;

    #[test]
    fn tag_colorspace_sets_edr_and_sdr_properties() {
        let layer = CAMetalLayer::new();

        for (extended, tone_sym, range_sym, expected_headroom) in [
            (true, c"CAToneMapModeNever", c"CADynamicRangeHigh", 16.0),
            (
                false,
                c"CAToneMapModeIfSupported",
                c"CADynamicRangeStandard",
                1.0,
            ),
        ] {
            tag_colorspace(&layer, false, extended);
            assert_eq!(layer.wantsExtendedDynamicRangeContent(), extended);

            if layer.respondsToSelector(sel!(setToneMapMode:)) {
                let expected = lookup_ca_string(tone_sym).expect("tone map mode constant");
                // SAFETY: guarded by respondsToSelector: and matches CALayer.toneMapMode.
                let actual: Option<Retained<AnyObject>> =
                    unsafe { msg_send![&*layer, toneMapMode] };
                let actual = actual.expect("toneMapMode");
                // SAFETY: NSString implements isEqual: for AnyObject.
                let equal: bool = unsafe { msg_send![&*actual, isEqual: expected] };
                assert!(equal, "toneMapMode mismatch for extended={extended}");
            }

            if layer.respondsToSelector(sel!(setPreferredDynamicRange:)) {
                let expected = lookup_ca_string(range_sym).expect("dynamic range constant");
                // SAFETY: guarded by respondsToSelector: and matches CALayer.preferredDynamicRange.
                let actual: Option<Retained<AnyObject>> =
                    unsafe { msg_send![&*layer, preferredDynamicRange] };
                let actual = actual.expect("preferredDynamicRange");
                // SAFETY: NSString implements isEqual: for AnyObject.
                let equal: bool = unsafe { msg_send![&*actual, isEqual: expected] };
                assert!(
                    equal,
                    "preferredDynamicRange mismatch for extended={extended}"
                );
            }

            if layer.respondsToSelector(sel!(setContentsHeadroom:)) {
                // SAFETY: guarded by respondsToSelector: and matches CALayer.contentsHeadroom.
                let actual: CGFloat = unsafe { msg_send![&*layer, contentsHeadroom] };
                assert_eq!(actual, expected_headroom);
            }
        }
    }
}

use core::ffi::{CStr, c_char, c_void};
use std::{cell::OnceCell, sync::OnceLock};

use objc2::{
    msg_send,
    runtime::{AnyObject, NSObjectProtocol},
    sel,
};
use objc2_core_foundation::{CFRetained, CGFloat, CGSize};
use objc2_core_graphics::{
    CGColorSpace, kCGColorSpaceExtendedDisplayP3, kCGColorSpaceExtendedSRGB,
};
use objc2_quartz_core::CAMetalLayer;
use serde_json::Value as JsonValue;

use crate::{api::canvas_context, surface::views};

pub const COMPONENT: &str = "webgpu.canvas";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PropChange {
    None,
    Attach(u32),
    Retag,
}

#[derive(Debug, Default)]
pub(crate) struct CanvasProps {
    pub(crate) context_id: Option<u32>,
    pub(crate) display_p3: bool,
    pub(crate) extended: bool,
}

impl CanvasProps {
    pub(crate) fn set(&mut self, name: &str, value: Option<&JsonValue>) -> PropChange {
        match name {
            "contextId" => {
                let id = value
                    .and_then(JsonValue::as_u64)
                    .and_then(|v| u32::try_from(v).ok());
                match (self.context_id, id) {
                    (None, Some(id)) => {
                        self.context_id = Some(id);
                        PropChange::Attach(id)
                    }
                    _ => PropChange::None,
                }
            }
            "appleDisplayP3" => {
                let next = value.and_then(JsonValue::as_bool).unwrap_or(false);
                if self.display_p3 == next {
                    return PropChange::None;
                }
                self.display_p3 = next;
                PropChange::Retag
            }
            "appleExtendedDynamicRange" => {
                let next = value.and_then(JsonValue::as_bool).unwrap_or(false);
                if self.extended == next {
                    return PropChange::None;
                }
                self.extended = next;
                PropChange::Retag
            }
            _ => PropChange::None,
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

struct CaLayerSupport {
    wants_edr: bool,
    tone_map_mode: bool,
    preferred_dynamic_range: bool,
    contents_headroom: bool,
    tone_map_never: Option<usize>,
    tone_map_if_supported: Option<usize>,
    dynamic_range_high: Option<usize>,
    dynamic_range_standard: Option<usize>,
}

impl CaLayerSupport {
    fn get(layer: &CAMetalLayer) -> &'static Self {
        static SUPPORT: OnceLock<CaLayerSupport> = OnceLock::new();
        SUPPORT.get_or_init(|| Self {
            wants_edr: layer.respondsToSelector(sel!(setWantsExtendedDynamicRangeContent:)),
            tone_map_mode: layer.respondsToSelector(sel!(setToneMapMode:)),
            preferred_dynamic_range: layer.respondsToSelector(sel!(setPreferredDynamicRange:)),
            contents_headroom: layer.respondsToSelector(sel!(setContentsHeadroom:)),
            tone_map_never: lookup_ca_string(c"CAToneMapModeNever").map(object_addr),
            tone_map_if_supported: lookup_ca_string(c"CAToneMapModeIfSupported").map(object_addr),
            dynamic_range_high: lookup_ca_string(c"CADynamicRangeHigh").map(object_addr),
            dynamic_range_standard: lookup_ca_string(c"CADynamicRangeStandard").map(object_addr),
        })
    }
}

fn object_addr(obj: &'static AnyObject) -> usize {
    std::ptr::from_ref(obj) as usize
}

fn ca_string(addr: Option<usize>) -> Option<&'static AnyObject> {
    // SAFETY: addr comes from lookup_ca_string, whose QuartzCore NSString* globals live for the process.
    addr.map(|ptr| unsafe { &*(ptr as *const AnyObject) })
}

fn set_colorspace(layer: &CAMetalLayer, display_p3: bool) {
    thread_local! {
        static EXTENDED_DISPLAY_P3: OnceCell<Option<CFRetained<CGColorSpace>>> =
            const { OnceCell::new() };
        static EXTENDED_SRGB: OnceCell<Option<CFRetained<CGColorSpace>>> =
            const { OnceCell::new() };
    }
    let key = if display_p3 {
        &EXTENDED_DISPLAY_P3
    } else {
        &EXTENDED_SRGB
    };
    key.with(|cell| {
        let space = cell.get_or_init(|| {
            // SAFETY: the extern statics are CoreGraphics' constant names.
            let name = unsafe {
                if display_p3 {
                    kCGColorSpaceExtendedDisplayP3
                } else {
                    kCGColorSpaceExtendedSRGB
                }
            };
            CGColorSpace::with_name(Some(name))
        });
        layer.setColorspace(space.as_deref());
    });
}

pub(crate) fn tag_colorspace(layer: &CAMetalLayer, display_p3: bool, extended: bool) {
    set_colorspace(layer, display_p3);
    let support = CaLayerSupport::get(layer);
    if support.wants_edr {
        layer.setWantsExtendedDynamicRangeContent(extended);
    }
    // why: wantsExtendedDynamicRangeContent = NO still clamps to display headroom while another layer shows EDR.
    if support.tone_map_mode {
        let mode = ca_string(if extended {
            support.tone_map_never
        } else {
            support.tone_map_if_supported
        });
        if let Some(mode) = mode {
            // SAFETY: guarded by respondsToSelector: with CALayer's NSString argument type.
            let _: () = unsafe { msg_send![layer, setToneMapMode: mode] };
        }
    }
    if support.preferred_dynamic_range {
        let range = ca_string(if extended {
            support.dynamic_range_high
        } else {
            support.dynamic_range_standard
        });
        if let Some(range) = range {
            // SAFETY: guarded by respondsToSelector: with CALayer's NSString argument type.
            let _: () = unsafe { msg_send![layer, setPreferredDynamicRange: range] };
        }
    }
    // why: preferredDynamicRange lights EDR only above contentsHeadroom 1.0; 16.0 exceeds display headroom.
    if support.contents_headroom {
        let headroom: CGFloat = if extended { 16.0 } else { 1.0 };
        // SAFETY: guarded by respondsToSelector: with CALayer's CGFloat argument type.
        let _: () = unsafe { msg_send![layer, setContentsHeadroom: headroom] };
    }
}

pub(crate) fn attach(context_id: u32, layer: &CAMetalLayer, width: f64, height: f64, scale: f64) {
    layer.setContentsScale(scale);
    let pointer = std::ptr::from_ref(layer) as *mut core::ffi::c_void;
    // SAFETY: `layer` is a live CAMetalLayer; wgpu retains it for as long as the surface lives.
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
    if layer.contentsScale() != scale {
        layer.setContentsScale(scale);
    }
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
    use serde_json::json;

    use super::*;

    #[test]
    fn canvas_props_reports_attach_and_real_retag_changes() {
        let mut props = CanvasProps::default();

        assert_eq!(props.set("unknown", Some(&json!(true))), PropChange::None);
        assert_eq!(
            props.set("appleDisplayP3", Some(&json!(false))),
            PropChange::None
        );
        assert_eq!(props.set("appleDisplayP3", None), PropChange::None);
        assert_eq!(
            props.set("appleExtendedDynamicRange", Some(&json!(false))),
            PropChange::None
        );
        assert_eq!(
            props.set("appleExtendedDynamicRange", None),
            PropChange::None
        );

        assert_eq!(
            props.set("contextId", Some(&json!("bad"))),
            PropChange::None
        );
        assert_eq!(props.set("contextId", Some(&json!(-1))), PropChange::None);
        assert_eq!(
            props.set("contextId", Some(&json!(u64::from(u32::MAX) + 1))),
            PropChange::None
        );
        assert_eq!(props.set("contextId", None), PropChange::None);

        assert_eq!(
            props.set("contextId", Some(&json!(7))),
            PropChange::Attach(7)
        );
        assert_eq!(props.context_id, Some(7));
        assert_eq!(props.set("contextId", Some(&json!(7))), PropChange::None);
        assert_eq!(props.set("contextId", Some(&json!(8))), PropChange::None);
        assert_eq!(props.set("contextId", None), PropChange::None);
        assert_eq!(props.context_id, Some(7));

        assert_eq!(
            props.set("appleDisplayP3", Some(&json!(true))),
            PropChange::Retag
        );
        assert!(props.display_p3);
        assert_eq!(
            props.set("appleDisplayP3", Some(&json!(true))),
            PropChange::None
        );
        assert_eq!(props.set("appleDisplayP3", None), PropChange::Retag);
        assert!(!props.display_p3);

        assert_eq!(
            props.set("appleExtendedDynamicRange", Some(&json!(true))),
            PropChange::Retag
        );
        assert!(props.extended);
        assert_eq!(
            props.set("appleExtendedDynamicRange", Some(&json!(true))),
            PropChange::None
        );
        assert_eq!(
            props.set("appleExtendedDynamicRange", Some(&json!(false))),
            PropChange::Retag
        );
        assert!(!props.extended);
    }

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

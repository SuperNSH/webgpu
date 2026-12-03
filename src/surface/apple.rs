use objc2_core_foundation::CGSize;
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
    layer.setWantsExtendedDynamicRangeContent(extended);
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

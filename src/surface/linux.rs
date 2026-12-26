use std::{cell::RefCell, rc::Rc, sync::Arc};

use nsh_core::{JsonValue, prelude::*};
use nsh_platform_linux::{
    ComponentContext, Components, NativeComponent,
    gtk4::{self as gtk, gdk, glib, prelude::*},
};
use parking_lot::Mutex;
use rustc_hash::{FxBuildHasher, FxHashMap};

use super::offscreen::{self, Frame};
use crate::api::canvas_context;

pub const COMPONENT: &str = "webgpu.canvas";

struct Coalescer<T> {
    frame: Option<T>,
    scheduled: bool,
}

impl<T> Default for Coalescer<T> {
    fn default() -> Self {
        Self {
            frame: None,
            scheduled: false,
        }
    }
}

impl<T> Coalescer<T> {
    fn replace(&mut self, frame: T) -> (Option<T>, bool) {
        let stale = self.frame.replace(frame);
        let should_schedule = !std::mem::replace(&mut self.scheduled, true);
        (stale, should_schedule)
    }

    fn take(&mut self) -> Option<T> {
        self.scheduled = false;
        self.frame.take()
    }
}

static PENDING: Mutex<FxHashMap<u32, Coalescer<Frame>>> =
    Mutex::new(FxHashMap::with_hasher(FxBuildHasher));

thread_local! {
    static PICTURES: RefCell<FxHashMap<u32, gtk::Picture>> =
        const { RefCell::new(FxHashMap::with_hasher(FxBuildHasher)) };
}

#[native_components(linux)]
fn components(components: &Components) {
    components.register(
        COMPONENT,
        Rc::new(|context: ComponentContext| -> Box<dyn NativeComponent> {
            Box::new(Canvas::new(context))
        }),
    );
}

struct Canvas {
    picture: gtk::Picture,
    context_id: Rc<RefCell<u32>>,
    tick: Option<gtk::TickCallbackId>,
    _context: ComponentContext,
}

impl Canvas {
    fn new(context: ComponentContext) -> Self {
        let picture = gtk::Picture::new();
        picture.set_content_fit(gtk::ContentFit::Fill);
        picture.set_can_shrink(true);
        picture.set_hexpand(true);
        picture.set_vexpand(true);
        let context_id = Rc::new(RefCell::new(0_u32));
        let id = Rc::clone(&context_id);
        let last = RefCell::new((0_i32, 0_i32, 0_i32));
        let tick = picture.add_tick_callback(move |widget, _clock| {
            let key = (widget.width(), widget.height(), widget.scale_factor());
            let id = *id.borrow();
            if id != 0 && *last.borrow() != key {
                *last.borrow_mut() = key;
                let size = pixel_size(widget.upcast_ref());
                offscreen::resize(id, size.0, size.1);
                report(id, widget.upcast_ref());
            }
            glib::ControlFlow::Continue
        });
        Self {
            picture,
            context_id,
            tick: Some(tick),
            _context: context,
        }
    }

    fn show(&self, id: u32) {
        PICTURES.with(|p| p.borrow_mut().insert(id, self.picture.clone()));
        let (width, height) = pixel_size(self.picture.upcast_ref());
        offscreen::show(id, Arc::new(move |frame| post(id, frame)), width, height);
        report(id, self.picture.upcast_ref());
    }

    fn hide(id: u32) {
        offscreen::hide(id);
        let stale = PENDING.lock().remove(&id);
        drop(stale);
        canvas_context::view_gone(id);
        PICTURES.with(|p| p.borrow_mut().remove(&id));
    }
}

impl NativeComponent for Canvas {
    fn widget(&self) -> gtk::Widget {
        self.picture.clone().upcast()
    }

    fn set_prop(&mut self, name: &str, value: Option<&JsonValue>) {
        if name != "contextId" {
            return;
        }
        let id = value
            .and_then(JsonValue::as_u64)
            .and_then(|v| u32::try_from(v).ok())
            .unwrap_or(0);
        let old = self.context_id.replace(id);
        if old == id {
            return;
        }
        if old != 0 {
            Self::hide(old);
        }
        if id != 0 {
            self.show(id);
        }
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        if let Some(tick) = self.tick.take() {
            tick.remove();
        }
        let id = self.context_id.replace(0);
        if id != 0 {
            Self::hide(id);
        }
    }
}

fn report(id: u32, widget: &gtk::Widget) {
    canvas_context::set_native(
        id,
        0,
        f64::from(widget.width()),
        f64::from(widget.height()),
        f64::from(widget.scale_factor().max(1)),
    );
}

fn pixel_size(widget: &gtk::Widget) -> (u32, u32) {
    let scale = widget.scale_factor().max(1);
    (
        u32::try_from(widget.width() * scale).unwrap_or(0).max(1),
        u32::try_from(widget.height() * scale).unwrap_or(0).max(1),
    )
}

fn post(id: u32, frame: Frame) {
    let (stale, schedule) = {
        let mut pending = PENDING.lock();
        pending.entry(id).or_default().replace(frame)
    };
    drop(stale);
    if !schedule {
        return;
    }
    glib::MainContext::default().invoke(move || {
        let Some(frame) = PENDING.lock().get_mut(&id).and_then(Coalescer::take) else {
            return;
        };
        let Some(picture) = PICTURES.with(|p| p.borrow().get(&id).cloned()) else {
            return;
        };
        if let Some(texture) = texture(frame) {
            picture.set_paintable(Some(&texture));
        }
    });
}

fn texture(frame: Frame) -> Option<gdk::MemoryTexture> {
    use wgpu::TextureFormat as F;
    let (format, bpp) = match frame.format {
        F::Rgba8Unorm | F::Rgba8UnormSrgb if frame.opaque => (gdk::MemoryFormat::R8g8b8x8, 4),
        F::Bgra8Unorm | F::Bgra8UnormSrgb if frame.opaque => (gdk::MemoryFormat::B8g8r8x8, 4),
        F::Rgba8Unorm | F::Rgba8UnormSrgb => (gdk::MemoryFormat::R8g8b8a8Premultiplied, 4),
        F::Bgra8Unorm | F::Bgra8UnormSrgb => (gdk::MemoryFormat::B8g8r8a8Premultiplied, 4),
        F::Rgba16Float => (gdk::MemoryFormat::R16g16b16a16FloatPremultiplied, 8),
        F::Rgba32Float => (gdk::MemoryFormat::R32g32b32a32FloatPremultiplied, 16),
        other => {
            log::warn!("webgpu.canvas: cannot show a {other:?} canvas on Linux");
            return None;
        }
    };
    let min_row = frame.width as usize * bpp;
    if frame.stride < min_row || frame.data.len() < frame.stride * frame.height as usize {
        log::warn!(
            "webgpu.canvas: invalid frame buffer ({}x{}, stride {}, {} bytes)",
            frame.width,
            frame.height,
            frame.stride,
            frame.data.len()
        );
        return None;
    }
    let bytes = glib::Bytes::from_owned(frame.data);
    Some(gdk::MemoryTexture::new(
        frame.width as i32,
        frame.height as i32,
        format,
        &bytes,
        frame.stride,
    ))
}

#[cfg(test)]
mod tests {
    use super::Coalescer;

    #[test]
    fn coalescer_keeps_latest_and_schedules_once_until_taken() {
        let mut coalescer = Coalescer::default();
        assert_eq!(coalescer.replace(1), (None, true));
        assert_eq!(coalescer.replace(2), (Some(1), false));
        assert_eq!(coalescer.replace(3), (Some(2), false));
        assert_eq!(coalescer.take(), Some(3));
        assert_eq!(coalescer.take(), None);
        assert_eq!(coalescer.replace(4), (None, true));
    }
}

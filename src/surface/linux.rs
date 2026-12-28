use std::{
    cell::RefCell,
    ffi::{CStr, c_char, c_int, c_uint, c_void},
    os::fd::AsRawFd,
    rc::Rc,
    sync::{Arc, OnceLock},
};

use nsh_core::{JsonValue, prelude::*};
use nsh_platform_linux::{
    ComponentContext, Components, NativeComponent,
    gtk4::{
        self as gtk, gdk, glib,
        glib::translate::{Stash, ToGlibPtr, from_glib_full},
        prelude::*,
    },
};
use parking_lot::Mutex;
use rustc_hash::{FxBuildHasher, FxHashMap};

use super::offscreen::{self, DmabufDelivery, DmabufLease, Frame};
use crate::api::canvas_context;

pub const COMPONENT: &str = "webgpu.canvas";

type SetUint = unsafe extern "C" fn(*mut c_void, c_uint);
type SetInt = unsafe extern "C" fn(*mut c_void, c_int);
type SetPointer = unsafe extern "C" fn(*mut c_void, *mut c_void);

// why: these arrived in GTK 4.16, and linking them would refuse to start on 4.14.
struct ColorApi {
    display_p3: usize,
    builder_new: unsafe extern "C" fn() -> *mut c_void,
    set_bytes: SetPointer,
    set_width: SetInt,
    set_height: SetInt,
    set_format: SetInt,
    set_stride: unsafe extern "C" fn(*mut c_void, usize),
    set_color_state: SetPointer,
    build: unsafe extern "C" fn(*mut c_void) -> *mut gdk::ffi::GdkTexture,
    dmabuf_set_color_state: SetPointer,
}

unsafe extern "C" {
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
}

fn symbol(name: &CStr) -> Option<*mut c_void> {
    // SAFETY: a null handle is RTLD_DEFAULT on Linux, and `name` is a C string.
    let found = unsafe { dlsym(std::ptr::null_mut(), name.as_ptr()) };
    (!found.is_null()).then_some(found)
}

macro_rules! load {
    ($name:literal as $kind:ty) => {
        // SAFETY: GTK declares this symbol with the signature `$kind`.
        unsafe { std::mem::transmute::<*mut c_void, $kind>(symbol($name)?) }
    };
}

fn load_color_api() -> Option<ColorApi> {
    let params_new = load!(c"gdk_cicp_params_new" as unsafe extern "C" fn() -> *mut c_void);
    let primaries = load!(c"gdk_cicp_params_set_color_primaries" as SetUint);
    let transfer = load!(c"gdk_cicp_params_set_transfer_function" as SetUint);
    let matrix = load!(c"gdk_cicp_params_set_matrix_coefficients" as SetUint);
    let range = load!(c"gdk_cicp_params_set_range" as SetInt);
    let build_state = load!(
        c"gdk_cicp_params_build_color_state"
            as unsafe extern "C" fn(*mut c_void, *mut *mut c_void) -> *mut c_void
    );
    // SAFETY: the setters take the new object and plain CICP code points (P3, sRGB, RGB, full).
    let display_p3 = unsafe {
        let params = params_new();
        primaries(params, 12);
        transfer(params, 13);
        matrix(params, 0);
        range(params, 1);
        let state = build_state(params, std::ptr::null_mut());
        glib::gobject_ffi::g_object_unref(params.cast());
        state
    };
    if display_p3.is_null() {
        return None;
    }
    Some(ColorApi {
        display_p3: display_p3 as usize,
        builder_new: load!(
            c"gdk_memory_texture_builder_new" as unsafe extern "C" fn() -> *mut c_void
        ),
        set_bytes: load!(c"gdk_memory_texture_builder_set_bytes" as SetPointer),
        set_width: load!(c"gdk_memory_texture_builder_set_width" as SetInt),
        set_height: load!(c"gdk_memory_texture_builder_set_height" as SetInt),
        set_format: load!(c"gdk_memory_texture_builder_set_format" as SetInt),
        set_stride: load!(
            c"gdk_memory_texture_builder_set_stride" as unsafe extern "C" fn(*mut c_void, usize)
        ),
        set_color_state: load!(c"gdk_memory_texture_builder_set_color_state" as SetPointer),
        build: load!(
            c"gdk_memory_texture_builder_build"
                as unsafe extern "C" fn(*mut c_void) -> *mut gdk::ffi::GdkTexture
        ),
        dmabuf_set_color_state: load!(c"gdk_dmabuf_texture_builder_set_color_state" as SetPointer),
    })
}

fn color_api() -> Option<&'static ColorApi> {
    static API: OnceLock<Option<ColorApi>> = OnceLock::new();
    API.get_or_init(load_color_api).as_ref()
}

pub(crate) fn tags_color() -> bool {
    color_api().is_some()
}

fn display_p3_texture(
    api: &ColorApi,
    (width, height): (i32, i32),
    format: gdk::MemoryFormat,
    bytes: &glib::Bytes,
    stride: usize,
) -> gdk::Texture {
    use glib::translate::IntoGlib;

    let bytes: Stash<'_, *const glib::ffi::GBytes, glib::Bytes> = bytes.to_glib_none();
    // SAFETY: the builder gets a live GBytes holding `stride * height` bytes, checked by the caller,
    // and the color state that is kept for the process's life.
    unsafe {
        let builder = (api.builder_new)();
        (api.set_bytes)(builder, bytes.0.cast_mut().cast());
        (api.set_width)(builder, width);
        (api.set_height)(builder, height);
        (api.set_format)(builder, format.into_glib());
        (api.set_stride)(builder, stride);
        (api.set_color_state)(builder, api.display_p3 as *mut c_void);
        let texture = (api.build)(builder);
        glib::gobject_ffi::g_object_unref(builder.cast());
        from_glib_full(texture)
    }
}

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

enum PendingTexture {
    Memory(Frame),
    Dmabuf(DmabufDelivery),
}

struct DisplayCache {
    display: glib::WeakRef<gdk::Display>,
    formats: Arc<[(u32, u64)]>,
    contexts: Vec<u32>,
    handler: Option<glib::SignalHandlerId>,
}

static PENDING: Mutex<FxHashMap<u32, Coalescer<PendingTexture>>> =
    Mutex::new(FxHashMap::with_hasher(FxBuildHasher));

thread_local! {
    static PICTURES: RefCell<FxHashMap<u32, gtk::Picture>> =
        const { RefCell::new(FxHashMap::with_hasher(FxBuildHasher)) };
    static DISPLAY_FORMATS: RefCell<FxHashMap<usize, DisplayCache>> =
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
    root: gtk::Overlay,
    picture: gtk::Picture,
    context_id: Rc<RefCell<u32>>,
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
        let probe = gtk::DrawingArea::new();
        probe.set_can_target(false);
        let id = Rc::clone(&context_id);
        probe.connect_resize(move |area, _, _| follow_size(*id.borrow(), area.upcast_ref()));
        let id = Rc::clone(&context_id);
        picture.connect_scale_factor_notify(move |widget| {
            follow_size(*id.borrow(), widget.upcast_ref())
        });
        let root = gtk::Overlay::new();
        root.set_child(Some(&picture));
        root.add_overlay(&probe);
        root.set_hexpand(true);
        root.set_vexpand(true);
        Self {
            root,
            picture,
            context_id,
            _context: context,
        }
    }

    fn show(&self, id: u32) {
        PICTURES.with(|p| p.borrow_mut().insert(id, self.picture.clone()));
        let display = self.picture.display();
        let formats = register_display(id, &display);
        let (width, height) = pixel_size(self.picture.upcast_ref());
        offscreen::show_with_dmabuf(
            id,
            Arc::new(move |frame| post_pending(id, PendingTexture::Memory(frame))),
            Arc::new(move |delivery| post_pending(id, PendingTexture::Dmabuf(delivery))),
            formats,
            width,
            height,
        );
        report(id, self.picture.upcast_ref());
        canvas_context::offscreen_shown(id);
    }

    fn hide(id: u32) {
        offscreen::hide(id);
        let stale = PENDING.lock().remove(&id);
        drop(stale);
        unregister_display(id);
        canvas_context::view_gone(id);
        PICTURES.with(|p| p.borrow_mut().remove(&id));
    }
}

impl NativeComponent for Canvas {
    fn widget(&self) -> gtk::Widget {
        self.root.clone().upcast()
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
        let id = self.context_id.replace(0);
        if id != 0 {
            Self::hide(id);
        }
    }
}

fn follow_size(id: u32, widget: &gtk::Widget) {
    if id == 0 {
        return;
    }
    let (width, height) = pixel_size(widget);
    offscreen::resize(id, width, height);
    report(id, widget);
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

fn read_dmabuf_formats(display: &gdk::Display) -> Arc<[(u32, u64)]> {
    let formats = display.dmabuf_formats();
    let count = formats.n_formats();
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        out.push(formats.format(i));
    }
    Arc::from(out)
}

fn register_display(id: u32, display: &gdk::Display) -> Arc<[(u32, u64)]> {
    unregister_display(id);
    let key = display.as_ptr() as usize;
    let existing = DISPLAY_FORMATS.with(|cache| {
        let mut map = cache.borrow_mut();
        let entry = map.get_mut(&key)?;
        if !entry.contexts.contains(&id) {
            entry.contexts.push(id);
        }
        Some(Arc::clone(&entry.formats))
    });
    if let Some(formats) = existing {
        return formats;
    }
    let formats = read_dmabuf_formats(display);
    let handler = display.connect_dmabuf_formats_notify(move |display| {
        let updated = read_dmabuf_formats(display);
        let contexts = DISPLAY_FORMATS.with(|cache| {
            let mut map = cache.borrow_mut();
            let Some(entry) = map.get_mut(&key) else {
                return Vec::new();
            };
            entry.formats = Arc::clone(&updated);
            entry.contexts.clone()
        });
        for context in contexts {
            offscreen::set_dmabuf_formats(context, Arc::clone(&updated));
        }
    });
    DISPLAY_FORMATS.with(|cache| {
        cache.borrow_mut().insert(
            key,
            DisplayCache {
                display: display.downgrade(),
                formats: Arc::clone(&formats),
                contexts: vec![id],
                handler: Some(handler),
            },
        );
    });
    formats
}

fn unregister_display(id: u32) {
    let removed = DISPLAY_FORMATS.with(|cache| {
        let mut map = cache.borrow_mut();
        let key = map.iter_mut().find_map(|(&key, entry)| {
            let pos = entry.contexts.iter().position(|&c| c == id)?;
            entry.contexts.swap_remove(pos);
            entry.contexts.is_empty().then_some(key)
        });
        key.and_then(|key| map.remove(&key))
    });
    if let Some(mut entry) = removed
        && let Some(handler) = entry.handler.take()
        && let Some(display) = entry.display.upgrade()
    {
        display.disconnect(handler);
    }
}

fn post_pending(id: u32, pending: PendingTexture) {
    let (stale, schedule) = {
        let mut map = PENDING.lock();
        map.entry(id).or_default().replace(pending)
    };
    drop(stale);
    if !schedule {
        return;
    }
    glib::MainContext::default().invoke(move || {
        let Some(pending) = PENDING.lock().get_mut(&id).and_then(Coalescer::take) else {
            return;
        };
        let Some(picture) = PICTURES.with(|p| p.borrow().get(&id).cloned()) else {
            return;
        };
        match pending {
            PendingTexture::Memory(frame) => {
                if let Some(tex) = texture(frame, canvas_context::wants_display_p3(id)) {
                    picture.set_paintable(Some(&tex));
                }
            }
            PendingTexture::Dmabuf(delivery) => {
                let display = picture.display();
                let p3 = canvas_context::wants_display_p3(id);
                match build_dmabuf_texture(&display, delivery.lease, p3) {
                    Ok(tex) => picture.set_paintable(Some(&tex)),
                    Err(err) => {
                        log::warn!(
                            "webgpu.canvas: DMA-BUF texture build failed, falling back to MemoryTexture: {err}"
                        );
                        offscreen::fallback_dmabuf(id, delivery.seq, delivery.fallback);
                    }
                }
            }
        }
    });
}

fn build_dmabuf_texture(
    display: &gdk::Display,
    lease: DmabufLease,
    p3: bool,
) -> Result<gdk::Texture, glib::Error> {
    let slot = lease.slot();
    let (width, height, fourcc, modifier, offset, stride, opaque, raw_fd) = (
        slot.width,
        slot.height,
        slot.fourcc,
        slot.modifier,
        slot.offset,
        slot.stride,
        slot.opaque,
        slot.fd.as_raw_fd(),
    );
    // why: GTK borrows the fd until the release func runs.
    let builder = gdk::DmabufTextureBuilder::new()
        .set_display(display)
        .set_width(width)
        .set_height(height)
        .set_fourcc(fourcc)
        .set_modifier(modifier)
        .set_n_planes(1)
        .set_offset(0, offset)
        .set_stride(0, stride)
        .set_premultiplied(!opaque);
    if let Some(api) = color_api().filter(|_| p3) {
        // SAFETY: the builder is alive and the color state is kept for the process's life.
        unsafe {
            (api.dmabuf_set_color_state)(builder.as_ptr().cast(), api.display_p3 as *mut c_void);
        }
    }
    // SAFETY: `raw_fd` belongs to `lease`, which is moved into the release closure below.
    let builder = unsafe { builder.set_fd(0, raw_fd) };
    // SAFETY: `lease` keeps `raw_fd` and the backing Vulkan allocation alive until GTK calls the release closure.
    unsafe { builder.build_with_release_func(move || drop(lease)) }
}

fn memory_format(format: wgpu::TextureFormat, opaque: bool) -> Option<(gdk::MemoryFormat, usize)> {
    use wgpu::TextureFormat as F;
    Some(match format {
        F::Rgba8Unorm | F::Rgba8UnormSrgb if opaque => (gdk::MemoryFormat::R8g8b8x8, 4),
        F::Bgra8Unorm | F::Bgra8UnormSrgb if opaque => (gdk::MemoryFormat::B8g8r8x8, 4),
        F::Rgba8Unorm | F::Rgba8UnormSrgb => (gdk::MemoryFormat::R8g8b8a8Premultiplied, 4),
        F::Bgra8Unorm | F::Bgra8UnormSrgb => (gdk::MemoryFormat::B8g8r8a8Premultiplied, 4),
        F::Rgba16Float => (gdk::MemoryFormat::R16g16b16a16FloatPremultiplied, 8),
        F::Rgba32Float => (gdk::MemoryFormat::R32g32b32a32FloatPremultiplied, 16),
        _ => return None,
    })
}

fn texture(frame: Frame, p3: bool) -> Option<gdk::Texture> {
    let Some((format, bpp)) = memory_format(frame.format, frame.opaque) else {
        log::warn!(
            "webgpu.canvas: cannot show a {:?} canvas on Linux",
            frame.format
        );
        return None;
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
    let size = (frame.width as i32, frame.height as i32);
    Some(match color_api().filter(|_| p3) {
        Some(api) => display_p3_texture(api, size, format, &bytes, frame.stride),
        None => gdk::MemoryTexture::new(size.0, size.1, format, &bytes, frame.stride).upcast(),
    })
}

#[cfg(test)]
mod tests {
    use nsh_platform_linux::gtk4::gdk;

    use super::{Coalescer, memory_format};
    use crate::surface::offscreen::{Acquire, DMA_BUF_RING_SIZE, SlotPool};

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

    #[test]
    fn coalescer_replace_drops_evicted_slot_lease_immediately() {
        let pool = SlotPool::new(DMA_BUF_RING_SIZE);
        let l1 = match pool.acquire_or_reserve() {
            Acquire::Reserved(r) => r.commit(1_usize),
            _ => panic!("expected slot 1"),
        };
        let l2 = match pool.acquire_or_reserve() {
            Acquire::Reserved(r) => r.commit(2_usize),
            _ => panic!("expected slot 2"),
        };
        let l3 = match pool.acquire_or_reserve() {
            Acquire::Reserved(r) => r.commit(3_usize),
            _ => panic!("expected slot 3"),
        };
        assert!(matches!(pool.acquire_or_reserve(), Acquire::Exhausted));

        let mut coalescer = Coalescer::default();
        let (stale, schedule) = coalescer.replace(l1);
        assert!(stale.is_none());
        assert!(schedule);
        let (stale, schedule) = coalescer.replace(l2);
        assert!(!schedule);
        drop(stale);
        let reused = match pool.acquire_or_reserve() {
            Acquire::Reuse(lease) => lease,
            _ => panic!("expected evicted slot 1 to return to pool"),
        };
        assert_eq!(*reused.slot(), 1);
        let (stale, _) = coalescer.replace(l3);
        drop(stale);
        let taken = coalescer.take().expect("latest lease");
        assert_eq!(*taken.slot(), 3);
        drop(taken);
        drop(reused);
    }

    #[test]
    fn memory_format_covers_supported_and_rejects_unsupported_formats() {
        use wgpu::TextureFormat as F;

        assert_eq!(
            memory_format(F::Rgba8Unorm, true),
            Some((gdk::MemoryFormat::R8g8b8x8, 4))
        );
        assert_eq!(
            memory_format(F::Rgba8Unorm, false),
            Some((gdk::MemoryFormat::R8g8b8a8Premultiplied, 4))
        );
        assert_eq!(
            memory_format(F::Bgra8Unorm, true),
            Some((gdk::MemoryFormat::B8g8r8x8, 4))
        );
        assert_eq!(
            memory_format(F::Bgra8Unorm, false),
            Some((gdk::MemoryFormat::B8g8r8a8Premultiplied, 4))
        );
        assert_eq!(
            memory_format(F::Rgba16Float, false),
            Some((gdk::MemoryFormat::R16g16b16a16FloatPremultiplied, 8))
        );
        assert_eq!(
            memory_format(F::Rgba32Float, false),
            Some((gdk::MemoryFormat::R32g32b32a32FloatPremultiplied, 16))
        );
        assert_eq!(memory_format(F::Depth32Float, true), None);
    }
}

use std::{
    cell::{Cell, RefCell},
    num::NonZeroIsize,
    rc::Rc,
    sync::{Mutex, MutexGuard, Once, PoisonError, Weak},
};

use nsh_core::{JsonValue, prelude::*};
use nsh_platform_windows::{
    ComponentContext, Components, NativeComponent, Placement,
    windows::{
        Win32::{
            Foundation::{CloseHandle, HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM},
            Graphics::{
                Direct2D::Common::D2D_RECT_F,
                DirectComposition::{
                    DCompositionCreateSurfaceHandle, IDCompositionDesktopDevice,
                    IDCompositionRectangleClip, IDCompositionVisual2, IDCompositionVisual3,
                },
            },
            System::LibraryLoader::GetModuleHandleW,
            UI::HiDpi::{GetDpiForSystem, GetDpiForWindow},
            UI::WindowsAndMessaging::{
                CreateWindowExW, DefWindowProcW, DestroyWindow, GWLP_USERDATA, GetClientRect,
                GetWindowLongPtrW, HTTRANSPARENT, IDC_ARROW, LoadCursorW, RegisterClassW,
                SIZE_MINIMIZED, SetWindowLongPtrW, WM_DPICHANGED, WM_ERASEBKGND, WM_NCHITTEST,
                WM_SIZE, WNDCLASSW, WS_CLIPCHILDREN, WS_CLIPSIBLINGS, WS_EX_NOPARENTNOTIFY,
                WS_POPUP,
            },
        },
        core::{Interface, w},
    },
};
use rustc_hash::{FxBuildHasher, FxHashMap};
use windows_numerics::Matrix3x2;

use super::views;
use crate::api::canvas_context;

pub const COMPONENT: &str = "webgpu.canvas";

const COMPOSITIONOBJECT_ALL_ACCESS: u32 = 0x3;

const NO_CONTEXT: u32 = 0;

#[native_components(windows)]
fn components(components: &Components) {
    components.register(
        COMPONENT,
        Rc::new(|context: ComponentContext| -> Box<dyn NativeComponent> {
            Box::new(Canvas::new(context))
        }),
    );
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct PlacedKey {
    matrix: Matrix3x2,
    size: (i32, i32),
    clip: D2D_RECT_F,
    radii: [f32; 4],
    alpha: f32,
}

impl From<&Placement> for PlacedKey {
    fn from(at: &Placement) -> Self {
        Self {
            matrix: at.matrix,
            size: at.size,
            clip: at.clip,
            radii: at.radii,
            alpha: at.alpha,
        }
    }
}

fn placement_changed(prev: Option<PlacedKey>, next: PlacedKey) -> bool {
    prev != Some(next)
}

#[derive(Clone)]
struct Visuals {
    device: IDCompositionDesktopDevice,
    outer: IDCompositionVisual2,
    outer3: Option<IDCompositionVisual3>,
    inner: IDCompositionVisual2,
    corners: IDCompositionRectangleClip,
    content: IDCompositionVisual2,
    handle: HANDLE,
}

impl Visuals {
    fn new(device: &IDCompositionDesktopDevice) -> windows::core::Result<Self> {
        // SAFETY: plain calls on the live device and what it makes here.
        unsafe {
            let handle = DCompositionCreateSurfaceHandle(COMPOSITIONOBJECT_ALL_ACCESS, None)?;
            let made = (|| {
                let outer = device.CreateVisual()?;
                let outer3 = outer.cast::<IDCompositionVisual3>().ok();
                let inner = device.CreateVisual()?;
                let content = device.CreateVisual()?;
                let corners = device.CreateRectangleClip()?;
                corners.SetLeft2(0.0)?;
                corners.SetTop2(0.0)?;
                content.SetContent(&device.CreateSurfaceFromHandle(handle)?)?;
                inner.SetClip(&corners)?;
                inner.AddVisual(&content, true, None)?;
                outer.AddVisual(&inner, true, None)?;
                Ok((outer, outer3, inner, corners, content))
            })();
            match made {
                Ok((outer, outer3, inner, corners, content)) => Ok(Self {
                    device: device.clone(),
                    outer,
                    outer3,
                    inner,
                    corners,
                    content,
                    handle,
                }),
                Err(err) => {
                    let _ = CloseHandle(handle);
                    Err(err)
                }
            }
        }
    }

    fn place(&self, at: &Placement) {
        let c = &self.corners;
        let [tl, tr, br, bl] = at.radii;
        // SAFETY: plain calls on the live visuals.
        unsafe {
            let _ = self.inner.SetTransform2(&at.matrix);
            let _ = c.SetRight2(at.size.0 as f32);
            let _ = c.SetBottom2(at.size.1 as f32);
            let _ = c.SetTopLeftRadiusX2(tl);
            let _ = c.SetTopLeftRadiusY2(tl);
            let _ = c.SetTopRightRadiusX2(tr);
            let _ = c.SetTopRightRadiusY2(tr);
            let _ = c.SetBottomRightRadiusX2(br);
            let _ = c.SetBottomRightRadiusY2(br);
            let _ = c.SetBottomLeftRadiusX2(bl);
            let _ = c.SetBottomLeftRadiusY2(bl);
            let _ = self.outer.SetClip2(&at.clip);
            if let Some(outer) = &self.outer3 {
                let _ = outer.SetOpacity2(at.alpha.clamp(0.0, 1.0));
            }
        }
    }

    fn scale(&self, view: (u32, u32), buffer: (u32, u32)) {
        let matrix = Matrix3x2 {
            M11: view.0 as f32 / buffer.0.max(1) as f32,
            M12: 0.0,
            M21: 0.0,
            M22: view.1 as f32 / buffer.1.max(1) as f32,
            M31: 0.0,
            M32: 0.0,
        };
        // SAFETY: a plain call on the live visual.
        let _ = unsafe { self.content.SetTransform2(&matrix) };
    }
}

struct Composed {
    visuals: Visuals,
    view: (u32, u32),
    buffer: (u32, u32),
}

// SAFETY: DirectComposition's device and visuals are free-threaded ("Basic concepts": its interfaces take calls from any thread); the handle is a number.
unsafe impl Send for Composed {}

static COMPOSED: Mutex<FxHashMap<u32, Composed>> =
    Mutex::new(FxHashMap::with_hasher(FxBuildHasher));

fn composed() -> MutexGuard<'static, FxHashMap<u32, Composed>> {
    COMPOSED.lock().unwrap_or_else(PoisonError::into_inner)
}

pub fn buffer_size(context_id: u32, width: u32, height: u32) {
    let device = {
        let mut all = composed();
        let Some(canvas) = all.get_mut(&context_id) else {
            return;
        };
        if std::mem::replace(&mut canvas.buffer, (width, height)) == (width, height) {
            return;
        }
        canvas.visuals.scale(canvas.view, canvas.buffer);
        canvas.visuals.device.clone()
    };
    // SAFETY: a plain call on the live device.
    let _ = unsafe { device.Commit() };
}

type Closing = (isize, Weak<wgpu::Surface<'static>>);

static CLOSING: Mutex<Vec<Closing>> = Mutex::new(Vec::new());

fn close_handles(more: Option<Closing>) {
    let mut closing = CLOSING.lock().unwrap_or_else(PoisonError::into_inner);
    closing.extend(more);
    closing.retain(|(handle, surface)| {
        if surface.strong_count() > 0 {
            return true;
        }
        // SAFETY: a handle we made, which nothing uses any more.
        let _ = unsafe { CloseHandle(HANDLE(*handle as *mut core::ffi::c_void)) };
        false
    });
}

thread_local! {
    static WINDOW_STATE: RefCell<FxHashMap<isize, (u32, u32, u32)>> =
        const { RefCell::new(FxHashMap::with_hasher(FxBuildHasher)) };
}

struct Canvas {
    hwnd: Option<HWND>,
    composed: bool,
    visuals: Option<Visuals>,
    placed: Option<(u32, u32)>,
    last_placed: Option<PlacedKey>,
    scale_prop: Option<f64>,
    surface: Weak<wgpu::Surface<'static>>,
    context_id: Cell<u32>,
    _context: ComponentContext,
}

impl Canvas {
    fn new(context: ComponentContext) -> Self {
        let composed = crate::instance::dx12_only();
        let hwnd = if composed { None } else { make_window() };
        if hwnd.is_none() && !composed {
            log::error!("webgpu.canvas: cannot create the canvas window");
        }
        Self {
            hwnd,
            composed,
            visuals: None,
            placed: None,
            last_placed: None,
            scale_prop: None,
            surface: Weak::new(),
            context_id: Cell::new(NO_CONTEXT),
            _context: context,
        }
    }

    fn attach_visual(&mut self) {
        let context_id = self.context_id.get();
        let (Some(visuals), Some(size)) = (&self.visuals, self.placed) else {
            return;
        };
        if context_id == NO_CONTEXT || self.surface.strong_count() > 0 {
            return;
        }
        // SAFETY: the handle is closed after the surface went (`close_handles`).
        let surface = unsafe {
            crate::instance::instance()
                .create_surface_unsafe(wgpu::SurfaceTargetUnsafe::SurfaceHandle(visuals.handle.0))
        };
        match surface {
            Ok(surface) => {
                composed().insert(
                    context_id,
                    Composed {
                        visuals: visuals.clone(),
                        view: size,
                        buffer: (0, 0),
                    },
                );
                views::attach(context_id, surface, size.0, size.1);
                if let Some(surface) = views::weak_surface(context_id) {
                    self.surface = surface;
                }
                report_visual(visuals, context_id, size, self.scale_prop);
                canvas_context::surface_attached(context_id);
            }
            Err(err) => log::error!("webgpu.canvas: cannot make a surface: {err}"),
        }
    }

    fn detach(&mut self, context_id: u32) {
        canvas_context::view_gone(context_id);
        composed().remove(&context_id);
        close_handles(None);
    }

    fn attach(&self, context_id: u32) {
        let Some(hwnd) = self.hwnd else {
            return;
        };
        let Some(handle) = NonZeroIsize::new(hwnd.0 as isize) else {
            return;
        };
        let mut window = wgpu::rwh::Win32WindowHandle::new(handle);
        // SAFETY: the module handle of this process.
        let instance = unsafe { GetModuleHandleW(None) }.ok();
        window.hinstance = instance.and_then(|h| NonZeroIsize::new(h.0 as isize));
        // SAFETY: the window lives until `Drop`, which detaches the surface first (the context's own clones of the `Arc` may outlive that by a frame: presenting to a destroyed window fails with a surface error, it does not crash).
        let surface = unsafe {
            crate::instance::instance().create_surface_unsafe(
                wgpu::SurfaceTargetUnsafe::RawHandle {
                    raw_display_handle: Some(wgpu::rwh::RawDisplayHandle::Windows(
                        wgpu::rwh::WindowsDisplayHandle::new(),
                    )),
                    raw_window_handle: wgpu::rwh::RawWindowHandle::Win32(window),
                },
            )
        };
        match surface {
            Ok(surface) => {
                let (width, height) = client_size(hwnd);
                // SAFETY: a plain call on our live window.
                let dpi = unsafe { GetDpiForWindow(hwnd) };
                WINDOW_STATE.with_borrow_mut(|state| {
                    state.insert(hwnd.0 as isize, (width, height, dpi));
                });
                // SAFETY: a plain call on our live window.
                unsafe {
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, context_id as isize);
                }
                views::attach(context_id, surface, width, height);
                report_native(hwnd, context_id, width, height, dpi);
                canvas_context::surface_attached(context_id);
            }
            Err(err) => log::error!("webgpu.canvas: cannot make a surface: {err}"),
        }
    }
}

impl NativeComponent for Canvas {
    fn window(&self) -> Option<HWND> {
        self.hwnd
    }

    fn set_prop(&mut self, name: &str, value: Option<&JsonValue>) {
        match name {
            "contextId" => {
                let id = value
                    .and_then(JsonValue::as_u64)
                    .and_then(|v| u32::try_from(v).ok())
                    .unwrap_or(NO_CONTEXT);
                let old = self.context_id.replace(id);
                if old == id {
                    return;
                }
                if old != NO_CONTEXT {
                    self.detach(old);
                }
                if id != NO_CONTEXT {
                    if self.composed {
                        self.attach_visual();
                    } else {
                        self.attach(id);
                    }
                }
            }
            "scale" => {
                let next = parse_scale(value);
                let prev = std::mem::replace(&mut self.scale_prop, next);
                let has_surface = self.surface.strong_count() > 0;
                // why: Placement::size is physical pixels, so a scale-only update skips resize.
                if let (Some(size), Some(visuals)) = (
                    should_rereport_scale(prev, next, has_surface, self.placed),
                    &self.visuals,
                ) {
                    let context_id = self.context_id.get();
                    if context_id != NO_CONTEXT {
                        report_visual(visuals, context_id, size, next);
                    }
                }
            }
            _ => {}
        }
    }

    fn composed(&self) -> bool {
        self.composed
    }

    fn visual(&mut self, device: &IDCompositionDesktopDevice) -> Option<IDCompositionVisual2> {
        match Visuals::new(device) {
            Ok(visuals) => {
                let outer = visuals.outer.clone();
                self.visuals = Some(visuals);
                self.last_placed = None;
                Some(outer)
            }
            Err(err) => {
                log::error!("webgpu.canvas: cannot make its visual: {err}");
                None
            }
        }
    }

    fn placed(&mut self, at: Option<Placement>) {
        let (Some(at), Some(visuals)) = (at, &self.visuals) else {
            return;
        };
        let key = PlacedKey::from(&at);
        if placement_changed(self.last_placed, key) {
            visuals.place(&at);
            self.last_placed = Some(key);
        }
        let size = (
            u32::try_from(at.size.0).unwrap_or(0).max(1),
            u32::try_from(at.size.1).unwrap_or(0).max(1),
        );
        if self.placed.replace(size) == Some(size) {
            return;
        }
        let context_id = self.context_id.get();
        if self.surface.strong_count() == 0 {
            self.attach_visual();
            return;
        }
        views::resize(context_id, size.0, size.1);
        report_visual(visuals, context_id, size, self.scale_prop);
        if let Some(canvas) = composed().get_mut(&context_id) {
            canvas.view = size;
            canvas.visuals.scale(size, canvas.buffer);
        }
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        let id = self.context_id.replace(NO_CONTEXT);
        if id != NO_CONTEXT {
            self.detach(id);
        }
        let visuals = self.visuals.take();
        close_handles(visuals.map(|v| (v.handle.0 as isize, std::mem::take(&mut self.surface))));
        if let Some(hwnd) = self.hwnd.take() {
            // SAFETY: our window, on the thread that made it (the UI thread components live on).
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            WINDOW_STATE.with_borrow_mut(|state| {
                state.remove(&(hwnd.0 as isize));
            });
        }
    }
}

fn parse_scale(value: Option<&JsonValue>) -> Option<f64> {
    value
        .and_then(JsonValue::as_f64)
        .filter(|s| s.is_finite() && *s > 0.0)
}

fn resolve_scale(scale_override: Option<f64>, fallback_dpi: impl FnOnce() -> u32) -> f64 {
    if let Some(scale) = scale_override.filter(|s| s.is_finite() && *s > 0.0) {
        return scale;
    }
    f64::from(fallback_dpi().max(96)) / 96.0
}

fn visual_metrics(size: (u32, u32), scale: f64) -> (f64, f64, f64) {
    (f64::from(size.0) / scale, f64::from(size.1) / scale, scale)
}

fn scale_prop_changed(prev: Option<f64>, next: Option<f64>) -> bool {
    prev.map(f64::to_bits) != next.map(f64::to_bits)
}

fn should_rereport_scale(
    prev: Option<f64>,
    next: Option<f64>,
    has_surface: bool,
    placed: Option<(u32, u32)>,
) -> Option<(u32, u32)> {
    if !scale_prop_changed(prev, next) || !has_surface {
        return None;
    }
    placed
}

fn fallback_dpi() -> u32 {
    nsh_platform_windows::presenting_window()
        // SAFETY: a plain call on the presenting window.
        .map(|hwnd| unsafe { GetDpiForWindow(hwnd) })
        .filter(|&dpi| dpi != 0)
        // SAFETY: a plain call.
        .unwrap_or_else(|| unsafe { GetDpiForSystem() })
}

fn report_visual(
    visuals: &Visuals,
    context_id: u32,
    size: (u32, u32),
    scale_override: Option<f64>,
) {
    let scale = resolve_scale(scale_override, fallback_dpi);
    let (width, height, scale) = visual_metrics(size, scale);
    canvas_context::set_native(
        context_id,
        visuals.outer.as_raw() as usize,
        width,
        height,
        scale,
    );
}

fn client_size(hwnd: HWND) -> (u32, u32) {
    let mut rect = RECT::default();
    // SAFETY: a plain call on a live window.
    let _ = unsafe { GetClientRect(hwnd, &mut rect) };
    (
        u32::try_from(rect.right - rect.left).unwrap_or(0).max(1),
        u32::try_from(rect.bottom - rect.top).unwrap_or(0).max(1),
    )
}

fn report_native(hwnd: HWND, context_id: u32, width: u32, height: u32, dpi: u32) {
    let scale = if dpi == 0 { 1.0 } else { f64::from(dpi) / 96.0 };
    canvas_context::set_native(
        context_id,
        hwnd.0 as usize,
        f64::from(width) / scale,
        f64::from(height) / scale,
        scale,
    );
}

fn should_handle_wm_size(
    wparam: usize,
    width: u32,
    height: u32,
    last_size: Option<(u32, u32)>,
) -> bool {
    if wparam == SIZE_MINIMIZED as usize || width == 0 || height == 0 {
        return false;
    }
    last_size != Some((width, height))
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_SIZE => {
            // SAFETY: a plain call on the window this procedure serves.
            let context_id = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as u32;
            if context_id != NO_CONTEXT {
                let width = (lparam.0 & 0xffff) as u32;
                let height = ((lparam.0 >> 16) & 0xffff) as u32;
                let key = hwnd.0 as isize;
                let cached = WINDOW_STATE.with_borrow(|state| state.get(&key).copied());
                let last_size = cached.map(|(w, h, _)| (w, h));
                if should_handle_wm_size(wparam.0, width, height, last_size) {
                    let dpi = cached
                        .map(|(_, _, d)| d)
                        .filter(|&d| d != 0)
                        // SAFETY: a plain call on our live window.
                        .unwrap_or_else(|| unsafe { GetDpiForWindow(hwnd) });
                    WINDOW_STATE.with_borrow_mut(|state| {
                        state.insert(key, (width, height, dpi));
                    });
                    views::resize(context_id, width, height);
                    report_native(hwnd, context_id, width, height, dpi);
                }
            }
            LRESULT(0)
        }
        WM_DPICHANGED => {
            let new_dpi = (wparam.0 & 0xffff) as u32;
            let dpi = if new_dpi != 0 {
                new_dpi
            } else {
                // SAFETY: a plain call on our live window.
                unsafe { GetDpiForWindow(hwnd) }
            };
            let key = hwnd.0 as isize;
            let size = WINDOW_STATE.with_borrow_mut(|state| {
                let entry = state.entry(key).or_insert((0, 0, 0));
                let changed = entry.2 != dpi;
                entry.2 = dpi;
                (changed && entry.0 > 0 && entry.1 > 0).then_some((entry.0, entry.1))
            });
            if let Some((width, height)) = size {
                // SAFETY: a plain call on the window this procedure serves.
                let context_id = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as u32;
                if context_id != NO_CONTEXT {
                    report_native(hwnd, context_id, width, height, dpi);
                }
            }
            LRESULT(0)
        }
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        WM_ERASEBKGND => LRESULT(1),
        // SAFETY: the default procedure, with what we were given.
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn make_window() -> Option<HWND> {
    static REGISTER: Once = Once::new();
    let class = w!("NshWebGpuCanvas");
    // SAFETY: the module handle of this process.
    let instance: HINSTANCE = unsafe { GetModuleHandleW(None) }.ok()?.into();
    REGISTER.call_once(|| {
        let wc = WNDCLASSW {
            style: Default::default(),
            lpfnWndProc: Some(window_proc),
            hInstance: instance,
            // SAFETY: a system cursor.
            hCursor: unsafe { LoadCursorW(None, IDC_ARROW) }.unwrap_or_default(),
            lpszClassName: class,
            ..Default::default()
        };
        // SAFETY: the class lives as long as the process (static name).
        if unsafe { RegisterClassW(&wc) } == 0 {
            log::error!("webgpu.canvas: cannot register the window class");
        }
    });
    // SAFETY: a plain window of the class registered above.
    unsafe {
        CreateWindowExW(
            WS_EX_NOPARENTNOTIFY,
            class,
            w!(""),
            WS_POPUP | WS_CLIPCHILDREN | WS_CLIPSIBLINGS,
            0,
            0,
            1,
            1,
            None,
            None,
            Some(instance),
            None,
        )
    }
    .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_placed_key() -> PlacedKey {
        PlacedKey {
            matrix: Matrix3x2 {
                M11: 1.0,
                M12: 0.0,
                M21: 0.0,
                M22: 1.0,
                M31: 10.0,
                M32: 20.0,
            },
            size: (100, 50),
            clip: D2D_RECT_F {
                left: 0.0,
                top: 0.0,
                right: 100.0,
                bottom: 50.0,
            },
            radii: [4.0, 4.0, 4.0, 4.0],
            alpha: 1.0,
        }
    }

    #[test]
    fn should_handle_wm_size_skips_minimized_zero_and_duplicates() {
        assert!(!should_handle_wm_size(
            SIZE_MINIMIZED as usize,
            100,
            100,
            None
        ));
        assert!(!should_handle_wm_size(0, 0, 100, None));
        assert!(!should_handle_wm_size(0, 100, 0, None));
        assert!(!should_handle_wm_size(0, 0, 0, None));
        assert!(!should_handle_wm_size(0, 100, 100, Some((100, 100))));
        assert!(should_handle_wm_size(0, 100, 100, None));
        assert!(should_handle_wm_size(0, 200, 100, Some((100, 100))));
        assert!(should_handle_wm_size(0, 100, 200, Some((100, 100))));
        assert!(should_handle_wm_size(2, 800, 600, Some((400, 300))));
    }

    #[test]
    fn placement_changed_detects_missing_and_each_field() {
        let base = sample_placed_key();
        assert!(placement_changed(None, base));
        assert!(!placement_changed(Some(base), base));

        let mut next = base;
        next.matrix.M31 = 11.0;
        assert!(placement_changed(Some(base), next));

        let mut next = base;
        next.size.0 = 101;
        assert!(placement_changed(Some(base), next));

        let mut next = base;
        next.clip.right = 99.0;
        assert!(placement_changed(Some(base), next));

        let mut next = base;
        next.radii[2] = 8.0;
        assert!(placement_changed(Some(base), next));

        let mut next = base;
        next.alpha = 0.5;
        assert!(placement_changed(Some(base), next));
    }

    #[test]
    fn parse_scale_accepts_positive_finite_numbers_only() {
        use serde_json::json;

        for (raw, expected) in [
            (json!(1), Some(1.0)),
            (json!(1.0), Some(1.0)),
            (json!(1.25), Some(1.25)),
            (json!(1.5), Some(1.5)),
            (json!(2.0), Some(2.0)),
            (json!(0.0), None),
            (json!(-0.0), None),
            (json!(-1.0), None),
            (json!("1.5"), None),
            (json!(true), None),
            (json!(null), None),
        ] {
            assert_eq!(parse_scale(Some(&raw)), expected, "raw={raw}");
        }
        assert_eq!(parse_scale(None), None);
    }

    #[test]
    fn resolve_scale_prefers_valid_override_and_falls_back_to_dpi() {
        for scale in [1.0, 1.25, 1.5, 2.0] {
            assert_eq!(
                resolve_scale(Some(scale), || panic!("fallback should not run")),
                scale
            );
        }
        for invalid in [
            None,
            Some(0.0),
            Some(-1.0),
            Some(f64::NAN),
            Some(f64::INFINITY),
            Some(f64::NEG_INFINITY),
        ] {
            assert_eq!(resolve_scale(invalid, || 0), 1.0);
            assert_eq!(resolve_scale(invalid, || 72), 1.0);
            assert_eq!(resolve_scale(invalid, || 96), 1.0);
            assert_eq!(resolve_scale(invalid, || 120), 1.25);
            assert_eq!(resolve_scale(invalid, || 144), 1.5);
            assert_eq!(resolve_scale(invalid, || 192), 2.0);
        }
    }

    #[test]
    fn visual_metrics_converts_physical_pixels_to_logical_points() {
        for (size, scale, expected) in [
            ((400, 300), 1.0, (400.0, 300.0, 1.0)),
            ((500, 375), 1.25, (400.0, 300.0, 1.25)),
            ((600, 450), 1.5, (400.0, 300.0, 1.5)),
            ((800, 600), 2.0, (400.0, 300.0, 2.0)),
        ] {
            assert_eq!(visual_metrics(size, scale), expected);
        }
    }

    #[test]
    fn scale_prop_changed_compares_bits() {
        assert!(!scale_prop_changed(None, None));
        assert!(scale_prop_changed(None, Some(1.0)));
        assert!(!scale_prop_changed(Some(1.0), Some(1.0)));
        assert!(scale_prop_changed(Some(1.0), Some(1.25)));
        assert!(scale_prop_changed(Some(1.25), Some(1.5)));
        assert!(scale_prop_changed(Some(1.5), Some(2.0)));
        assert!(scale_prop_changed(Some(1.5), None));
        assert!(scale_prop_changed(Some(0.0), Some(-0.0)));
    }

    #[test]
    fn should_rereport_scale_requires_change_surface_and_placement() {
        let size = Some((600, 450));
        assert_eq!(
            should_rereport_scale(Some(1.0), Some(1.5), true, size),
            size
        );
        assert_eq!(should_rereport_scale(None, Some(1.25), true, size), size);
        assert_eq!(should_rereport_scale(Some(1.5), None, true, size), size);
        assert_eq!(
            should_rereport_scale(Some(1.5), Some(1.5), true, size),
            None
        );
        assert_eq!(
            should_rereport_scale(Some(1.0), Some(1.5), false, size),
            None
        );
        assert_eq!(
            should_rereport_scale(Some(1.0), Some(1.5), true, None),
            None
        );
    }
}

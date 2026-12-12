use std::{
    cell::RefCell,
    collections::BTreeMap,
    ffi::c_void,
    ptr::NonNull,
    rc::{Rc, Weak},
    sync::atomic::{AtomicU64, Ordering},
};

use nsh::{
    ComponentContext, Components, NativeComponent,
    jni::{
        JNIEnv,
        objects::{GlobalRef, JObject, JValue},
        sys::jobject,
    },
    proxy::{self, Proxy},
};
use nsh_core::{JsonValue, prelude::*};

use super::views;
use crate::api::canvas_context;

pub const COMPONENT: &str = "webgpu.canvas";

const PIXEL_FORMAT_OPAQUE: i32 = -1;
const PIXEL_FORMAT_TRANSLUCENT: i32 = -3;
const MATCH_PARENT: i32 = -1;
const ANDROID_Q: i32 = 29;

const LISTENS_TO: [&str; 3] = [
    "android.view.TextureView$SurfaceTextureListener",
    "android.view.SurfaceHolder$Callback",
    "android.view.View$OnLayoutChangeListener",
];

#[link(name = "android")]
unsafe extern "C" {
    fn ANativeWindow_fromSurface(env: *mut nsh::jni::sys::JNIEnv, surface: jobject) -> *mut c_void;
    fn ANativeWindow_release(window: *mut c_void);
}

thread_local! {
    #[allow(clippy::missing_const_for_thread_local)]
    static CANVASES: RefCell<BTreeMap<u64, Weak<RefCell<State>>>> =
        const { RefCell::new(BTreeMap::new()) };
}

static NEXT_CANVAS: AtomicU64 = AtomicU64::new(1);

#[native_components(android)]
fn components(components: &Components) {
    components.register(
        COMPONENT,
        Rc::new(|context: ComponentContext| -> Box<dyn NativeComponent> {
            Box::new(
                Canvas::new(context)
                    .unwrap_or_else(|err| panic!("webgpu.canvas: cannot make the view: {err}")),
            )
        }),
    );
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Backing {
    TextureView,
    SurfaceView,
}

struct State {
    key: u64,
    alive: bool,
    android_context: GlobalRef,
    container: GlobalRef,
    context_id: u32,
    requested: Option<Backing>,
    opaque: Option<bool>,
    z_on_top: bool,
    z_media_overlay: bool,
    child: Option<(Backing, GlobalRef)>,
    texture: Option<(GlobalRef, GlobalRef)>,
    window: Option<NonNull<c_void>>,
    attached: Option<(u32, u32, u32)>,
    listener: Option<Proxy>,
    scheduled: Option<Proxy>,
}

impl State {
    fn detach(&mut self, env: &mut JNIEnv<'_>) {
        if let Some((id, _, _)) = self.attached.take() {
            canvas_context::view_gone(id);
        }
        if let Some(window) = self.window.take() {
            // SAFETY: the reference `ANativeWindow_fromSurface` gave us; the
            unsafe { ANativeWindow_release(window.as_ptr()) };
        }
        if let Some((_, surface)) = self.texture.take() {
            let _ = env.call_method(surface.as_obj(), "release", "()V", &[]);
        }
    }
}

struct Canvas {
    container: GlobalRef,
    state: Rc<RefCell<State>>,
}

impl Canvas {
    fn new(context: ComponentContext) -> nsh::jni::errors::Result<Self> {
        let android_context = context.android_context().clone();
        let container = context.with_env(|env| {
            let layout = env.new_object(
                "android/widget/FrameLayout",
                "(Landroid/content/Context;)V",
                &[JValue::Object(android_context.as_obj())],
            )?;
            env.new_global_ref(layout)
        })?;
        let key = NEXT_CANVAS.fetch_add(1, Ordering::Relaxed);
        let state = Rc::new(RefCell::new(State {
            key,
            alive: true,
            android_context,
            container: container.clone(),
            context_id: 0,
            requested: None,
            opaque: None,
            z_on_top: false,
            z_media_overlay: false,
            child: None,
            texture: None,
            window: None,
            attached: None,
            listener: None,
            scheduled: None,
        }));
        CANVASES.with(|c| c.borrow_mut().insert(key, Rc::downgrade(&state)));
        Ok(Self { container, state })
    }
}

impl NativeComponent for Canvas {
    fn view(&self) -> &GlobalRef {
        &self.container
    }

    fn set_prop(&mut self, env: &mut JNIEnv<'_>, name: &str, value: Option<&JsonValue>) {
        let mut state = self.state.borrow_mut();
        let flag = || value.and_then(JsonValue::as_bool);
        match name {
            "contextId" => {
                let id = value
                    .and_then(JsonValue::as_u64)
                    .and_then(|v| u32::try_from(v).ok())
                    .unwrap_or(0);
                if id != state.context_id {
                    state.context_id = id;
                    state.detach(env);
                    schedule(env, &mut state);
                }
            }
            "androidBackingView" => {
                let kind = match value.and_then(JsonValue::as_str) {
                    Some("SurfaceView") => Backing::SurfaceView,
                    _ => Backing::TextureView,
                };
                if let Some((made, _)) = &state.child
                    && *made != kind
                {
                    log::warn!(
                        "webgpu.canvas: ignoring a change of android.backingView on a mounted \
                         canvas: the backing view is chosen when the canvas mounts"
                    );
                }
                state.requested = Some(kind);
            }
            "androidOpaque" => {
                state.opaque = flag();
                apply_opaque(env, &state);
            }
            "androidZOrderOnTop" => {
                state.z_on_top = flag().unwrap_or(false);
                apply_z_order(env, &state);
            }
            "androidZOrderMediaOverlay" => {
                state.z_media_overlay = flag().unwrap_or(false);
                apply_z_order(env, &state);
            }
            _ => {}
        }
    }

    fn destroy(&mut self, env: &mut JNIEnv<'_>) {
        let mut state = self.state.borrow_mut();
        state.alive = false;
        state.detach(env);
        unlisten(env, &mut state);
        state.scheduled = None;
        CANVASES.with(|c| c.borrow_mut().remove(&state.key));
    }
}

fn opaque(state: &State, kind: Backing) -> bool {
    state.opaque.unwrap_or(kind == Backing::SurfaceView)
}

fn apply_opaque(env: &mut JNIEnv<'_>, state: &State) {
    let Some((kind, view)) = &state.child else {
        return;
    };
    let opaque = opaque(state, *kind);
    let _ = match kind {
        Backing::TextureView => {
            let sdk = sdk_int(env);
            env.call_method(
                view.as_obj(),
                "setOpaque",
                "(Z)V",
                &[JValue::Bool(u8::from(opaque && sdk != ANDROID_Q))],
            )
            .map(drop)
        }
        Backing::SurfaceView => holder(env, view).and_then(|holder| {
            env.call_method(
                &holder,
                "setFormat",
                "(I)V",
                &[JValue::Int(if opaque {
                    PIXEL_FORMAT_OPAQUE
                } else {
                    PIXEL_FORMAT_TRANSLUCENT
                })],
            )
            .map(drop)
        }),
    };
    clear_exception(env);
}

fn apply_z_order(env: &mut JNIEnv<'_>, state: &State) {
    let Some((Backing::SurfaceView, view)) = &state.child else {
        return;
    };
    let _ = env.call_method(
        view.as_obj(),
        "setZOrderOnTop",
        "(Z)V",
        &[JValue::Bool(u8::from(state.z_on_top))],
    );
    if !state.z_on_top {
        let _ = env.call_method(
            view.as_obj(),
            "setZOrderMediaOverlay",
            "(Z)V",
            &[JValue::Bool(u8::from(state.z_media_overlay))],
        );
    }
    let _ = env.call_method(view.as_obj(), "invalidate", "()V", &[]);
    clear_exception(env);
}

fn sdk_int(env: &mut JNIEnv<'_>) -> i32 {
    env.get_static_field("android/os/Build$VERSION", "SDK_INT", "I")
        .and_then(|v| v.i())
        .unwrap_or(0)
}

fn holder<'a>(env: &mut JNIEnv<'a>, view: &GlobalRef) -> nsh::jni::errors::Result<JObject<'a>> {
    env.call_method(
        view.as_obj(),
        "getHolder",
        "()Landroid/view/SurfaceHolder;",
        &[],
    )?
    .l()
}

fn clear_exception(env: &mut JNIEnv<'_>) {
    if env.exception_check().unwrap_or(false) {
        let _ = env.exception_describe();
        let _ = env.exception_clear();
    }
}

fn schedule(env: &mut JNIEnv<'_>, state: &mut State) {
    if state.scheduled.is_some() || state.context_id == 0 {
        return;
    }
    let key = state.key;
    let posted = proxy::implement(env, &["java.lang.Runnable"], move |env, _, _| {
        with_state(env, key, |env, state| {
            state.scheduled = None;
            follow(env, state);
        });
        Ok(None)
    })
    .and_then(|runnable| {
        // why: posting lets the rest of this prop batch (the backing view) land before the child is made.
        env.call_method(
            state.container.as_obj(),
            "post",
            "(Ljava/lang/Runnable;)Z",
            &[JValue::Object(runnable.as_obj())],
        )?;
        Ok(runnable)
    });
    match posted {
        Ok(runnable) => state.scheduled = Some(runnable),
        Err(err) => {
            clear_exception(env);
            log::error!("webgpu.canvas: cannot schedule the canvas: {err}");
        }
    }
}

fn with_state(env: &mut JNIEnv<'_>, key: u64, f: impl FnOnce(&mut JNIEnv<'_>, &mut State)) {
    let Some(state) = CANVASES.with(|c| c.borrow().get(&key).and_then(Weak::upgrade)) else {
        return;
    };
    let Ok(mut state) = state.try_borrow_mut() else {
        return;
    };
    if state.alive {
        f(env, &mut state);
    }
}

fn on_event(
    env: &mut JNIEnv<'_>,
    key: u64,
    method: &str,
) -> nsh::jni::errors::Result<Option<GlobalRef>> {
    match method {
        "onSurfaceTextureUpdated" => Ok(None),
        "onSurfaceTextureDestroyed" => {
            with_state(env, key, |env, state| state.detach(env));
            // why: true lets the TextureView release its SurfaceTexture; a null answer would throw.
            let yes = env
                .get_static_field("java/lang/Boolean", "TRUE", "Ljava/lang/Boolean;")?
                .l()?;
            Ok(Some(env.new_global_ref(yes)?))
        }
        "surfaceDestroyed" => {
            with_state(env, key, |env, state| state.detach(env));
            Ok(None)
        }
        _ => {
            with_state(env, key, follow);
            Ok(None)
        }
    }
}

fn listen(
    env: &mut JNIEnv<'_>,
    state: &mut State,
    kind: Backing,
    view: &GlobalRef,
) -> nsh::jni::errors::Result<()> {
    let key = state.key;
    let listener = proxy::implement(env, &LISTENS_TO, move |env, method, _| {
        on_event(env, key, method)
    })?;
    match kind {
        Backing::TextureView => {
            env.call_method(
                view.as_obj(),
                "setSurfaceTextureListener",
                "(Landroid/view/TextureView$SurfaceTextureListener;)V",
                &[JValue::Object(listener.as_obj())],
            )?;
        }
        Backing::SurfaceView => {
            let holder = holder(env, view)?;
            env.call_method(
                &holder,
                "addCallback",
                "(Landroid/view/SurfaceHolder$Callback;)V",
                &[JValue::Object(listener.as_obj())],
            )?;
        }
    }
    env.call_method(
        view.as_obj(),
        "addOnLayoutChangeListener",
        "(Landroid/view/View$OnLayoutChangeListener;)V",
        &[JValue::Object(listener.as_obj())],
    )?;
    state.listener = Some(listener);
    Ok(())
}

fn unlisten(env: &mut JNIEnv<'_>, state: &mut State) {
    let (Some(listener), Some((kind, view))) = (state.listener.take(), state.child.as_ref()) else {
        return;
    };
    let _ = match kind {
        Backing::TextureView => env
            .call_method(
                view.as_obj(),
                "setSurfaceTextureListener",
                "(Landroid/view/TextureView$SurfaceTextureListener;)V",
                &[JValue::Object(&JObject::null())],
            )
            .map(drop),
        Backing::SurfaceView => holder(env, view).and_then(|holder| {
            env.call_method(
                &holder,
                "removeCallback",
                "(Landroid/view/SurfaceHolder$Callback;)V",
                &[JValue::Object(listener.as_obj())],
            )
            .map(drop)
        }),
    };
    let _ = env.call_method(
        view.as_obj(),
        "removeOnLayoutChangeListener",
        "(Landroid/view/View$OnLayoutChangeListener;)V",
        &[JValue::Object(listener.as_obj())],
    );
    clear_exception(env);
}

fn follow(env: &mut JNIEnv<'_>, state: &mut State) {
    if state.context_id == 0 {
        return;
    }
    if state.child.is_none() {
        let kind = state.requested.unwrap_or(Backing::TextureView);
        match make_child(env, state, kind) {
            Ok(view) => {
                if let Err(err) = listen(env, state, kind, &view) {
                    clear_exception(env);
                    log::error!("webgpu.canvas: cannot listen to the {kind:?}: {err}");
                }
                state.child = Some((kind, view));
                apply_opaque(env, state);
                apply_z_order(env, state);
            }
            Err(err) => {
                clear_exception(env);
                log::error!("webgpu.canvas: cannot make the {kind:?}: {err}");
                state.alive = false;
                return;
            }
        }
    }
    let Some((kind, view)) = state.child.clone() else {
        return;
    };
    let surface = match current_surface(env, state, kind, &view) {
        Ok(surface) => surface,
        Err(err) => {
            clear_exception(env);
            log::warn!("webgpu.canvas: {err}");
            None
        }
    };
    let Some(surface) = surface else {
        if state.attached.is_some() {
            state.detach(env);
        }
        return;
    };
    let width = env
        .call_method(view.as_obj(), "getWidth", "()I", &[])
        .and_then(|v| v.i())
        .unwrap_or(0)
        .max(1) as u32;
    let height = env
        .call_method(view.as_obj(), "getHeight", "()I", &[])
        .and_then(|v| v.i())
        .unwrap_or(0)
        .max(1) as u32;
    match state.attached {
        Some((id, w, h)) if id == state.context_id => {
            if (w, h) != (width, height) {
                views::resize(id, width, height);
                state.attached = Some((id, width, height));
                report_native(env, state, &view, width, height);
            }
        }
        _ => {
            attach(env, state, surface.as_obj(), width, height);
            if let Some((id, _, _)) = state.attached
                && id == state.context_id
            {
                report_native(env, state, &view, width, height);
                canvas_context::surface_attached(id);
            }
        }
    }
}

fn report_native(env: &mut JNIEnv<'_>, state: &State, view: &GlobalRef, width: u32, height: u32) {
    let density = (|| -> nsh::jni::errors::Result<f32> {
        let resources = env
            .call_method(
                view.as_obj(),
                "getResources",
                "()Landroid/content/res/Resources;",
                &[],
            )?
            .l()?;
        let metrics = env
            .call_method(
                &resources,
                "getDisplayMetrics",
                "()Landroid/util/DisplayMetrics;",
                &[],
            )?
            .l()?;
        env.get_field(&metrics, "density", "F")?.f()
    })()
    .unwrap_or_else(|_| {
        clear_exception(env);
        1.0
    });
    let scale = f64::from(density).max(f64::MIN_POSITIVE);
    canvas_context::set_native(
        state.context_id,
        state.window.map_or(0, |w| w.as_ptr() as usize),
        f64::from(width) / scale,
        f64::from(height) / scale,
        scale,
    );
}

fn make_child(
    env: &mut JNIEnv<'_>,
    state: &State,
    kind: Backing,
) -> nsh::jni::errors::Result<GlobalRef> {
    let class = match kind {
        Backing::TextureView => "android/view/TextureView",
        Backing::SurfaceView => "android/view/SurfaceView",
    };
    let view = env.new_object(
        class,
        "(Landroid/content/Context;)V",
        &[JValue::Object(state.android_context.as_obj())],
    )?;
    env.call_method(
        state.container.as_obj(),
        "addView",
        "(Landroid/view/View;II)V",
        &[
            JValue::Object(&view),
            JValue::Int(MATCH_PARENT),
            JValue::Int(MATCH_PARENT),
        ],
    )?;
    env.new_global_ref(view)
}

fn current_surface(
    env: &mut JNIEnv<'_>,
    state: &mut State,
    kind: Backing,
    view: &GlobalRef,
) -> nsh::jni::errors::Result<Option<GlobalRef>> {
    match kind {
        Backing::SurfaceView => {
            let holder = holder(env, view)?;
            let surface = env
                .call_method(&holder, "getSurface", "()Landroid/view/Surface;", &[])?
                .l()?;
            if surface.is_null() {
                return Ok(None);
            }
            let valid = env.call_method(&surface, "isValid", "()Z", &[])?.z()?;
            Ok(if valid {
                Some(env.new_global_ref(surface)?)
            } else {
                None
            })
        }
        Backing::TextureView => {
            let texture = env
                .call_method(
                    view.as_obj(),
                    "getSurfaceTexture",
                    "()Landroid/graphics/SurfaceTexture;",
                    &[],
                )?
                .l()?;
            if texture.is_null() {
                return Ok(None);
            }
            if let Some((known, surface)) = &state.texture
                && env.is_same_object(known.as_obj(), &texture)?
            {
                return Ok(Some(surface.clone()));
            }
            state.detach(env);
            let surface = env.new_object(
                "android/view/Surface",
                "(Landroid/graphics/SurfaceTexture;)V",
                &[JValue::Object(&texture)],
            )?;
            let surface = env.new_global_ref(surface)?;
            state.texture = Some((env.new_global_ref(texture)?, surface.clone()));
            Ok(Some(surface))
        }
    }
}

fn attach(env: &mut JNIEnv<'_>, state: &mut State, surface: &JObject<'_>, width: u32, height: u32) {
    // SAFETY: a live `Surface`; the window comes with a reference of ours.
    let window = unsafe { ANativeWindow_fromSurface(env.get_raw(), surface.as_raw()) };
    let Some(window) = NonNull::new(window) else {
        return;
    };
    let handle = wgpu::rwh::AndroidNdkWindowHandle::new(window);
    // SAFETY: the window lives while we hold our reference, which `detach`
    let made = unsafe {
        crate::instance::instance().create_surface_unsafe(wgpu::SurfaceTargetUnsafe::RawHandle {
            raw_display_handle: Some(wgpu::rwh::RawDisplayHandle::Android(
                wgpu::rwh::AndroidDisplayHandle::new(),
            )),
            raw_window_handle: wgpu::rwh::RawWindowHandle::AndroidNdk(handle),
        })
    };
    match made {
        Ok(made) => {
            let old = state.window.replace(window);
            views::attach(state.context_id, made, width, height);
            state.attached = Some((state.context_id, width, height));
            if let Some(old) = old {
                // SAFETY: our earlier reference; no surface uses it any more.
                unsafe { ANativeWindow_release(old.as_ptr()) };
            }
        }
        Err(err) => {
            // SAFETY: the reference taken above.
            unsafe { ANativeWindow_release(window.as_ptr()) };
            log::error!("webgpu.canvas: cannot make a surface: {err}");
        }
    }
}

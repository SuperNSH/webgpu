use std::{
    cell::RefCell,
    collections::BTreeMap,
    ffi::c_void,
    ptr::NonNull,
    rc::{Rc, Weak},
    sync::{
        Arc, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use nsh::{
    ComponentContext, Components, NativeComponent,
    jni::{
        JNIEnv,
        objects::{GlobalRef, JFloatArray, JObject, JValue},
        sys::jobject,
    },
    proxy::{self, Proxy},
};
use nsh_core::{JsonValue, prelude::*};
use parking_lot::Mutex;
use rustc_hash::FxHashSet;

use super::{
    frame_rate::{FRAME_RATE_COMPATIBILITY_DEFAULT, MIN_SURFACE_VOTE_SDK, MIN_VOTE_SDK, Timing},
    views,
};
use crate::api::canvas_context;

pub const COMPONENT: &str = "webgpu.canvas";

const PIXEL_FORMAT_OPAQUE: i32 = -1;
const PIXEL_FORMAT_TRANSLUCENT: i32 = -3;
const MATCH_PARENT: i32 = -1;
const ANDROID_Q: i32 = 29;
// why: SurfaceFlinger weighs frame-rate votes by display share; 16 px or less held a Pixel 8 at 20 Hz.
const PATCH_SIZE: i32 = 128;
const VIEW_VISIBLE: i32 = 0;

const LISTENS_TO: [&str; 4] = [
    "android.view.TextureView$SurfaceTextureListener",
    "android.view.SurfaceHolder$Callback",
    "android.view.View$OnLayoutChangeListener",
    "android.view.View$OnAttachStateChangeListener",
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
    #[allow(clippy::missing_const_for_thread_local)]
    static PATCHES: RefCell<Vec<Patch>> = const { RefCell::new(Vec::new()) };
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

struct FrameRateState {
    timing: Mutex<Timing>,
    last_frame_rate: Mutex<f32>,
    context: ComponentContext,
    handler: GlobalRef,
    runnable: GlobalRef,
}

struct Patch {
    root: GlobalRef,
    layer: GlobalRef,
    surface: GlobalRef,
    frame_rate: f32,
    voters: FxHashSet<u64>,
}

struct State {
    key: u64,
    alive: bool,
    context: ComponentContext,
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
    vote: Option<Arc<FrameRateState>>,
    vote_runnable: Option<Proxy>,
}

impl State {
    fn set_vote_active(&self, active: bool) {
        if let Some(vote) = &self.vote {
            vote.timing.lock().set_active(active);
        }
    }

    fn deactivate_vote(&self, env: &mut JNIEnv<'_>) {
        let Some(vote) = &self.vote else {
            return;
        };
        vote.timing.lock().set_active(false);
        remove_callbacks(env, vote.handler.as_obj(), vote.runnable.as_obj());
        match &self.child {
            Some((Backing::SurfaceView, view)) => clear_surface_vote(env, view.as_obj(), vote),
            _ => withdraw(env, self.key, None),
        }
    }

    fn detach(&mut self, env: &mut JNIEnv<'_>) {
        if let Some((id, _, _)) = self.attached.take() {
            views::set_on_presented(id, None);
            canvas_context::view_gone(id);
        }
        self.deactivate_vote(env);
        if let Some(window) = self.window.take() {
            // SAFETY: releases the reference ANativeWindow_fromSurface returned.
            unsafe { ANativeWindow_release(window.as_ptr()) };
        }
        if let Some((_, surface)) = self.texture.take() {
            release_object(env, surface.as_obj());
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
            context,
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
            vote: None,
            vote_runnable: None,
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
        if let Some(vote) = &state.vote {
            remove_callbacks(env, vote.handler.as_obj(), vote.runnable.as_obj());
        }
        state.detach(env);
        unlisten(env, &mut state);
        state.scheduled = None;
        CANVASES.with(|c| c.borrow_mut().remove(&state.key));
        drop(state.vote_runnable.take());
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
        Backing::SurfaceView => holder(env, view.as_obj()).and_then(|holder| {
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
    static SDK: OnceLock<i32> = OnceLock::new();
    *SDK.get_or_init(|| {
        let sdk = env
            .get_static_field("android/os/Build$VERSION", "SDK_INT", "I")
            .and_then(|v| v.i());
        match sdk {
            Ok(sdk) => sdk,
            Err(err) => {
                clear_exception(env);
                log::warn!("webgpu.canvas: cannot read SDK_INT: {err}");
                0
            }
        }
    })
}

fn holder<'a>(env: &mut JNIEnv<'a>, view: &JObject<'_>) -> nsh::jni::errors::Result<JObject<'a>> {
    env.call_method(view, "getHolder", "()Landroid/view/SurfaceHolder;", &[])?
        .l()
}

fn clear_exception(env: &mut JNIEnv<'_>) {
    if env.exception_check().unwrap_or(false) {
        let _ = env.exception_describe();
        let _ = env.exception_clear();
    }
}

fn release_object(env: &mut JNIEnv<'_>, obj: &JObject<'_>) {
    let _ = env.call_method(obj, "release", "()V", &[]);
    clear_exception(env);
}

fn close_transaction(env: &mut JNIEnv<'_>, tx: &JObject<'_>) {
    let _ = env.call_method(tx, "close", "()V", &[]);
    clear_exception(env);
}

fn remove_callbacks(env: &mut JNIEnv<'_>, handler: &JObject<'_>, runnable: &JObject<'_>) {
    let _ = env.call_method(
        handler,
        "removeCallbacks",
        "(Ljava/lang/Runnable;)V",
        &[JValue::Object(runnable)],
    );
    clear_exception(env);
}

fn post_delayed(
    env: &mut JNIEnv<'_>,
    handler: &JObject<'_>,
    runnable: &JObject<'_>,
    delay: Duration,
) -> bool {
    let millis = delay.as_nanos().div_ceil(1_000_000) as i64;
    match env
        .call_method(
            handler,
            "postDelayed",
            "(Ljava/lang/Runnable;J)Z",
            &[JValue::Object(runnable), JValue::Long(millis)],
        )
        .and_then(|v| v.z())
    {
        Ok(posted) => posted,
        Err(err) => {
            clear_exception(env);
            log::warn!("webgpu.canvas: cannot schedule frame-rate vote: {err}");
            false
        }
    }
}

fn has_preference(env: &mut JNIEnv<'_>, root: &JObject<'_>) -> nsh::jni::errors::Result<bool> {
    let params = env
        .call_method(
            root,
            "getLayoutParams",
            "()Landroid/view/ViewGroup$LayoutParams;",
            &[],
        )?
        .l()?;
    if params.is_null()
        || !env.is_instance_of(&params, "android/view/WindowManager$LayoutParams")?
    {
        return Ok(false);
    }
    let rate = env.get_field(&params, "preferredRefreshRate", "F")?.f()?;
    let mode = env.get_field(&params, "preferredDisplayModeId", "I")?.i()?;
    Ok(rate != 0.0 || mode != 0)
}

fn find_root<'local>(
    env: &mut JNIEnv<'local>,
    view: &JObject<'_>,
) -> nsh::jni::errors::Result<Option<JObject<'local>>> {
    if !env
        .call_method(view, "isAttachedToWindow", "()Z", &[])?
        .z()?
    {
        return Ok(None);
    }
    if env
        .call_method(view, "getWindowVisibility", "()I", &[])?
        .i()?
        != VIEW_VISIBLE
    {
        return Ok(None);
    }
    let root = env
        .call_method(view, "getRootView", "()Landroid/view/View;", &[])?
        .l()?;
    if root.is_null() || has_preference(env, &root)? {
        return Ok(None);
    }
    Ok(Some(root))
}

fn max_refresh_rate(env: &mut JNIEnv<'_>, view: &JObject<'_>) -> nsh::jni::errors::Result<f32> {
    let display = env
        .call_method(view, "getDisplay", "()Landroid/view/Display;", &[])?
        .l()?;
    if display.is_null() {
        return Ok(0.0);
    }
    let mode = env
        .call_method(&display, "getMode", "()Landroid/view/Display$Mode;", &[])?
        .l()?;
    if mode.is_null() {
        return Ok(0.0);
    }
    let mut max_rate = env.call_method(&mode, "getRefreshRate", "()F", &[])?.f()?;
    let alts = env
        .call_method(&mode, "getAlternativeRefreshRates", "()[F", &[])?
        .l()?;
    if !alts.is_null() {
        let alts = JFloatArray::from(alts);
        let len = env.get_array_length(&alts)?.max(0) as usize;
        if len > 0 {
            let mut rates = vec![0.0_f32; len];
            env.get_float_array_region(&alts, 0, &mut rates)?;
            for rate in rates {
                max_rate = max_rate.max(rate);
            }
        }
    }
    Ok(max_rate)
}

fn set_surface_frame_rate(
    env: &mut JNIEnv<'_>,
    view: &JObject<'_>,
    frame_rate: f32,
) -> nsh::jni::errors::Result<bool> {
    let holder = holder(env, view)?;
    if holder.is_null() {
        return Ok(false);
    }
    let surface = env
        .call_method(&holder, "getSurface", "()Landroid/view/Surface;", &[])?
        .l()?;
    if surface.is_null() {
        return Ok(false);
    }
    let valid = env.call_method(&surface, "isValid", "()Z", &[])?.z()?;
    if !valid {
        return Ok(false);
    }
    env.call_method(
        &surface,
        "setFrameRate",
        "(FI)V",
        &[
            JValue::Float(frame_rate),
            JValue::Int(FRAME_RATE_COMPATIBILITY_DEFAULT),
        ],
    )?;
    Ok(true)
}

fn clear_surface_vote(env: &mut JNIEnv<'_>, view: &JObject<'_>, vote: &FrameRateState) {
    let old = *vote.last_frame_rate.lock();
    if old == 0.0 {
        return;
    }
    *vote.last_frame_rate.lock() = 0.0;
    if let Err(err) = set_surface_frame_rate(env, view, 0.0) {
        clear_exception(env);
        log::warn!("webgpu.canvas: cannot clear surface frame rate: {err}");
    }
}

fn apply_initial_patch(
    env: &mut JNIEnv<'_>,
    surface: &JObject<'_>,
    layer: &JObject<'_>,
    tx: &JObject<'_>,
    frame_rate: f32,
) -> nsh::jni::errors::Result<bool> {
    let null = JObject::null();
    let canvas = env
        .call_method(
            surface,
            "lockCanvas",
            "(Landroid/graphics/Rect;)Landroid/graphics/Canvas;",
            &[JValue::Object(&null)],
        )?
        .l()?;
    if canvas.is_null() {
        return Ok(false);
    }
    let cleared = env
        .get_static_field(
            "android/graphics/PorterDuff$Mode",
            "CLEAR",
            "Landroid/graphics/PorterDuff$Mode;",
        )
        .and_then(|v| v.l())
        .and_then(|clear| {
            env.call_method(
                &canvas,
                "drawColor",
                "(ILandroid/graphics/PorterDuff$Mode;)V",
                &[JValue::Int(0), JValue::Object(&clear)],
            )
            .map(drop)
        });
    if cleared.is_err() {
        clear_exception(env);
    }
    let unlocked = env
        .call_method(
            surface,
            "unlockCanvasAndPost",
            "(Landroid/graphics/Canvas;)V",
            &[JValue::Object(&canvas)],
        )
        .map(drop);
    cleared?;
    unlocked?;
    env.call_method(
        tx,
        "setVisibility",
        "(Landroid/view/SurfaceControl;Z)Landroid/view/SurfaceControl$Transaction;",
        &[JValue::Object(layer), JValue::Bool(1)],
    )?;
    env.call_method(
        tx,
        "setFrameRate",
        "(Landroid/view/SurfaceControl;FI)Landroid/view/SurfaceControl$Transaction;",
        &[
            JValue::Object(layer),
            JValue::Float(frame_rate),
            JValue::Int(FRAME_RATE_COMPATIBILITY_DEFAULT),
        ],
    )?;
    env.call_method(tx, "apply", "()V", &[])?;
    Ok(true)
}

fn set_patch_frame_rate(
    env: &mut JNIEnv<'_>,
    layer: &JObject<'_>,
    frame_rate: f32,
) -> nsh::jni::errors::Result<()> {
    let tx = env.new_object("android/view/SurfaceControl$Transaction", "()V", &[])?;
    let applied = env
        .call_method(
            &tx,
            "setFrameRate",
            "(Landroid/view/SurfaceControl;FI)Landroid/view/SurfaceControl$Transaction;",
            &[
                JValue::Object(layer),
                JValue::Float(frame_rate),
                JValue::Int(FRAME_RATE_COMPATIBILITY_DEFAULT),
            ],
        )
        .and_then(|_| env.call_method(&tx, "apply", "()V", &[]))
        .map(drop);
    if applied.is_err() {
        clear_exception(env);
    }
    close_transaction(env, &tx);
    applied
}

impl Patch {
    fn create(
        env: &mut JNIEnv<'_>,
        view: &JObject<'_>,
        root: &JObject<'_>,
        frame_rate: f32,
    ) -> nsh::jni::errors::Result<Option<Self>> {
        let attached = env
            .call_method(
                view,
                "getRootSurfaceControl",
                "()Landroid/view/AttachedSurfaceControl;",
                &[],
            )?
            .l()?;
        if attached.is_null() {
            return Ok(None);
        }
        let builder = env.new_object("android/view/SurfaceControl$Builder", "()V", &[])?;
        let name = env.new_string("WebGPUFrameRateVote")?;
        let builder = env
            .call_method(
                &builder,
                "setName",
                "(Ljava/lang/String;)Landroid/view/SurfaceControl$Builder;",
                &[JValue::Object(&name)],
            )?
            .l()?;
        let builder = env
            .call_method(
                &builder,
                "setBufferSize",
                "(II)Landroid/view/SurfaceControl$Builder;",
                &[JValue::Int(PATCH_SIZE), JValue::Int(PATCH_SIZE)],
            )?
            .l()?;
        let builder = env
            .call_method(
                &builder,
                "setFormat",
                "(I)Landroid/view/SurfaceControl$Builder;",
                &[JValue::Int(PIXEL_FORMAT_TRANSLUCENT)],
            )?
            .l()?;
        let layer = env
            .call_method(&builder, "build", "()Landroid/view/SurfaceControl;", &[])?
            .l()?;
        let surface = match env.new_object(
            "android/view/Surface",
            "(Landroid/view/SurfaceControl;)V",
            &[JValue::Object(&layer)],
        ) {
            Ok(surface) => surface,
            Err(err) => {
                clear_exception(env);
                release_object(env, &layer);
                return Err(err);
            }
        };
        let refs = env.new_global_ref(root).and_then(|root| {
            Ok((
                root,
                env.new_global_ref(&layer)?,
                env.new_global_ref(&surface)?,
            ))
        });
        let (root_ref, layer_ref, surface_ref) = match refs {
            Ok(refs) => refs,
            Err(err) => {
                clear_exception(env);
                release_object(env, &surface);
                release_object(env, &layer);
                return Err(err);
            }
        };
        let tx = match env
            .call_method(
                &attached,
                "buildReparentTransaction",
                "(Landroid/view/SurfaceControl;)Landroid/view/SurfaceControl$Transaction;",
                &[JValue::Object(&layer)],
            )
            .and_then(|v| v.l())
        {
            Ok(tx) if !tx.is_null() => tx,
            Ok(_) => {
                release_object(env, &surface);
                release_object(env, &layer);
                return Ok(None);
            }
            Err(err) => {
                clear_exception(env);
                release_object(env, &surface);
                release_object(env, &layer);
                return Err(err);
            }
        };
        let applied = apply_initial_patch(env, &surface, &layer, &tx, frame_rate);
        if applied.is_err() {
            clear_exception(env);
        }
        close_transaction(env, &tx);
        match applied {
            Ok(true) => Ok(Some(Self {
                root: root_ref,
                layer: layer_ref,
                surface: surface_ref,
                frame_rate,
                voters: FxHashSet::default(),
            })),
            Ok(false) => {
                release_object(env, &surface);
                release_object(env, &layer);
                Ok(None)
            }
            Err(err) => {
                release_object(env, &surface);
                release_object(env, &layer);
                Err(err)
            }
        }
    }

    fn release(self, env: &mut JNIEnv<'_>) {
        if let Ok(tx) = env.new_object("android/view/SurfaceControl$Transaction", "()V", &[]) {
            let null = JObject::null();
            let reparented = env.call_method(
                &tx,
                "reparent",
                "(Landroid/view/SurfaceControl;Landroid/view/SurfaceControl;)Landroid/view/SurfaceControl$Transaction;",
                &[JValue::Object(self.layer.as_obj()), JValue::Object(&null)],
            );
            if reparented.is_ok() {
                let _ = env.call_method(&tx, "apply", "()V", &[]);
            }
            clear_exception(env);
            close_transaction(env, &tx);
        } else {
            clear_exception(env);
        }
        release_object(env, self.surface.as_obj());
        release_object(env, self.layer.as_obj());
    }
}

fn withdraw(env: &mut JNIEnv<'_>, key: u64, keep: Option<&JObject<'_>>) {
    let mut empty = Vec::new();
    PATCHES.with_borrow_mut(|patches| {
        let mut i = 0;
        while i < patches.len() {
            let same = keep.is_some_and(|root| {
                env.is_same_object(patches[i].root.as_obj(), root)
                    .unwrap_or(false)
            });
            if !same && patches[i].voters.remove(&key) && patches[i].voters.is_empty() {
                empty.push(patches.swap_remove(i));
                continue;
            }
            i += 1;
        }
    });
    for patch in empty {
        patch.release(env);
    }
}

fn clear_vote_for(
    env: &mut JNIEnv<'_>,
    key: u64,
    kind: Backing,
    view: &JObject<'_>,
    vote: &FrameRateState,
) {
    match kind {
        Backing::TextureView => withdraw(env, key, None),
        Backing::SurfaceView => clear_surface_vote(env, view, vote),
    }
}

fn vote_on_root(
    env: &mut JNIEnv<'_>,
    view: &JObject<'_>,
    root: &JObject<'_>,
    key: u64,
    frame_rate: f32,
) -> nsh::jni::errors::Result<()> {
    let existing = PATCHES.with_borrow_mut(|patches| {
        let patch = patches
            .iter_mut()
            .find(|p| env.is_same_object(p.root.as_obj(), root).unwrap_or(false))?;
        patch.voters.insert(key);
        Some((patch.layer.clone(), patch.frame_rate))
    });
    if let Some((layer, old_rate)) = existing {
        if frame_rate != old_rate {
            set_patch_frame_rate(env, layer.as_obj(), frame_rate)?;
            PATCHES.with_borrow_mut(|patches| {
                if let Some(patch) = patches
                    .iter_mut()
                    .find(|p| env.is_same_object(p.root.as_obj(), root).unwrap_or(false))
                {
                    patch.frame_rate = frame_rate;
                }
            });
        }
        return Ok(());
    }
    let Some(mut patch) = Patch::create(env, view, root, frame_rate)? else {
        return Ok(());
    };
    patch.voters.insert(key);
    let duplicate = PATCHES.with_borrow_mut(|patches| {
        if let Some(existing) = patches
            .iter_mut()
            .find(|p| env.is_same_object(p.root.as_obj(), root).unwrap_or(false))
        {
            existing.voters.insert(key);
            Some(patch)
        } else {
            patches.push(patch);
            None
        }
    });
    if let Some(duplicate) = duplicate {
        duplicate.release(env);
    }
    Ok(())
}

fn update_vote(env: &mut JNIEnv<'_>, key: u64) {
    let Some(state) = CANVASES.with(|c| c.borrow().get(&key).and_then(Weak::upgrade)) else {
        withdraw(env, key, None);
        return;
    };
    let (alive, child, vote) = {
        let Ok(state) = state.try_borrow() else {
            return;
        };
        (state.alive, state.child.clone(), state.vote.clone())
    };
    let (true, Some((kind, view)), Some(vote)) = (alive, child, vote) else {
        withdraw(env, key, None);
        return;
    };
    remove_callbacks(env, vote.handler.as_obj(), vote.runnable.as_obj());
    let delay = vote.timing.lock().poll_vote(Instant::now());
    let Some(delay) = delay else {
        clear_vote_for(env, key, kind, view.as_obj(), &vote);
        return;
    };
    let applied = (|| -> nsh::jni::errors::Result<()> {
        let Some(root) = find_root(env, view.as_obj())? else {
            clear_vote_for(env, key, kind, view.as_obj(), &vote);
            return Ok(());
        };
        let rate = max_refresh_rate(env, view.as_obj())?;
        if !rate.is_finite() || rate <= 0.0 {
            clear_vote_for(env, key, kind, view.as_obj(), &vote);
            return Ok(());
        }
        match kind {
            Backing::TextureView => {
                withdraw(env, key, Some(&root));
                vote_on_root(env, view.as_obj(), &root, key, rate)
            }
            Backing::SurfaceView => {
                let old = *vote.last_frame_rate.lock();
                if old != rate && set_surface_frame_rate(env, view.as_obj(), rate)? {
                    *vote.last_frame_rate.lock() = rate;
                }
                Ok(())
            }
        }
    })();
    if let Err(err) = applied {
        clear_exception(env);
        log::warn!("webgpu.canvas: cannot update frame-rate vote: {err}");
    }
    if !post_delayed(env, vote.handler.as_obj(), vote.runnable.as_obj(), delay) {
        vote.timing.lock().clear_pending();
    }
}

fn on_presented(vote: &FrameRateState) {
    if !vote.timing.lock().record_present(Instant::now()) {
        return;
    }
    let posted = vote.context.with_env(|env| {
        let result = env
            .call_method(
                vote.handler.as_obj(),
                "post",
                "(Ljava/lang/Runnable;)Z",
                &[JValue::Object(vote.runnable.as_obj())],
            )
            .and_then(|v| v.z());
        if result.is_err() {
            clear_exception(env);
        }
        result
    });
    if !matches!(posted, Ok(true)) {
        if let Err(err) = posted {
            log::warn!("webgpu.canvas: cannot post frame-rate vote: {err}");
        }
        vote.timing.lock().clear_pending();
    }
}

fn create_vote(
    env: &mut JNIEnv<'_>,
    context: &ComponentContext,
    key: u64,
) -> nsh::jni::errors::Result<(Arc<FrameRateState>, Proxy)> {
    let looper = env
        .call_static_method(
            "android/os/Looper",
            "getMainLooper",
            "()Landroid/os/Looper;",
            &[],
        )?
        .l()?;
    let handler = env.new_object(
        "android/os/Handler",
        "(Landroid/os/Looper;)V",
        &[JValue::Object(&looper)],
    )?;
    let runnable = proxy::implement(env, &["java.lang.Runnable"], move |env, _, _| {
        update_vote(env, key);
        Ok(None)
    })?;
    let state = Arc::new(FrameRateState {
        timing: Mutex::new(Timing::default()),
        last_frame_rate: Mutex::new(0.0),
        context: context.clone(),
        handler: env.new_global_ref(handler)?,
        runnable: env.new_global_ref(runnable.as_obj())?,
    });
    Ok((state, runnable))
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
        "onViewDetachedFromWindow" => {
            with_state(env, key, |env, state| state.deactivate_vote(env));
            Ok(None)
        }
        "onViewAttachedToWindow" => {
            with_state(env, key, |_, state| {
                if state.attached.is_some() {
                    state.set_vote_active(true);
                }
            });
            update_vote(env, key);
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
            let holder = holder(env, view.as_obj())?;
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
    env.call_method(
        view.as_obj(),
        "addOnAttachStateChangeListener",
        "(Landroid/view/View$OnAttachStateChangeListener;)V",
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
        Backing::SurfaceView => holder(env, view.as_obj()).and_then(|holder| {
            env.call_method(
                &holder,
                "removeCallback",
                "(Landroid/view/SurfaceHolder$Callback;)V",
                &[JValue::Object(listener.as_obj())],
            )
            .map(drop)
        }),
    };
    clear_exception(env);
    let _ = env.call_method(
        view.as_obj(),
        "removeOnLayoutChangeListener",
        "(Landroid/view/View$OnLayoutChangeListener;)V",
        &[JValue::Object(listener.as_obj())],
    );
    clear_exception(env);
    let _ = env.call_method(
        view.as_obj(),
        "removeOnAttachStateChangeListener",
        "(Landroid/view/View$OnAttachStateChangeListener;)V",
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
                let min_sdk = match kind {
                    Backing::TextureView => MIN_VOTE_SDK,
                    Backing::SurfaceView => MIN_SURFACE_VOTE_SDK,
                };
                if sdk_int(env) >= min_sdk {
                    match create_vote(env, &state.context, state.key) {
                        Ok((vote, runnable)) => {
                            state.vote = Some(vote);
                            state.vote_runnable = Some(runnable);
                        }
                        Err(err) => {
                            clear_exception(env);
                            log::warn!("webgpu.canvas: cannot create frame-rate vote: {err}");
                        }
                    }
                }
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
            let holder = holder(env, view.as_obj())?;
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
    // SAFETY: the window lives until detach releases our reference.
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
            if let Some(vote) = state.vote.clone() {
                vote.timing.lock().set_active(true);
                *vote.last_frame_rate.lock() = 0.0;
                views::set_on_presented(
                    state.context_id,
                    Some(Arc::new(move || on_presented(&vote))),
                );
            }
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

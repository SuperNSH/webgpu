use std::sync::{
    Arc,
    atomic::{AtomicU32, AtomicUsize, Ordering},
};

use nsh_core::{JsonValue, prelude::*};
use parking_lot::{Condvar, Mutex, MutexGuard};
use rustc_hash::{FxBuildHasher, FxHashMap, FxHashSet};
use serde::Deserialize;
use serde_json::json;

use crate::{
    api::{device::DeviceEntry, texture::TextureEntry, texture_view::TextureViewEntry},
    color::{self, Convert, Converter, Show},
    convert::{de, parse, texture_format_name},
    error::{ErrorName, GpuError, GpuErrorKind, NativeError, guard},
    registry::{self, Entry, Id},
    surface::{offscreen, views},
};

#[cfg(target_vendor = "apple")]
const PREMULTIPLIED: wgpu::CompositeAlphaMode = wgpu::CompositeAlphaMode::PostMultiplied;
#[cfg(not(target_vendor = "apple"))]
const PREMULTIPLIED: wgpu::CompositeAlphaMode = wgpu::CompositeAlphaMode::PreMultiplied;

const SPEC_USAGE: u32 = 0x1f;

const RENDER_ATTACHMENT: u32 = 0x10;
const VERSION_CHANGED_BIT: f64 = 4_294_967_296.0;

fn pack_texture_and_changed(id: u32, changed: bool) -> f64 {
    f64::from(id) + if changed { VERSION_CHANGED_BIT } else { 0.0 }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Configuration {
    device: Id,
    #[serde(deserialize_with = "de::value")]
    format: wgpu::TextureFormat,
    #[serde(default = "render_attachment")]
    usage: u32,
    #[serde(default, deserialize_with = "de::vec")]
    view_formats: Vec<wgpu::TextureFormat>,
    #[serde(default)]
    color_space: Option<String>,
    #[serde(default)]
    tone_mapping: Option<ToneMapping>,
    #[serde(default)]
    alpha_mode: Option<String>,
    width: u32,
    height: u32,
}

#[derive(Debug, Deserialize)]
struct ToneMapping {
    #[serde(default)]
    mode: Option<String>,
}

fn render_attachment() -> u32 {
    RENDER_ATTACHMENT
}

#[derive(Clone)]
struct Config {
    device_id: Id,
    device: wgpu::Device,
    queue: wgpu::Queue,
    adapter: Option<wgpu::Adapter>,
    format: wgpu::TextureFormat,
    usage: wgpu::TextureUsages,
    view_formats: Arc<[wgpu::TextureFormat]>,
    alpha_mode: wgpu::CompositeAlphaMode,
    color_space: wgpu::SurfaceColorSpace,
    width: u32,
    height: u32,
    shown: Option<Shown>,
}

#[derive(Clone)]
struct Shown {
    format: wgpu::TextureFormat,
    blitter: Arc<Show>,
}

static SHOWN: Mutex<FxHashMap<(Id, wgpu::TextureFormat), Shown>> =
    Mutex::new(FxHashMap::with_hasher(FxBuildHasher));

type ConvertedKey = (Id, wgpu::TextureFormat, Convert);

static CONVERTED: Mutex<FxHashMap<ConvertedKey, Shown>> =
    Mutex::new(FxHashMap::with_hasher(FxBuildHasher));

pub(crate) fn forget_shown(device_id: Id) {
    CONVERTED.lock().retain(|key, _| key.0 != device_id);
    let mut removed = Vec::new();
    let mut cache = SHOWN.lock();
    cache.retain(|&(id, _), shown| {
        if id == device_id {
            removed.push(shown.clone());
            false
        } else {
            true
        }
    });
    drop(cache);
    drop(removed);
}

fn cached_shown(
    cache: &Mutex<FxHashMap<(Id, wgpu::TextureFormat), Shown>>,
    device_id: Id,
    device: &wgpu::Device,
    format: wgpu::TextureFormat,
) -> Shown {
    if let Some(shown) = cache.lock().get(&(device_id, format)).cloned() {
        return shown;
    }
    let made = Shown::new(device, format);
    cache
        .lock()
        .entry((device_id, format))
        .or_insert_with(|| made.clone())
        .clone()
}

impl Shown {
    fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        Self {
            format,
            blitter: Arc::new(Show::Copy(wgpu::util::TextureBlitter::new(device, format))),
        }
    }

    fn converting(
        device_id: Id,
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
        space: wgpu::SurfaceColorSpace,
        convert: Convert,
    ) -> Self {
        CONVERTED
            .lock()
            .entry((device_id, format, convert))
            .or_insert_with(|| Self {
                format,
                blitter: Arc::new(Show::Convert(
                    Converter::new(device, format, convert),
                    space,
                )),
            })
            .clone()
    }

    fn space(&self) -> Option<wgpu::SurfaceColorSpace> {
        match &*self.blitter {
            Show::Copy(_) => None,
            Show::Convert(_, space) => Some(*space),
        }
    }

    fn cached(device_id: Id, device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        cached_shown(&SHOWN, device_id, device, format)
    }
}

fn requested_color_space(space: Option<&str>, tone: Option<&str>) -> wgpu::SurfaceColorSpace {
    use wgpu::SurfaceColorSpace as S;
    match (space == Some("display-p3"), tone == Some("extended")) {
        (false, false) => S::Srgb,
        (true, false) => S::DisplayP3,
        (false, true) => S::ExtendedSrgb,
        (true, true) => S::ExtendedDisplayP3,
    }
}

fn color_space(
    requested: wgpu::SurfaceColorSpace,
    offered: wgpu::SurfaceColorSpaces,
) -> wgpu::SurfaceColorSpace {
    use wgpu::SurfaceColorSpace as S;
    let chain: &[S] = match requested {
        S::ExtendedDisplayP3 => &[S::ExtendedDisplayP3, S::DisplayP3, S::ExtendedSrgb, S::Srgb],
        S::ExtendedSrgb => &[S::ExtendedSrgb, S::Srgb],
        S::DisplayP3 => &[S::DisplayP3, S::Srgb],
        _ => &[S::Srgb],
    };
    chain
        .iter()
        .copied()
        .find(|space| space.to_color_spaces().is_some_and(|f| offered.contains(f)))
        .unwrap_or(S::Auto)
}

fn shown_as(
    format: wgpu::TextureFormat,
    alpha_mode: wgpu::CompositeAlphaMode,
) -> Option<wgpu::TextureFormat> {
    if !cfg!(windows) || format != wgpu::TextureFormat::Rgba16Float {
        return None;
    }
    Some(if alpha_mode == wgpu::CompositeAlphaMode::Opaque {
        wgpu::TextureFormat::Rgb10a2Unorm
    } else {
        wgpu::TextureFormat::Bgra8Unorm
    })
}

struct Fit<'a> {
    format: wgpu::TextureFormat,
    usage: wgpu::TextureUsages,
    view_formats: bool,
    opaque: bool,
    formats: &'a [wgpu::TextureFormat],
    usages: wgpu::TextureUsages,
    surface_view_formats: bool,
}

fn fitted(fit: &Fit) -> Option<wgpu::TextureFormat> {
    use wgpu::TextureFormat::{Bgra8Unorm, Rgb10a2Unorm, Rgba8Unorm};

    let has_format = fit.formats.contains(&fit.format);
    if fit.formats.is_empty()
        || !fit.usages.contains(wgpu::TextureUsages::RENDER_ATTACHMENT)
        || (has_format
            && fit.usages.contains(fit.usage)
            && (!fit.view_formats || fit.surface_view_formats))
    {
        return None;
    }
    if has_format {
        return Some(fit.format);
    }
    let deep = fit.opaque.then_some(Rgb10a2Unorm);
    deep.into_iter()
        .chain([Bgra8Unorm, Rgba8Unorm])
        .find(|format| fit.formats.contains(format))
}

fn blit_extra(has_shown: bool) -> wgpu::TextureUsages {
    if has_shown {
        wgpu::TextureUsages::empty()
    } else {
        wgpu::TextureUsages::COPY_DST
    }
}

fn acquire_usage(
    base: wgpu::TextureUsages,
    extra: wgpu::TextureUsages,
    offered: Option<wgpu::TextureUsages>,
) -> wgpu::TextureUsages {
    match offered {
        Some(offered) => base | (extra & offered),
        None => base | extra,
    }
}

impl Config {
    fn fit(&mut self, surface: &wgpu::Surface<'static>) -> Option<wgpu::SurfaceCapabilities> {
        let opaque = self.alpha_mode == wgpu::CompositeAlphaMode::Opaque;
        if let Some(adapter) = self.adapter.as_ref() {
            let caps = surface.get_capabilities(adapter);
            let default = shown_as(self.format, self.alpha_mode).unwrap_or_else(|| {
                if caps.formats.contains(&self.format) {
                    self.format
                } else {
                    wgpu::TextureFormat::Bgra8Unorm
                }
            });
            if let Some((format, space, convert)) =
                color::converted(self.color_space, self.format, default, !opaque, |format| {
                    caps.color_spaces(format)
                })
            {
                self.shown = Some(Shown::converting(
                    self.device_id,
                    &self.device,
                    format,
                    space,
                    convert,
                ));
                return Some(caps);
            }
        }
        let mut caps = None;
        let format = shown_as(self.format, self.alpha_mode).or_else(|| {
            let adapter = self.adapter.as_ref()?;
            let c = surface.get_capabilities(adapter);
            let format = fitted(&Fit {
                format: self.format,
                usage: self.usage,
                view_formats: !self.view_formats.is_empty(),
                opaque,
                formats: &c.formats,
                usages: c.usages,
                surface_view_formats: adapter
                    .get_downlevel_capabilities()
                    .flags
                    .contains(wgpu::DownlevelFlags::SURFACE_VIEW_FORMATS),
            });
            caps = Some(c);
            format
        });
        self.shown = format.map(|format| Shown::cached(self.device_id, &self.device, format));
        caps
    }

    fn surface(
        &self,
        surface: &wgpu::Surface<'static>,
        extra: wgpu::TextureUsages,
        caps: Option<&wgpu::SurfaceCapabilities>,
    ) -> wgpu::SurfaceConfiguration {
        let fetched;
        let caps = match caps {
            Some(caps) => Some(caps),
            None => {
                fetched = self.adapter.as_ref().map(|a| surface.get_capabilities(a));
                fetched.as_ref()
            }
        };
        let offered = caps.map_or(&[][..], |c| c.alpha_modes.as_slice());
        let target = self.shown.as_ref().map_or(self.format, |s| s.format);
        let converted = self.shown.as_ref().and_then(Shown::space);
        let color_space = converted.unwrap_or_else(|| {
            caps.map_or(wgpu::SurfaceColorSpace::Auto, |c| {
                color_space(self.color_space, c.color_spaces(target))
            })
        });
        if let Some(shown) = &self.shown {
            return wgpu::SurfaceConfiguration {
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                format: shown.format,
                width: self.width,
                height: self.height,
                present_mode: wgpu::PresentMode::Fifo,
                desired_maximum_frame_latency: 2,
                alpha_mode: alpha_mode(self.alpha_mode, offered),
                view_formats: Vec::new(),
                color_space,
            };
        }
        let usage = acquire_usage(self.usage, extra, caps.map(|c| c.usages));
        wgpu::SurfaceConfiguration {
            usage,
            format: self.format,
            width: self.width,
            height: self.height,
            present_mode: wgpu::PresentMode::Fifo,
            desired_maximum_frame_latency: 2,
            alpha_mode: alpha_mode(self.alpha_mode, offered),
            view_formats: self.view_formats.to_vec(),
            color_space,
        }
    }

    fn offscreen(&self) -> (wgpu::Texture, wgpu::TextureView) {
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("canvas (offscreen)"),
            size: wgpu::Extent3d {
                width: self.width,
                height: self.height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: self.format,
            usage: self.usage
                | wgpu::TextureUsages::COPY_SRC
                | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &self.view_formats,
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        (texture, view)
    }
}

fn alpha_mode(
    requested: wgpu::CompositeAlphaMode,
    offered: &[wgpu::CompositeAlphaMode],
) -> wgpu::CompositeAlphaMode {
    if offered.is_empty() || offered.contains(&requested) {
        requested
    } else if offered.contains(&wgpu::CompositeAlphaMode::Opaque) {
        wgpu::CompositeAlphaMode::Opaque
    } else {
        offered[0]
    }
}

enum Source {
    Surface(SurfaceFrame),
    Offscreen,
}

struct SurfaceFrame {
    texture: wgpu::SurfaceTexture,
    surface: Arc<wgpu::Surface<'static>>,
    queue: wgpu::Queue,
}

struct Frame {
    id: Id,
    source: Source,
}

#[cfg(not(target_arch = "wasm32"))]
fn now_ms() -> f64 {
    use std::{sync::LazyLock, time::Instant};

    static EPOCH: LazyLock<Instant> = LazyLock::new(Instant::now);
    EPOCH.elapsed().as_secs_f64() * 1000.0
}

#[cfg(target_arch = "wasm32")]
fn now_ms() -> f64 {
    0.0
}

fn bytes_per_buffer(width: u32, height: u32, format: wgpu::TextureFormat) -> u64 {
    u64::from(width) * u64::from(height) * u64::from(format.block_copy_size(None).unwrap_or(4))
}

enum Acquisition {
    Surface,
    Offscreen,
    SurfaceFailure,
}

#[derive(Clone, Copy)]
struct FrameStats {
    started_at: f64,
    time_to_first_frame: Option<f64>,
    presented: u64,
    acquired: u64,
    offscreen_acquisitions: u64,
    acquire_failures: u64,
    present_failures: u64,
    total_acquisition_time: f64,
    total_presentation_time: f64,
}

impl Default for FrameStats {
    fn default() -> Self {
        Self {
            started_at: now_ms(),
            time_to_first_frame: None,
            presented: 0,
            acquired: 0,
            offscreen_acquisitions: 0,
            acquire_failures: 0,
            present_failures: 0,
            total_acquisition_time: 0.0,
            total_presentation_time: 0.0,
        }
    }
}

impl FrameStats {
    fn on_acquire(&mut self, source: Acquisition, duration: f64) {
        self.acquired += 1;
        self.total_acquisition_time += duration;
        if !matches!(source, Acquisition::Surface) {
            self.offscreen_acquisitions += 1;
        }
        if matches!(source, Acquisition::SurfaceFailure) {
            self.acquire_failures += 1;
        }
    }

    fn on_present(&mut self, succeeded: bool, start: f64, end: f64) {
        self.total_presentation_time += end - start;
        if !succeeded {
            self.present_failures += 1;
            return;
        }
        if self.time_to_first_frame.is_none() {
            self.time_to_first_frame = Some(end - self.started_at);
        }
        self.presented += 1;
    }

    fn to_json(self) -> JsonValue {
        json!({
            "timeToFirstFrame": self.time_to_first_frame,
            "presented": self.presented,
            "acquired": self.acquired,
            "offscreenAcquisitions": self.offscreen_acquisitions,
            "acquireFailures": self.acquire_failures,
            "presentFailures": self.present_failures,
            "totalAcquisitionTime": self.total_acquisition_time,
            "totalPresentationTime": self.total_presentation_time,
        })
    }
}

struct Blit {
    done: bool,
    presented: Option<(f64, f64)>,
}

#[derive(Default)]
struct Context {
    frame: Option<Frame>,
    orphan: Option<Frame>,
    config: Option<Config>,
    configured: Option<Arc<wgpu::Surface<'static>>>,
    offscreen: Option<(wgpu::Texture, wgpu::TextureView)>,
    offscreen_presented: bool,
    offscreen_acquired: bool,
    frames_stats: FrameStats,
    busy: bool,
    occluded: bool,
    destroyed: bool,
    holders: u32,
    frames: Vec<Id>,
}

impl Context {
    fn clear_offscreen(&mut self) {
        self.offscreen = None;
        self.offscreen_presented = false;
        self.offscreen_acquired = false;
    }

    fn end_frame(&mut self) -> Option<Frame> {
        self.frame.take()
    }

    fn shows(&self, surface: &Arc<wgpu::Surface<'static>>) -> bool {
        self.configured
            .as_ref()
            .is_some_and(|c| Arc::ptr_eq(c, surface))
    }

    fn retired(&self, id: u32) -> bool {
        self.destroyed && self.holders == 0 && views::get(id).is_none()
    }

    fn track_frame(&mut self, id: Id) {
        // why: a context can present for its whole life without a reconfigure draining this.
        if self.frames.len() >= 64 && self.frames.len().is_power_of_two() {
            self.frames.retain(|id| registry::contains(*id));
        }
        self.frames.push(id);
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct Native {
    pointer: usize,
    width: f64,
    height: f64,
    scale: f64,
    version: u32,
}

static CONTEXTS: Mutex<FxHashMap<u32, Context>> = Mutex::new(FxHashMap::with_hasher(FxBuildHasher));
static DESTROYED: Mutex<FxHashSet<u32>> = Mutex::new(FxHashSet::with_hasher(FxBuildHasher));
static IDLE: Condvar = Condvar::new();
static NATIVE: Mutex<FxHashMap<u32, Native>> = Mutex::new(FxHashMap::with_hasher(FxBuildHasher));
static NEXT_CONTEXT: AtomicU32 = AtomicU32::new(1);
static NATIVE_VERSION: AtomicU32 = AtomicU32::new(1);
static TEARDOWN_PANICS: AtomicUsize = AtomicUsize::new(0);

fn contexts() -> MutexGuard<'static, FxHashMap<u32, Context>> {
    CONTEXTS.lock()
}

fn idle_contexts(context_id: u32) -> MutexGuard<'static, FxHashMap<u32, Context>> {
    let mut all = contexts();
    while all.get(&context_id).is_some_and(|ctx| ctx.busy) {
        IDLE_WAITERS.fetch_add(1, Ordering::Relaxed);
        IDLE.wait(&mut all);
        IDLE_WAITERS.fetch_sub(1, Ordering::Relaxed);
    }
    all
}

static IDLE_WAITERS: AtomicUsize = AtomicUsize::new(0);

struct Busy(u32);

impl Busy {
    fn new(context_id: u32, ctx: &mut Context) -> Self {
        ctx.busy = true;
        Self(context_id)
    }

    fn finish(self, all: &mut FxHashMap<u32, Context>) {
        if let Some(ctx) = all.get_mut(&self.0) {
            ctx.busy = false;
        }
        std::mem::forget(self);
        wake_idle();
    }
}

fn wake_idle() {
    if IDLE_WAITERS.load(Ordering::Relaxed) > 0 {
        IDLE.notify_all();
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        if let Some(ctx) = contexts().get_mut(&self.0) {
            ctx.busy = false;
        }
        wake_idle();
    }
}

fn destroyed() -> MutexGuard<'static, FxHashSet<u32>> {
    DESTROYED.lock()
}

fn natives() -> MutexGuard<'static, FxHashMap<u32, Native>> {
    NATIVE.lock()
}

pub fn set_native(context_id: u32, pointer: usize, width: f64, height: f64, scale: f64) {
    natives().insert(
        context_id,
        Native {
            pointer,
            width,
            height,
            scale,
            version: NATIVE_VERSION.fetch_add(1, Ordering::Relaxed),
        },
    );
}

pub fn set_occluded(context_id: u32, occluded: bool) {
    if let Some(ctx) = contexts().get_mut(&context_id) {
        ctx.occluded = occluded;
    }
}

pub fn surface_attached(context_id: u32) {
    let Some(view) = views::get(context_id) else {
        return;
    };
    let result = guard(|| {
        let (mut config, busy) = {
            let mut all = contexts();
            let Some(ctx) = all.get_mut(&context_id) else {
                return Ok(());
            };
            if ctx.frame.is_some() || ctx.busy || ctx.shows(&view.surface) {
                return Ok(());
            }
            let Some(config) = ctx.config.clone() else {
                return Ok(());
            };
            (config, Busy::new(context_id, ctx))
        };
        let caps = config.fit(&view.surface);
        let blit = {
            let mut all = contexts();
            let still_attached =
                views::get(context_id).is_some_and(|v| Arc::ptr_eq(&v.surface, &view.surface));
            let Some(ctx) = all.get_mut(&context_id) else {
                busy.finish(&mut all);
                return Ok(());
            };
            if !still_attached || ctx.frame.is_some() {
                busy.finish(&mut all);
                return Ok(());
            }
            let Some(current) = ctx.config.as_mut() else {
                busy.finish(&mut all);
                return Ok(());
            };
            current.shown = config.shown.clone();
            ctx.configured = Some(Arc::clone(&view.surface));
            ctx.offscreen.clone().filter(|_| ctx.offscreen_presented)
        };
        let extra = if blit.is_some() {
            wgpu::TextureUsages::COPY_DST
        } else {
            wgpu::TextureUsages::empty()
        };
        configure_view(context_id, &view.surface, &config, extra, caps.as_ref())?;
        if let Some((offscreen, offscreen_view)) = blit {
            let outcome = blit_and_present(
                context_id,
                &view.surface,
                &config,
                &offscreen,
                &offscreen_view,
            );
            if outcome.done {
                shown_frame(context_id, &offscreen, outcome.presented);
            }
        }
        drop(busy);
        Ok(())
    });
    if let Err(error) = result {
        log_error(context_id, &error);
    }
}

#[cfg(all(target_os = "linux", any(test, feature = "surfaces")))]
pub fn offscreen_shown(context_id: u32) {
    let pending = {
        let all = contexts();
        all.get(&context_id).and_then(|ctx| {
            if ctx.frame.is_some() || !ctx.offscreen_presented {
                return None;
            }
            let (texture, _) = ctx.offscreen.clone()?;
            let config = ctx.config.clone()?;
            Some((texture, config))
        })
    };
    let Some((texture, config)) = pending else {
        return;
    };
    let Ok(device) = DeviceEntry::get(config.device_id) else {
        return;
    };
    if offscreen::deliver(
        context_id,
        &device,
        &deliverable(&config, &texture),
        config.alpha_mode == wgpu::CompositeAlphaMode::Opaque,
    )
    .is_ok_and(|delivered| delivered)
    {
        shown_frame(context_id, &texture, None);
    }
}

pub fn view_gone(context_id: u32) {
    let result = std::panic::catch_unwind(|| detach_view(context_id));
    if let Err(panic) = result {
        TEARDOWN_PANICS.fetch_add(1, Ordering::Relaxed);
        let what = panic
            .downcast_ref::<&str>()
            .map(|s| (*s).to_owned())
            .or_else(|| panic.downcast_ref::<String>().cloned())
            .unwrap_or_default();
        log_error(context_id, &format!("detaching its view panicked: {what}"));
    }
}

fn detach_view(context_id: u32) {
    natives().remove(&context_id);
    let (view, gone) = {
        let mut all = contexts();
        if let Some(ctx) = all.get_mut(&context_id) {
            ctx.configured = None;
            if let Some(Frame {
                source: Source::Surface(_),
                ..
            }) = ctx.frame
            {
                ctx.orphan = ctx.frame.take();
            }
        }
        let view = views::take(context_id);
        let gone = match all.get(&context_id) {
            Some(ctx) if ctx.retired(context_id) => retire(&mut all, context_id),
            _ => None,
        };
        (view, gone)
    };
    drop(gone);
    drop(view);
}

fn retire(all: &mut FxHashMap<u32, Context>, context_id: u32) -> Option<Context> {
    all.remove(&context_id)
}

pub(crate) fn track_frame(context: Option<u32>, id: Id) {
    if let Some(context) = context
        && let Some(ctx) = contexts().get_mut(&context)
    {
        ctx.track_frame(id);
    }
}

fn expire_frames(context: u32) {
    let ids = contexts()
        .get_mut(&context)
        .map(|ctx| std::mem::take(&mut ctx.frames))
        .unwrap_or_default();
    if ids.is_empty() {
        return;
    }
    let mut groups: FxHashMap<(Id, wgpu::TextureFormat), (Vec<Id>, Vec<Id>)> = FxHashMap::default();
    for id in ids {
        match registry::tag_of(id) {
            TextureEntry::TAG => {
                if let Ok(Some((device, format))) = registry::with(id, |t: &TextureEntry| {
                    (t.frame_of == Some(context)).then_some((t.device, t.texture.format()))
                }) {
                    groups.entry((device, format)).or_default().0.push(id);
                }
            }
            TextureViewEntry::TAG => {
                if let Ok(Some((device, format))) = registry::with(id, |v: &TextureViewEntry| {
                    (v.frame_of == Some(context)).then_some((v.device, v.view.texture().format()))
                }) {
                    groups.entry((device, format)).or_default().1.push(id);
                }
            }
            _ => {}
        }
    }
    let size = wgpu::Extent3d {
        width: 1,
        height: 1,
        depth_or_array_layers: 1,
    };
    let usage = wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING;
    for ((device, format), (textures, views)) in groups {
        let Ok(entry) = DeviceEntry::get(device) else {
            for id in textures.into_iter().chain(views) {
                registry::release(id);
            }
            continue;
        };
        let texture = expired(&entry.device, size, format, usage);
        let view = (!views.is_empty())
            .then(|| texture.create_view(&wgpu::TextureViewDescriptor::default()));
        texture.destroy();
        for id in textures {
            registry::replace(
                id,
                TextureEntry {
                    texture: texture.clone(),
                    device,
                    frame_of: None,
                    tracked: None,
                },
            );
        }
        if let Some(view) = view {
            for id in views {
                registry::replace(
                    id,
                    TextureViewEntry {
                        view: view.clone(),
                        device,
                        frame_of: None,
                    },
                );
            }
        }
    }
}

fn expired(
    device: &wgpu::Device,
    size: wgpu::Extent3d,
    format: wgpu::TextureFormat,
    usage: wgpu::TextureUsages,
) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("an expired canvas frame"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage,
        view_formats: &[],
    })
}

fn log_error(context_id: u32, error: &str) {
    eprintln!("nsh-webgpu: canvas {context_id}: {error}");
}

fn configure_view(
    context_id: u32,
    surface: &Arc<wgpu::Surface<'static>>,
    config: &Config,
    extra: wgpu::TextureUsages,
    caps: Option<&wgpu::SurfaceCapabilities>,
) -> Result<(), NativeError> {
    reconfigure(context_id, surface, config, extra, caps)?;
    #[cfg(all(feature = "surfaces", windows))]
    crate::surface::windows::buffer_size(context_id, config.width, config.height);
    Ok(())
}

fn reconfigure(
    context_id: u32,
    surface: &Arc<wgpu::Surface<'static>>,
    config: &Config,
    extra: wgpu::TextureUsages,
    caps: Option<&wgpu::SurfaceCapabilities>,
) -> Result<(), NativeError> {
    expire_frames(context_id);
    if let Some(before) = views::configured_with(context_id, surface, &config.device) {
        release_swap_chain(surface, &before);
    }
    let wanted = config.surface(surface, extra, caps);
    let scopes = [
        wgpu::ErrorFilter::Validation,
        wgpu::ErrorFilter::Internal,
        wgpu::ErrorFilter::OutOfMemory,
    ]
    .map(|filter| config.device.push_error_scope(filter));
    surface.configure(&config.device, &wanted);
    let failed = scopes.into_iter().rev().fold(None, |failed, scope| {
        pollster::block_on(scope.pop()).or(failed)
    });
    let Some(error) = failed else {
        return Ok(());
    };
    // why: wgpu panics in get_current_texture on a surface that no configure ever succeeded on.
    if let Some(ctx) = contexts().get_mut(&context_id)
        && ctx.shows(surface)
    {
        ctx.configured = None;
    }
    Err(NativeError::operation(format!(
        "the canvas surface cannot be configured: {}",
        GpuError::from(error).message
    )))
}

fn release_swap_chain(surface: &wgpu::Surface<'static>, device: &wgpu::Device) {
    #[cfg(any(windows, target_os = "android"))]
    {
        use wgpu::hal::{Api, Surface as _, api};

        fn release<A: Api>(surface: &wgpu::Surface<'static>, device: &wgpu::Device) {
            // SAFETY: neither is destroyed here.
            let (surface, device) = unsafe { (surface.as_hal::<A>(), device.as_hal::<A>()) };
            if let (Some(surface), Some(device)) = (surface, device) {
                // SAFETY: the device the surface was configured with; its work is done (the poll below) and its frames expired.
                unsafe { surface.unconfigure(&device) };
            }
        }
        let _ = device.poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(std::time::Duration::from_secs(5)),
        });
        #[cfg(windows)]
        release::<api::Dx12>(surface, device);
        release::<api::Vulkan>(surface, device);
        release::<api::Gles>(surface, device);
    }
    #[cfg(not(any(windows, target_os = "android")))]
    let _ = (surface, device);
}

fn shown_frame(context_id: u32, offscreen: &wgpu::Texture, presented: Option<(f64, f64)>) {
    if let Some(ctx) = contexts().get_mut(&context_id)
        && ctx.offscreen.as_ref().map(|(t, _)| t) == Some(offscreen)
        && ctx.frame.is_none()
    {
        ctx.offscreen_presented = false;
        let acquired = std::mem::take(&mut ctx.offscreen_acquired);
        if acquired && let Some((start, end)) = presented {
            ctx.frames_stats.on_present(true, start, end);
        }
    }
}

fn show_waiting(context: u32) -> bool {
    let Some(view) = views::get(context) else {
        return false;
    };
    let (mut config, offscreen, offscreen_view, new, busy) = {
        let mut all = idle_contexts(context);
        let Some(ctx) = all.get_mut(&context) else {
            return false;
        };
        if ctx.frame.is_some() || !ctx.offscreen_presented {
            return false;
        }
        let new = !ctx.shows(&view.surface);
        let (Some(config), Some((offscreen, offscreen_view))) =
            (ctx.config.clone(), ctx.offscreen.clone())
        else {
            return false;
        };
        (
            config,
            offscreen,
            offscreen_view,
            new,
            Busy::new(context, ctx),
        )
    };
    if new {
        let caps = config.fit(&view.surface);
        {
            let mut all = contexts();
            let still_attached =
                views::get(context).is_some_and(|v| Arc::ptr_eq(&v.surface, &view.surface));
            let Some(ctx) = all.get_mut(&context) else {
                busy.finish(&mut all);
                return false;
            };
            if !still_attached || ctx.frame.is_some() || !ctx.offscreen_presented {
                busy.finish(&mut all);
                return false;
            }
            let Some(current) = ctx.config.as_mut() else {
                busy.finish(&mut all);
                return false;
            };
            current.shown = config.shown.clone();
            ctx.configured = Some(Arc::clone(&view.surface));
        }
        if let Err(error) = configure_view(
            context,
            &view.surface,
            &config,
            wgpu::TextureUsages::COPY_DST,
            caps.as_ref(),
        ) {
            log_error(context, &String::from(error));
            return false;
        }
    }
    let outcome = blit_and_present(context, &view.surface, &config, &offscreen, &offscreen_view);
    if outcome.done {
        shown_frame(context, &offscreen, outcome.presented);
    }
    drop(busy);
    !outcome.done
}

fn blit_and_present(
    context_id: u32,
    surface: &Arc<wgpu::Surface<'static>>,
    config: &Config,
    offscreen: &wgpu::Texture,
    offscreen_view: &wgpu::TextureView,
) -> Blit {
    let texture = match acquire(
        context_id,
        surface,
        config,
        blit_extra(config.shown.is_some()),
    ) {
        Ok(texture) => texture,
        Err(missed) => {
            return Blit {
                done: missed != Missed::Occluded,
                presented: None,
            };
        }
    };
    if texture.texture.size() != offscreen.size() {
        return Blit {
            done: true,
            presented: None,
        };
    }
    let drawn = match &config.shown {
        Some(shown) => Some(shown.clone()),
        None if texture
            .texture
            .usage()
            .contains(wgpu::TextureUsages::COPY_DST) =>
        {
            None
        }
        None => Some(Shown::cached(
            config.device_id,
            &config.device,
            texture.texture.format(),
        )),
    };
    let mut encoder = config
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("canvas blit"),
        });
    match &drawn {
        Some(shown) => show(
            shown,
            &config.device,
            &mut encoder,
            offscreen_view,
            &texture.texture,
        ),
        None => encoder.copy_texture_to_texture(
            offscreen.as_image_copy(),
            texture.texture.as_image_copy(),
            offscreen.size(),
        ),
    }
    config.queue.submit([encoder.finish()]);
    let start = now_ms();
    config.queue.present(texture);
    let end = now_ms();
    Blit {
        done: true,
        presented: Some((start, end)),
    }
}

fn show(
    shown: &Shown,
    device: &wgpu::Device,
    encoder: &mut wgpu::CommandEncoder,
    frame_view: &wgpu::TextureView,
    target: &wgpu::Texture,
) {
    let target_view = target.create_view(&wgpu::TextureViewDescriptor::default());
    match &*shown.blitter {
        Show::Copy(blitter) => blitter.copy(device, encoder, frame_view, &target_view),
        Show::Convert(converter, _) => converter.draw(device, encoder, frame_view, &target_view),
    }
}

#[cfg(all(feature = "surfaces", target_os = "linux"))]
fn linux_tags_color() -> bool {
    crate::surface::linux::tags_color()
}

#[cfg(not(all(feature = "surfaces", target_os = "linux")))]
fn linux_tags_color() -> bool {
    false
}

fn display_p3(space: wgpu::SurfaceColorSpace) -> bool {
    matches!(
        space,
        wgpu::SurfaceColorSpace::DisplayP3 | wgpu::SurfaceColorSpace::ExtendedDisplayP3
    )
}

#[cfg(all(feature = "surfaces", target_os = "linux"))]
pub(crate) fn wants_display_p3(context_id: u32) -> bool {
    contexts()
        .get(&context_id)
        .and_then(|ctx| ctx.config.as_ref())
        .is_some_and(|config| display_p3(config.color_space))
}

fn deliverable(config: &Config, texture: &wgpu::Texture) -> wgpu::Texture {
    if !cfg!(target_os = "linux") || !display_p3(config.color_space) || linux_tags_color() {
        return texture.clone();
    }
    let converted = config.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("canvas color"),
        size: texture.size(),
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: texture.format(),
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::COPY_SRC
            | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    let shown = Shown::converting(
        config.device_id,
        &config.device,
        texture.format(),
        wgpu::SurfaceColorSpace::Srgb,
        Convert {
            p3: true,
            linear: false,
            clamp: true,
            premultiplied: config.alpha_mode != wgpu::CompositeAlphaMode::Opaque,
        },
    );
    let mut encoder = config.device.create_command_encoder(&Default::default());
    show(
        &shown,
        &config.device,
        &mut encoder,
        &texture.create_view(&Default::default()),
        &converted,
    );
    config.queue.submit([encoder.finish()]);
    converted
}

fn checked_usage(entry: &DeviceEntry, usage: u32) -> wgpu::TextureUsages {
    if usage & !SPEC_USAGE != 0 {
        entry.report(
            GpuErrorKind::Validation,
            format!("configure: usage 0x{usage:x} has bits WebGPU does not define"),
        );
        return wgpu::TextureUsages::RENDER_ATTACHMENT;
    }
    wgpu::TextureUsages::from_bits_truncate(usage)
}

fn canvas_format(format: wgpu::TextureFormat) -> bool {
    cfg!(target_os = "android") && format == wgpu::TextureFormat::Rgb10a2Unorm
        || matches!(
            format,
            wgpu::TextureFormat::Bgra8Unorm
                | wgpu::TextureFormat::Rgba8Unorm
                | wgpu::TextureFormat::Rgba16Float
        )
}

#[module]
pub struct WgpuCanvasContext;

#[module]
impl WgpuCanvasContext {
    pub fn allocate_context_id() -> u32 {
        NEXT_CONTEXT.fetch_add(1, Ordering::Relaxed)
    }

    pub fn make(context: u32) -> Result<(), String> {
        if destroyed().contains(&context) {
            return Err(NativeError::new(
                ErrorName::InvalidStateError,
                format!("canvas {context} was destroyed (its <Canvas> unmounted)"),
            )
            .into());
        }
        let mut all = contexts();
        let ctx = all.entry(context).or_default();
        ctx.holders = ctx.holders.saturating_add(1);
        Ok(())
    }

    pub fn release(context: u32) {
        let gone = {
            let mut all = contexts();
            match all.get_mut(&context) {
                Some(ctx) => {
                    ctx.holders = ctx.holders.saturating_sub(1);
                    if ctx.retired(context) {
                        retire(&mut all, context)
                    } else {
                        None
                    }
                }
                None => None,
            }
        };
        drop(gone);
    }

    pub fn destroy_context(context: u32) {
        destroyed().insert(context);
        let gone = {
            let mut all = contexts();
            match all.get_mut(&context) {
                Some(ctx) => {
                    ctx.destroyed = true;
                    if ctx.retired(context) {
                        retire(&mut all, context)
                    } else {
                        None
                    }
                }
                None => None,
            }
        };
        drop(gone);
    }

    pub fn native_size(context: u32, seen: u32) -> Option<Vec<f64>> {
        let native = natives().get(&context).copied().unwrap_or_default();
        (native.version != seen)
            .then(|| vec![f64::from(native.version), native.width, native.height])
    }

    pub fn get_canvas_stats(context: u32) -> JsonValue {
        let (timestamp, stats, surface) = {
            let all = contexts();
            let timestamp = now_ms();
            match all.get(&context) {
                Some(ctx) => {
                    let surface = ctx
                        .config
                        .as_ref()
                        .map(|c| (c.width, c.height, c.format, ctx.configured.is_some()));
                    (timestamp, ctx.frames_stats, surface)
                }
                None => (timestamp, FrameStats::default(), None),
            }
        };
        let surface = surface.map(|(width, height, format, attached)| {
            json!({
                "pixelWidth": width,
                "pixelHeight": height,
                "format": texture_format_name(format),
                "bytesPerBuffer": bytes_per_buffer(width, height, format),
                "attached": attached,
            })
        });
        json!({
            "timestamp": timestamp,
            "frames": stats.to_json(),
            "surface": surface,
        })
    }

    pub fn native_surface(context: u32) -> JsonValue {
        let native = natives().get(&context).copied().unwrap_or_default();
        json!({
            "surface": native.pointer.to_string(),
            "width": native.width,
            "height": native.height,
            "scale": native.scale,
        })
    }

    pub fn configure(context: u32, configuration: JsonValue) -> Result<(), String> {
        guard(|| {
            let c: Configuration = parse("GPUCanvasConfiguration", configuration)?;
            if let Some(space) = c.color_space.as_deref()
                && !matches!(space, "srgb" | "display-p3")
            {
                return Err(NativeError::type_error(format!(
                    "'{space}' is not a valid value for enumeration PredefinedColorSpace"
                )));
            }
            if let Some(mode) = c.tone_mapping.as_ref().and_then(|t| t.mode.as_deref())
                && !matches!(mode, "standard" | "extended")
            {
                return Err(NativeError::type_error(format!(
                    "'{mode}' is not a valid value for enumeration GPUCanvasToneMappingMode"
                )));
            }
            let alpha_mode = match c.alpha_mode.as_deref() {
                None | Some("opaque") => wgpu::CompositeAlphaMode::Opaque,
                Some("premultiplied") => PREMULTIPLIED,
                Some(other) => {
                    return Err(NativeError::type_error(format!(
                        "'{other}' is not a valid value for enumeration GPUCanvasAlphaMode"
                    )));
                }
            };
            if !canvas_format(c.format) {
                return Err(NativeError::type_error(format!(
                    "configure: {:?} is not a format a canvas supports (bgra8unorm, rgba8unorm, rgba16float)",
                    c.format
                )));
            }
            let entry = DeviceEntry::get(c.device)?;
            let usage = checked_usage(&entry, c.usage);
            let color_space = requested_color_space(
                c.color_space.as_deref(),
                c.tone_mapping.as_ref().and_then(|t| t.mode.as_deref()),
            );
            let mut config = Config {
                device_id: c.device,
                device: entry.device.clone(),
                queue: entry.queue.clone(),
                adapter: entry.adapter.clone(),
                format: c.format,
                usage,
                view_formats: Arc::from(c.view_formats),
                alpha_mode,
                color_space,
                width: c.width.max(1),
                height: c.height.max(1),
                shown: None,
            };
            let (ended, view, busy) = {
                let mut all = idle_contexts(context);
                let view = views::get(context);
                let ctx = all.entry(context).or_default();
                let ended = (ctx.end_frame(), ctx.orphan.take());
                ctx.clear_offscreen();
                ctx.config = Some(config.clone());
                ctx.configured = view.as_ref().map(|v| Arc::clone(&v.surface));
                let busy = view.is_some().then(|| Busy::new(context, ctx));
                (ended, view, busy)
            };
            drop(ended);
            if let (Some(view), Some(busy)) = (view, busy) {
                let caps = config.fit(&view.surface);
                {
                    let mut all = contexts();
                    let still_attached =
                        views::get(context).is_some_and(|v| Arc::ptr_eq(&v.surface, &view.surface));
                    let Some(ctx) = all.get_mut(&context) else {
                        busy.finish(&mut all);
                        return Ok(());
                    };
                    if !still_attached {
                        if ctx.shows(&view.surface) {
                            ctx.configured = None;
                        }
                        busy.finish(&mut all);
                        return Ok(());
                    }
                    let Some(current) = ctx.config.as_mut() else {
                        busy.finish(&mut all);
                        return Ok(());
                    };
                    current.shown = config.shown.clone();
                }
                let configured = configure_view(
                    context,
                    &view.surface,
                    &config,
                    wgpu::TextureUsages::empty(),
                    caps.as_ref(),
                );
                drop(busy);
                configured?;
            }
            Ok(())
        })
    }

    pub fn unconfigure(context: u32) -> Result<(), String> {
        guard(|| {
            let ended = {
                let mut all = contexts();
                let ctx = all.entry(context).or_default();
                ctx.config = None;
                ctx.clear_offscreen();
                ctx.configured = None;
                (ctx.end_frame(), ctx.orphan.take())
            };
            drop(ended);
            Ok(())
        })
    }

    pub fn get_current_texture(context: u32, width: u32, height: u32) -> Result<u32, String> {
        guard(|| current_texture(context, width.max(1), height.max(1)))
    }

    pub fn get_current_texture_with_version(
        context: u32,
        width: u32,
        height: u32,
        seen: u32,
    ) -> Result<f64, String> {
        guard(|| {
            let id = current_texture(context, width.max(1), height.max(1))?;
            let changed = natives().get(&context).copied().unwrap_or_default().version != seen;
            Ok(pack_texture_and_changed(id, changed))
        })
    }

    pub fn present(context: u32) -> Result<bool, String> {
        guard(|| {
            let (frame, offscreen, orphan, busy) = {
                let mut all = idle_contexts(context);
                let Some(ctx) = all.get_mut(&context) else {
                    return Ok(false);
                };
                let frame = ctx.end_frame();
                let mut offscreen = None;
                if matches!(
                    frame,
                    Some(Frame {
                        source: Source::Offscreen,
                        ..
                    })
                ) {
                    ctx.offscreen_presented = true;
                    offscreen = ctx
                        .offscreen
                        .as_ref()
                        .map(|(t, _)| t.clone())
                        .zip(ctx.config.clone());
                }
                let orphan = ctx.orphan.take();
                let busy = matches!(
                    frame,
                    Some(Frame {
                        source: Source::Surface(_),
                        ..
                    })
                )
                .then(|| Busy::new(context, ctx));
                (frame, offscreen, orphan, busy)
            };
            drop(orphan);
            if let Some(Frame {
                source:
                    Source::Surface(SurfaceFrame {
                        texture,
                        surface,
                        queue,
                    }),
                ..
            }) = frame
            {
                let start = now_ms();
                queue.present(texture);
                let end = now_ms();
                drop(surface);
                let mut all = contexts();
                if let Some(ctx) = all.get_mut(&context) {
                    // why: wgpu::Queue::present returns (), so present failures are unobservable.
                    ctx.frames_stats.on_present(true, start, end);
                }
                if let Some(busy) = busy {
                    busy.finish(&mut all);
                }
                drop(all);
                // why: on_presented callbacks may re-enter canvas state outside Busy.
                views::notify_presented(context);
            }
            if let Some((texture, config)) = offscreen {
                if let Some(view) = views::get(context) {
                    let (new, occluded) = {
                        let all = contexts();
                        let ctx = all.get(&context);
                        (
                            !ctx.is_some_and(|c| c.shows(&view.surface)),
                            ctx.is_some_and(|c| c.occluded),
                        )
                    };
                    if config.shown.is_some() || new {
                        return Ok(show_waiting(context));
                    }
                    return Ok(occluded);
                }
                let device = DeviceEntry::get(config.device_id)?;
                if offscreen::deliver(
                    context,
                    &device,
                    &deliverable(&config, &texture),
                    config.alpha_mode == wgpu::CompositeAlphaMode::Opaque,
                )? {
                    shown_frame(context, &texture, None);
                }
            }
            Ok(false)
        })
    }

    pub fn show_waiting(context: u32) -> Result<bool, String> {
        guard(|| Ok(show_waiting(context)))
    }

    pub fn has_surface(context: u32) -> bool {
        views::get(context).is_some()
    }
}

fn unconfigured() -> NativeError {
    NativeError::new(
        ErrorName::InvalidStateError,
        "getCurrentTexture() called on a canvas context that is not configured; call context.configure() first",
    )
}

fn current_texture(context: u32, width: u32, height: u32) -> Result<u32, NativeError> {
    let orphan;
    let (mut config, ended, view, new_surface, configure_surface, has_offscreen, busy) = {
        let mut all = idle_contexts(context);
        let view = views::get(context);
        let ctx = all.entry(context).or_default();
        let Some(config) = ctx.config.as_mut() else {
            return Err(unconfigured());
        };
        let mut ended = None;
        let mut resized = false;
        if config.width != width || config.height != height {
            config.width = width;
            config.height = height;
            resized = true;
            ended = ctx.end_frame();
            ctx.clear_offscreen();
        }
        if let Some(frame) = &ctx.frame {
            return Ok(frame.id);
        }
        orphan = ctx.orphan.take();
        let (new_surface, configure_surface) = match &view {
            Some(v) => {
                let new = !ctx.shows(&v.surface);
                ctx.configured = Some(Arc::clone(&v.surface));
                (new, new || resized)
            }
            None => {
                ctx.configured = None;
                (false, false)
            }
        };
        let config = ctx.config.clone().expect("checked above");
        let has_offscreen = ctx.offscreen.is_some();
        let busy = Busy::new(context, ctx);
        (
            config,
            ended,
            view,
            new_surface,
            configure_surface,
            has_offscreen,
            busy,
        )
    };
    drop((ended, orphan));
    let mut surface = view.map(|v| v.surface);
    let mut surface_gone = false;
    if let Some(s) = surface.as_ref() {
        if new_surface {
            let caps = config.fit(s);
            let mut all = contexts();
            let still_attached = views::get(context).is_some_and(|v| Arc::ptr_eq(&v.surface, s));
            let Some(ctx) = all.get_mut(&context) else {
                busy.finish(&mut all);
                return Err(unconfigured());
            };
            let Some(current) = ctx.config.as_mut() else {
                busy.finish(&mut all);
                return Err(unconfigured());
            };
            if still_attached {
                current.shown = config.shown.clone();
            } else {
                if ctx.shows(s) {
                    ctx.configured = None;
                }
                surface_gone = true;
            }
            drop(all);
            if still_attached && configure_surface {
                configure_view(
                    context,
                    s,
                    &config,
                    wgpu::TextureUsages::empty(),
                    caps.as_ref(),
                )?;
            }
        } else if configure_surface {
            configure_view(context, s, &config, wgpu::TextureUsages::empty(), None)?;
        }
    }
    if surface_gone {
        surface = None;
    }
    let start = now_ms();
    let mut occluded = false;
    let mut acquire_failed = false;
    let mut acquired = surface
        .as_ref()
        .filter(|_| config.shown.is_none())
        .and_then(
            |s| match acquire(context, s, &config, wgpu::TextureUsages::empty()) {
                Ok(texture) => Some(SurfaceFrame {
                    texture,
                    surface: Arc::clone(s),
                    queue: config.queue.clone(),
                }),
                Err(missed) => {
                    occluded = missed == Missed::Occluded;
                    acquire_failed = true;
                    None
                }
            },
        );
    let mut built_offscreen: Option<(wgpu::Texture, wgpu::TextureView)> = None;
    let mut needs_offscreen = acquired.is_none() && !has_offscreen;
    let id = loop {
        if needs_offscreen && built_offscreen.is_none() {
            built_offscreen = Some(config.offscreen());
        }
        let mut all = contexts();
        let matches_attached = acquired.as_ref().is_some_and(|frame| {
            views::get(context).is_some_and(|v| Arc::ptr_eq(&v.surface, &frame.surface))
        });
        let stale = if matches_attached {
            None
        } else {
            acquired.take()
        };
        if all.get(&context).is_none_or(|ctx| ctx.config.is_none()) {
            busy.finish(&mut all);
            drop(all);
            drop(stale);
            return Err(unconfigured());
        }
        if acquired.is_none()
            && all.get(&context).is_none_or(|ctx| ctx.offscreen.is_none())
            && built_offscreen.is_none()
        {
            drop(all);
            drop(stale);
            needs_offscreen = true;
            continue;
        }
        let valid_acquired = acquired.take();
        let ctx = all.get_mut(&context).expect("checked above");
        let (texture, source, acquisition) = match valid_acquired {
            Some(frame) => (
                frame.texture.texture.clone(),
                Source::Surface(frame),
                Acquisition::Surface,
            ),
            None => {
                let (texture, _view) = match ctx.offscreen.as_ref() {
                    Some(pair) => pair.clone(),
                    None => {
                        let pair = built_offscreen.take().expect("created above");
                        ctx.offscreen = Some(pair.clone());
                        pair
                    }
                };
                ctx.offscreen_presented = false;
                ctx.offscreen_acquired = true;
                let acquisition = if acquire_failed {
                    Acquisition::SurfaceFailure
                } else {
                    Acquisition::Offscreen
                };
                (texture, Source::Offscreen, acquisition)
            }
        };
        ctx.frames_stats.on_acquire(acquisition, now_ms() - start);
        ctx.occluded = occluded;
        let frame_of = matches!(source, Source::Surface(_)).then_some(context);
        let id = registry::insert(TextureEntry {
            texture,
            device: config.device_id,
            frame_of,
            tracked: None,
        });
        if frame_of.is_some() {
            ctx.track_frame(id);
        }
        ctx.frame = Some(Frame { id, source });
        busy.finish(&mut all);
        drop(all);
        drop(stale);
        break id;
    };
    Ok(id)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Missed {
    Occluded,
    Other,
}

fn acquire_with(
    extra: wgpu::TextureUsages,
    mut next: impl FnMut() -> wgpu::CurrentSurfaceTexture,
    mut on_reconfigure: impl FnMut(wgpu::TextureUsages),
) -> Result<wgpu::SurfaceTexture, Missed> {
    for attempt in 0..2 {
        match next() {
            wgpu::CurrentSurfaceTexture::Success(t)
            | wgpu::CurrentSurfaceTexture::Suboptimal(t) => {
                return Ok(t);
            }
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost
                if attempt == 0 =>
            {
                on_reconfigure(extra);
            }
            wgpu::CurrentSurfaceTexture::Occluded => return Err(Missed::Occluded),
            _ => return Err(Missed::Other),
        }
    }
    Err(Missed::Other)
}

fn acquire(
    context_id: u32,
    surface: &Arc<wgpu::Surface<'static>>,
    config: &Config,
    extra: wgpu::TextureUsages,
) -> Result<wgpu::SurfaceTexture, Missed> {
    acquire_with(
        extra,
        || surface.get_current_texture(),
        |extra| {
            if let Err(error) = reconfigure(context_id, surface, config, extra, None) {
                log_error(context_id, &String::from(error));
            }
        },
    )
}

pub fn teardown_panics() -> usize {
    TEARDOWN_PANICS.load(Ordering::Relaxed)
}

pub fn context_count() -> usize {
    contexts().len()
}

#[cfg(test)]
mod tests {
    use super::{
        Fit, Shown, WgpuCanvasContext, alpha_mode, color_space, fitted, natives,
        requested_color_space, set_native, show, shown_as,
    };
    use wgpu::CompositeAlphaMode as A;

    #[test]
    fn a_float_canvas_shows_its_values_as_they_are() {
        use wgpu::TextureFormat as F;

        assert_eq!(shown_as(F::Bgra8Unorm, A::Opaque), None);
        let windows = |format| cfg!(windows).then_some(format);
        assert_eq!(
            shown_as(F::Rgba16Float, A::Opaque),
            windows(F::Rgb10a2Unorm)
        );
        assert_eq!(
            shown_as(F::Rgba16Float, A::PreMultiplied),
            windows(F::Bgra8Unorm)
        );

        let adapter = crate::instance::request_adapter(&Default::default()).expect("an adapter");
        let (device, queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
                .expect("a device");
        let texture = |format, usage| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d {
                    width: 1,
                    height: 1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage,
                view_formats: &[],
            })
        };
        let target_format = F::Rgba8Unorm;
        let shown = Shown::new(&device, target_format);
        let frame = texture(
            F::Rgba16Float,
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        );
        let target = texture(
            target_format,
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        );
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 256,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        let view = frame.create_view(&wgpu::TextureViewDescriptor::default());
        drop(encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color {
                        r: 55.0 / 255.0,
                        g: 0.5,
                        b: 2.0,
                        a: 0.25,
                    }),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        }));
        show(&shown, &device, &mut encoder, &view, &target);
        encoder.copy_texture_to_buffer(
            target.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(256),
                    rows_per_image: None,
                },
            },
            target.size(),
        );
        queue.submit([encoder.finish()]);
        readback.slice(..).map_async(wgpu::MapMode::Read, |_| ());
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("the frame");
        let pixel: Vec<i32> = readback
            .slice(..4)
            .get_mapped_range()
            .expect("a read mapping")[..]
            .iter()
            .map(|b| i32::from(*b))
            .collect();
        for (got, want) in pixel.iter().zip([55, 128, 255, 64]) {
            assert!((got - want).abs() <= 1, "{pixel:?}");
        }
    }

    #[test]
    fn a_canvas_is_fitted_to_its_surface() {
        use wgpu::{TextureFormat as F, TextureUsages as U};

        let gl = [F::Rgba8Unorm, F::Rgba8UnormSrgb];
        let fit = |format, usage, view_formats, formats: &[F], usages, surface_view_formats| {
            fitted(&Fit {
                format,
                usage,
                view_formats,
                opaque: true,
                formats,
                usages,
                surface_view_formats,
            })
        };
        let draw = U::RENDER_ATTACHMENT;
        assert_eq!(fit(F::Rgba8Unorm, draw, false, &gl, draw, false), None);
        let read = draw | U::COPY_SRC;
        let shown = Some(F::Rgba8Unorm);
        assert_eq!(fit(F::Rgba8Unorm, read, false, &gl, draw, false), shown);
        assert_eq!(fit(F::Rgba8Unorm, draw, true, &gl, draw, false), shown);
        assert_eq!(fit(F::Rgba8Unorm, draw, true, &gl, draw, true), None);
        assert_eq!(fit(F::Rgba16Float, draw, false, &gl, draw, false), shown);
        let deep = [F::Bgra8Unorm, F::Rgb10a2Unorm];
        assert_eq!(
            fit(F::Rgba16Float, draw, false, &deep, draw, true),
            Some(F::Rgb10a2Unorm)
        );
        assert_eq!(
            fit(F::Rgba16Float, read, true, &[], U::empty(), false),
            None
        );
    }

    #[test]
    fn a_canvas_color_space_falls_back_to_what_the_surface_offers() {
        use wgpu::{SurfaceColorSpace as S, SurfaceColorSpaces as C};

        let p3 = Some("display-p3");
        let extended = Some("extended");
        assert_eq!(requested_color_space(None, None), S::Srgb);
        assert_eq!(
            requested_color_space(Some("srgb"), Some("standard")),
            S::Srgb
        );
        assert_eq!(requested_color_space(p3, None), S::DisplayP3);
        assert_eq!(requested_color_space(None, extended), S::ExtendedSrgb);
        assert_eq!(requested_color_space(p3, extended), S::ExtendedDisplayP3);

        let metal = C::SRGB | C::DISPLAY_P3 | C::EXTENDED_SRGB | C::EXTENDED_DISPLAY_P3;
        for space in [S::Srgb, S::DisplayP3, S::ExtendedSrgb, S::ExtendedDisplayP3] {
            assert_eq!(color_space(space, metal), space);
        }
        let dx12_float = C::EXTENDED_SRGB_LINEAR;
        for space in [S::Srgb, S::DisplayP3, S::ExtendedSrgb, S::ExtendedDisplayP3] {
            assert_eq!(color_space(space, dx12_float), S::Auto);
        }
        let dx12 = C::SRGB | C::BT2100_PQ;
        assert_eq!(color_space(S::DisplayP3, dx12), S::Srgb);
        assert_eq!(color_space(S::ExtendedDisplayP3, dx12), S::Srgb);
        assert_eq!(
            color_space(S::ExtendedDisplayP3, C::SRGB | C::DISPLAY_P3),
            S::DisplayP3
        );
        assert_eq!(
            color_space(S::ExtendedDisplayP3, C::SRGB | C::EXTENDED_SRGB),
            S::ExtendedSrgb
        );
    }

    #[test]
    fn a_canvas_reports_its_view_size_only_when_it_changed() {
        let context = WgpuCanvasContext::allocate_context_id();
        set_native(context, 1, 30.0, 20.0, 2.0);
        let size = WgpuCanvasContext::native_size(context, 0).expect("a first size");
        assert_eq!(size[1..], [30.0, 20.0]);
        assert_eq!(
            WgpuCanvasContext::native_size(context, size[0] as u32),
            None
        );
        set_native(context, 1, 40.0, 20.0, 2.0);
        let resized =
            WgpuCanvasContext::native_size(context, size[0] as u32).expect("the new size");
        assert_eq!(resized[1..], [40.0, 20.0]);
        natives().remove(&context);
    }

    #[test]
    fn an_alpha_mode_the_surface_lacks_falls_back() {
        assert_eq!(alpha_mode(A::PreMultiplied, &[A::Opaque]), A::Opaque);
        assert_eq!(alpha_mode(A::PreMultiplied, &[A::Inherit]), A::Inherit);
        assert_eq!(
            alpha_mode(A::PreMultiplied, &[A::Opaque, A::PreMultiplied]),
            A::PreMultiplied
        );
        assert_eq!(alpha_mode(A::PreMultiplied, &[]), A::PreMultiplied);
    }

    #[test]
    fn get_canvas_stats_does_not_allocate_a_context() {
        use super::{context_count, contexts};
        use serde_json::json;

        let id = WgpuCanvasContext::allocate_context_id();
        let before = context_count();
        let stats = WgpuCanvasContext::get_canvas_stats(id);
        assert_eq!(context_count(), before);
        assert!(!contexts().contains_key(&id));
        assert!(stats["timestamp"].as_f64().is_some_and(|t| t >= 0.0));
        assert!(stats["surface"].is_null());
        assert_eq!(
            stats["frames"],
            json!({
                "timeToFirstFrame": null,
                "presented": 0,
                "acquired": 0,
                "offscreenAcquisitions": 0,
                "acquireFailures": 0,
                "presentFailures": 0,
                "totalAcquisitionTime": 0.0,
                "totalPresentationTime": 0.0,
            })
        );
    }

    #[test]
    fn bytes_per_buffer_matches_packed_format_sizes() {
        use super::bytes_per_buffer;
        use wgpu::TextureFormat as F;

        assert_eq!(bytes_per_buffer(16, 8, F::Bgra8Unorm), 512);
        assert_eq!(bytes_per_buffer(16, 8, F::Rgba8Unorm), 512);
        assert_eq!(bytes_per_buffer(16, 8, F::Rgb10a2Unorm), 512);
        assert_eq!(bytes_per_buffer(32, 8, F::Rgba16Float), 2048);
    }

    #[test]
    fn empty_fallback_blit_does_not_set_time_to_first_frame() {
        use super::{Context, contexts, now_ms, shown_frame};

        let adapter = crate::instance::request_adapter(&Default::default()).expect("an adapter");
        let (device, _queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
                .expect("a device");
        let offscreen = device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let offscreen_view = offscreen.create_view(&wgpu::TextureViewDescriptor::default());
        let id = WgpuCanvasContext::allocate_context_id();
        contexts().insert(
            id,
            Context {
                offscreen: Some((offscreen.clone(), offscreen_view)),
                offscreen_presented: true,
                ..Context::default()
            },
        );
        let start = now_ms();
        shown_frame(id, &offscreen, Some((start, start + 2.0)));
        let after_empty = WgpuCanvasContext::get_canvas_stats(id);
        assert_eq!(after_empty["frames"]["presented"], 0);
        assert!(after_empty["frames"]["timeToFirstFrame"].is_null());
        assert_eq!(after_empty["frames"]["totalPresentationTime"], 0.0);

        if let Some(ctx) = contexts().get_mut(&id) {
            ctx.offscreen_presented = true;
            ctx.offscreen_acquired = true;
        }
        shown_frame(id, &offscreen, None);
        let after_skipped = WgpuCanvasContext::get_canvas_stats(id);
        assert_eq!(after_skipped["frames"]["presented"], 0);
        assert!(after_skipped["frames"]["timeToFirstFrame"].is_null());

        if let Some(ctx) = contexts().get_mut(&id) {
            ctx.offscreen_presented = true;
            ctx.offscreen_acquired = true;
        }
        let start = now_ms();
        shown_frame(id, &offscreen, Some((start, start + 2.5)));
        let after_first = WgpuCanvasContext::get_canvas_stats(id);
        assert_eq!(after_first["frames"]["presented"], 1);
        assert!(
            after_first["frames"]["timeToFirstFrame"]
                .as_f64()
                .is_some_and(|t| t >= 2.5)
        );
        let total = after_first["frames"]["totalPresentationTime"]
            .as_f64()
            .expect("presentation time");
        assert!((total - 2.5).abs() < 1e-9);

        shown_frame(id, &offscreen, Some((start + 3.0, start + 5.0)));
        let after_second = WgpuCanvasContext::get_canvas_stats(id);
        assert_eq!(after_second["frames"]["presented"], 1);
        let total = after_second["frames"]["totalPresentationTime"]
            .as_f64()
            .expect("presentation time");
        assert!((total - 2.5).abs() < 1e-9);
        contexts().remove(&id);
    }

    #[test]
    fn canvas_stats_tracks_offscreen_transitions_and_retired_holders() {
        use super::contexts;
        use serde_json::json;

        let adapter = crate::instance::request_adapter(&Default::default()).expect("an adapter");
        let (device, queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
                .expect("a device");
        let dev = crate::interop::register_external_device(device, queue, None);
        let id = WgpuCanvasContext::allocate_context_id();
        let empty = WgpuCanvasContext::get_canvas_stats(id);
        WgpuCanvasContext::make(id).unwrap();
        WgpuCanvasContext::configure(
            id,
            json!({ "device": dev, "format": "bgra8unorm", "width": 16, "height": 8 }),
        )
        .unwrap();
        let configured = WgpuCanvasContext::get_canvas_stats(id);
        assert_eq!(configured["frames"], empty["frames"]);
        assert_eq!(
            configured["surface"],
            json!({
                "pixelWidth": 16,
                "pixelHeight": 8,
                "format": "bgra8unorm",
                "bytesPerBuffer": 512,
                "attached": false,
            })
        );
        WgpuCanvasContext::get_current_texture(id, 16, 8).unwrap();
        WgpuCanvasContext::get_current_texture(id, 16, 8).unwrap();
        WgpuCanvasContext::present(id).unwrap();
        WgpuCanvasContext::present(id).unwrap();
        let first = WgpuCanvasContext::get_canvas_stats(id);
        assert_eq!(first["frames"]["acquired"], 1);
        assert_eq!(first["frames"]["offscreenAcquisitions"], 1);
        assert_eq!(first["frames"]["presented"], 0);
        assert!(first["frames"]["timeToFirstFrame"].is_null());
        assert_eq!(first["frames"]["totalPresentationTime"], 0.0);
        let first_acq = first["frames"]["totalAcquisitionTime"]
            .as_f64()
            .expect("acquisition time");
        assert!(first_acq >= 0.0);

        WgpuCanvasContext::destroy_context(id);
        let retired = WgpuCanvasContext::get_canvas_stats(id);
        assert_eq!(retired["frames"], first["frames"]);
        assert_eq!(retired["surface"], first["surface"]);

        WgpuCanvasContext::configure(
            id,
            json!({ "device": dev, "format": "rgba16float", "width": 32, "height": 8 }),
        )
        .unwrap();
        WgpuCanvasContext::get_current_texture(id, 32, 8).unwrap();
        let second = WgpuCanvasContext::get_canvas_stats(id);
        assert_eq!(
            second["surface"],
            json!({
                "pixelWidth": 32,
                "pixelHeight": 8,
                "format": "rgba16float",
                "bytesPerBuffer": 2048,
                "attached": false,
            })
        );
        assert_eq!(second["frames"]["acquired"], 2);
        assert_eq!(second["frames"]["offscreenAcquisitions"], 2);
        assert!(
            second["frames"]["totalAcquisitionTime"]
                .as_f64()
                .is_some_and(|t| t >= first_acq)
        );

        WgpuCanvasContext::unconfigure(id).unwrap();
        let last = WgpuCanvasContext::get_canvas_stats(id);
        assert_eq!(last["frames"], second["frames"]);
        assert!(last["surface"].is_null());
        assert!(last["timestamp"].as_f64().unwrap() >= empty["timestamp"].as_f64().unwrap());

        WgpuCanvasContext::release(id);
        assert!(!contexts().contains_key(&id));
    }

    #[test]
    fn acquire_preserves_extra_usage_on_reconfigure() {
        use super::{Missed, acquire_usage, acquire_with, blit_extra};
        use wgpu::TextureUsages as U;

        assert_eq!(blit_extra(false), U::COPY_DST);
        assert_eq!(blit_extra(true), U::empty());
        assert_eq!(
            acquire_usage(U::RENDER_ATTACHMENT, U::COPY_DST, None),
            U::RENDER_ATTACHMENT | U::COPY_DST
        );
        assert_eq!(
            acquire_usage(
                U::RENDER_ATTACHMENT,
                U::COPY_DST,
                Some(U::RENDER_ATTACHMENT | U::COPY_SRC)
            ),
            U::RENDER_ATTACHMENT
        );
        assert_eq!(
            acquire_usage(
                U::RENDER_ATTACHMENT,
                U::COPY_DST,
                Some(U::RENDER_ATTACHMENT | U::COPY_DST)
            ),
            U::RENDER_ATTACHMENT | U::COPY_DST
        );

        for (kind, extra) in [
            ("outdated", U::COPY_DST),
            ("lost", U::COPY_DST),
            ("outdated", U::empty()),
        ] {
            let mut calls = 0;
            let mut reconfigured = Vec::new();
            let outcome = acquire_with(
                extra,
                || {
                    calls += 1;
                    if calls == 1 {
                        if kind == "outdated" {
                            wgpu::CurrentSurfaceTexture::Outdated
                        } else {
                            wgpu::CurrentSurfaceTexture::Lost
                        }
                    } else {
                        wgpu::CurrentSurfaceTexture::Occluded
                    }
                },
                |usage| reconfigured.push(usage),
            );
            assert!(matches!(outcome, Err(Missed::Occluded)));
            assert_eq!(calls, 2);
            assert_eq!(reconfigured, vec![extra]);
        }
    }

    #[test]
    fn shown_is_cached_by_device_id_and_format() {
        use super::cached_shown;
        use parking_lot::Mutex;
        use rustc_hash::{FxBuildHasher, FxHashMap};
        use std::sync::Arc;
        use wgpu::TextureFormat as F;

        let adapter = crate::instance::request_adapter(&Default::default()).expect("an adapter");
        let (device, _queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
                .expect("a device");
        let cache = Mutex::new(FxHashMap::with_hasher(FxBuildHasher));

        let first = cached_shown(&cache, 1, &device, F::Rgba8Unorm);
        let second = cached_shown(&cache, 1, &device, F::Rgba8Unorm);
        assert!(Arc::ptr_eq(&first.blitter, &second.blitter));
        assert_eq!(cache.lock().len(), 1);

        let other_format = cached_shown(&cache, 1, &device, F::Bgra8Unorm);
        assert!(!Arc::ptr_eq(&first.blitter, &other_format.blitter));
        assert_eq!(cache.lock().len(), 2);

        let other_device = cached_shown(&cache, 2, &device, F::Rgba8Unorm);
        assert!(!Arc::ptr_eq(&first.blitter, &other_device.blitter));
        assert_eq!(cache.lock().len(), 3);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn offscreen_view_is_reused_until_resized_or_unconfigured() {
        use super::contexts;
        use serde_json::json;

        let adapter = crate::instance::request_adapter(&Default::default()).expect("an adapter");
        let (device, queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
                .expect("a device");
        let dev = crate::interop::register_external_device(device, queue, None);
        let id = WgpuCanvasContext::allocate_context_id();
        WgpuCanvasContext::make(id).unwrap();
        WgpuCanvasContext::configure(
            id,
            json!({ "device": dev, "format": "rgba8unorm", "width": 8, "height": 8 }),
        )
        .unwrap();
        let f1 = WgpuCanvasContext::get_current_texture(id, 8, 8).unwrap();
        let (tex1, view1) = contexts()
            .get(&id)
            .and_then(|ctx| ctx.offscreen.clone())
            .expect("cached offscreen");
        WgpuCanvasContext::present(id).unwrap();
        let f2 = WgpuCanvasContext::get_current_texture(id, 8, 8).unwrap();
        let (tex2, view2) = contexts()
            .get(&id)
            .and_then(|ctx| ctx.offscreen.clone())
            .expect("reused offscreen");
        assert_eq!(tex1, tex2);
        assert_eq!(view1, view2);

        let f3 = WgpuCanvasContext::get_current_texture(id, 16, 8).unwrap();
        let (tex3, view3) = contexts()
            .get(&id)
            .and_then(|ctx| ctx.offscreen.clone())
            .expect("resized offscreen");
        assert_ne!(tex1, tex3);
        assert_ne!(view1, view3);

        WgpuCanvasContext::unconfigure(id).unwrap();
        assert!(
            contexts()
                .get(&id)
                .is_some_and(|ctx| ctx.offscreen.is_none())
        );

        for frame in [f1, f2, f3] {
            crate::registry::release(frame);
        }
        WgpuCanvasContext::destroy_context(id);
        WgpuCanvasContext::release(id);
        crate::registry::release(dev);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn expire_frames_reuses_one_dummy_texture_and_view_per_device_and_format() {
        use super::{Context, contexts, expire_frames};
        use wgpu::{TextureFormat as F, TextureUsages as U};

        let adapter = crate::instance::request_adapter(&Default::default()).expect("an adapter");
        let (device, queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
                .expect("a device");
        let make_tex = |format, width| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d {
                    width,
                    height: 4,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: U::RENDER_ATTACHMENT | U::TEXTURE_BINDING,
                view_formats: &[],
            })
        };
        let dev = crate::interop::register_external_device(device.clone(), queue, None);
        let context = WgpuCanvasContext::allocate_context_id();

        let t1_src = make_tex(F::Rgba8Unorm, 16);
        let t2_src = make_tex(F::Rgba8Unorm, 32);
        let t3_src = make_tex(F::Bgra8Unorm, 16);
        let v1_src = t1_src.create_view(&wgpu::TextureViewDescriptor::default());
        let v2_src = t2_src.create_view(&wgpu::TextureViewDescriptor::default());
        let v3_src = t3_src.create_view(&wgpu::TextureViewDescriptor::default());

        let t1 = crate::registry::insert(super::TextureEntry {
            texture: t1_src,
            device: dev,
            frame_of: Some(context),
            tracked: None,
        });
        let t2 = crate::registry::insert(super::TextureEntry {
            texture: t2_src,
            device: dev,
            frame_of: Some(context),
            tracked: None,
        });
        let t3 = crate::registry::insert(super::TextureEntry {
            texture: t3_src,
            device: dev,
            frame_of: Some(context),
            tracked: None,
        });
        let v1 = crate::registry::insert(super::TextureViewEntry {
            view: v1_src,
            device: dev,
            frame_of: Some(context),
        });
        let v2 = crate::registry::insert(super::TextureViewEntry {
            view: v2_src,
            device: dev,
            frame_of: Some(context),
        });
        let v3 = crate::registry::insert(super::TextureViewEntry {
            view: v3_src,
            device: dev,
            frame_of: Some(context),
        });

        contexts().insert(
            context,
            Context {
                frames: vec![t1, t2, t3, v1, v2, v3],
                ..Context::default()
            },
        );
        expire_frames(context);

        let et1 = crate::registry::get::<super::TextureEntry>(t1).unwrap();
        let et2 = crate::registry::get::<super::TextureEntry>(t2).unwrap();
        let et3 = crate::registry::get::<super::TextureEntry>(t3).unwrap();
        let ev1 = crate::registry::get::<super::TextureViewEntry>(v1).unwrap();
        let ev2 = crate::registry::get::<super::TextureViewEntry>(v2).unwrap();
        let ev3 = crate::registry::get::<super::TextureViewEntry>(v3).unwrap();

        let one = wgpu::Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        };
        assert_eq!(et1.texture.size(), one);
        assert_eq!(et2.texture.size(), one);
        assert_eq!(et3.texture.size(), one);
        assert_eq!(et1.texture, et2.texture);
        assert_ne!(et1.texture, et3.texture);
        assert_eq!(ev1.view, ev2.view);
        assert_eq!(ev1.view.texture(), &et1.texture);
        assert_ne!(ev1.view, ev3.view);
        assert_eq!(ev3.view.texture(), &et3.texture);
        assert_eq!(et1.frame_of, None);
        assert_eq!(ev1.frame_of, None);

        for id in [t1, t2, t3, v1, v2, v3, dev] {
            crate::registry::release(id);
        }
        contexts().remove(&context);
    }

    #[test]
    fn set_occluded_updates_existing_context_and_ignores_missing_id() {
        use super::{Context, context_count, contexts, set_occluded};

        let missing = WgpuCanvasContext::allocate_context_id();
        let before = context_count();
        set_occluded(missing, true);
        assert_eq!(context_count(), before);
        assert!(!contexts().contains_key(&missing));

        let id = WgpuCanvasContext::allocate_context_id();
        contexts().insert(id, Context::default());
        assert!(!contexts().get(&id).unwrap().occluded);
        set_occluded(id, true);
        assert!(contexts().get(&id).unwrap().occluded);
        set_occluded(id, false);
        assert!(!contexts().get(&id).unwrap().occluded);
        contexts().remove(&id);
    }

    #[test]
    fn pack_texture_and_changed_sets_bit_32_without_truncating_high_ids() {
        use super::{VERSION_CHANGED_BIT, pack_texture_and_changed};

        for id in [0u32, 1, 0x7fff_ffff, 0x8000_0000, u32::MAX] {
            let unchanged = pack_texture_and_changed(id, false);
            assert!(unchanged < VERSION_CHANGED_BIT);
            assert_eq!(unchanged, f64::from(id));

            let changed = pack_texture_and_changed(id, true);
            assert!(changed >= VERSION_CHANGED_BIT);
            assert_eq!(changed - VERSION_CHANGED_BIT, f64::from(id));
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn get_current_texture_with_version_reports_version_changes() {
        use super::VERSION_CHANGED_BIT;
        use serde_json::json;

        let adapter = crate::instance::request_adapter(&Default::default()).expect("an adapter");
        let (device, queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
                .expect("a device");
        let dev = crate::interop::register_external_device(device, queue, None);
        let id = WgpuCanvasContext::allocate_context_id();
        WgpuCanvasContext::make(id).unwrap();
        WgpuCanvasContext::configure(
            id,
            json!({ "device": dev, "format": "rgba8unorm", "width": 8, "height": 8 }),
        )
        .unwrap();

        set_native(id, 1, 30.0, 20.0, 2.0);
        let v1 = natives().get(&id).copied().unwrap().version;
        let unchanged = WgpuCanvasContext::get_current_texture_with_version(id, 8, 8, v1).unwrap();
        assert!(unchanged < VERSION_CHANGED_BIT);
        let texture_id = unchanged as u32;

        set_native(id, 1, 40.0, 20.0, 2.0);
        let v2 = natives().get(&id).copied().unwrap().version;
        let changed = WgpuCanvasContext::get_current_texture_with_version(id, 8, 8, v1).unwrap();
        assert_eq!(changed, f64::from(texture_id) + VERSION_CHANGED_BIT);

        let resynced = WgpuCanvasContext::get_current_texture_with_version(id, 8, 8, v2).unwrap();
        assert_eq!(resynced, f64::from(texture_id));

        crate::registry::release(texture_id);
        natives().remove(&id);
        WgpuCanvasContext::destroy_context(id);
        WgpuCanvasContext::release(id);
        crate::registry::release(dev);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn offscreen_shown_delivers_frame_presented_before_show() {
        use std::{
            sync::{Arc, mpsc},
            time::Duration,
        };

        use serde_json::json;

        use super::{contexts, offscreen_shown};
        use crate::{
            api::{device::DeviceEntry, texture::TextureEntry},
            surface::offscreen,
        };

        let adapter = crate::instance::request_adapter(&Default::default()).expect("an adapter");
        let (device, queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
                .expect("a device");
        let dev = crate::interop::register_external_device(device, queue, None);
        let id = WgpuCanvasContext::allocate_context_id();
        WgpuCanvasContext::make(id).unwrap();
        let usage = (wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_DST).bits();
        WgpuCanvasContext::configure(
            id,
            json!({
                "device": dev,
                "format": "bgra8unorm",
                "alphaMode": "premultiplied",
                "usage": usage,
                "width": 8,
                "height": 8,
            }),
        )
        .unwrap();
        let tex_id = WgpuCanvasContext::get_current_texture(id, 8, 8).unwrap();
        let bgra = [0u8, 0, 255, 255].repeat(8 * 8);
        let expected_rgba = [255u8, 0, 0, 255].repeat(8 * 8);
        let entry = DeviceEntry::get(dev).unwrap();
        let texture = crate::registry::with(tex_id, |t: &TextureEntry| t.texture.clone()).unwrap();
        entry.queue.write_texture(
            texture.as_image_copy(),
            &bgra,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(8 * 4),
                rows_per_image: None,
            },
            texture.size(),
        );

        WgpuCanvasContext::present(id).unwrap();
        assert!(contexts().get(&id).unwrap().offscreen_presented);

        let (tx, rx) = mpsc::channel();
        offscreen::show_with_dmabuf(
            id,
            Arc::new(move |frame| {
                let _ = tx.send(frame);
            }),
            Arc::new(|_| panic!("unexpected dmabuf delivery with empty formats")),
            Arc::from([]),
            8,
            8,
        );
        offscreen_shown(id);

        let frame = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("waiting frame delivered on show");
        assert!(!frame.opaque);
        assert_eq!(frame.into_rgba8().expect("rgba8"), expected_rgba);
        assert!(!contexts().get(&id).unwrap().offscreen_presented);

        offscreen_shown(id);
        assert!(rx.recv_timeout(Duration::from_millis(100)).is_err());

        offscreen::hide(id);
        crate::registry::release(tex_id);
        WgpuCanvasContext::destroy_context(id);
        WgpuCanvasContext::release(id);
        crate::registry::release(dev);
    }
}

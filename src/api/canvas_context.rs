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
    convert::parse,
    error::{ErrorName, GpuErrorKind, NativeError, guard},
    registry::{self, Id},
    surface::{offscreen, views},
};

#[cfg(target_vendor = "apple")]
const PREMULTIPLIED: wgpu::CompositeAlphaMode = wgpu::CompositeAlphaMode::PostMultiplied;
#[cfg(not(target_vendor = "apple"))]
const PREMULTIPLIED: wgpu::CompositeAlphaMode = wgpu::CompositeAlphaMode::PreMultiplied;

const SPEC_USAGE: u32 = 0x1f;

const RENDER_ATTACHMENT: u32 = 0x10;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Configuration {
    device: Id,
    format: wgpu::TextureFormat,
    #[serde(default = "render_attachment")]
    usage: u32,
    #[serde(default)]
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
    blitter: Arc<wgpu::util::TextureBlitter>,
}

impl Shown {
    fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        Self {
            format,
            blitter: Arc::new(wgpu::util::TextureBlitter::new(device, format)),
        }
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

impl Config {
    fn fit(&mut self, surface: &wgpu::Surface<'static>) {
        let opaque = self.alpha_mode == wgpu::CompositeAlphaMode::Opaque;
        let format = shown_as(self.format, self.alpha_mode).or_else(|| {
            let adapter = self.adapter.as_ref()?;
            let caps = surface.get_capabilities(adapter);
            fitted(&Fit {
                format: self.format,
                usage: self.usage,
                view_formats: !self.view_formats.is_empty(),
                opaque,
                formats: &caps.formats,
                usages: caps.usages,
                surface_view_formats: adapter
                    .get_downlevel_capabilities()
                    .flags
                    .contains(wgpu::DownlevelFlags::SURFACE_VIEW_FORMATS),
            })
        });
        self.shown = format.map(|format| Shown::new(&self.device, format));
    }

    fn surface(
        &self,
        surface: &wgpu::Surface<'static>,
        extra: wgpu::TextureUsages,
    ) -> wgpu::SurfaceConfiguration {
        let caps = self.adapter.as_ref().map(|a| surface.get_capabilities(a));
        let offered = caps
            .as_ref()
            .map(|c| c.alpha_modes.clone())
            .unwrap_or_default();
        let target = self.shown.as_ref().map_or(self.format, |s| s.format);
        let color_space = caps.as_ref().map_or(wgpu::SurfaceColorSpace::Auto, |c| {
            color_space(self.color_space, c.color_spaces(target))
        });
        if let Some(shown) = &self.shown {
            return wgpu::SurfaceConfiguration {
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                format: shown.format,
                width: self.width,
                height: self.height,
                present_mode: wgpu::PresentMode::Fifo,
                desired_maximum_frame_latency: 2,
                alpha_mode: alpha_mode(self.alpha_mode, &offered),
                view_formats: Vec::new(),
                color_space,
            };
        }
        let usage = match &caps {
            Some(caps) => self.usage | (extra & caps.usages),
            None => self.usage | extra,
        };
        wgpu::SurfaceConfiguration {
            usage,
            format: self.format,
            width: self.width,
            height: self.height,
            present_mode: wgpu::PresentMode::Fifo,
            desired_maximum_frame_latency: 2,
            alpha_mode: alpha_mode(self.alpha_mode, &offered),
            view_formats: self.view_formats.to_vec(),
            color_space,
        }
    }

    fn offscreen(&self) -> wgpu::Texture {
        self.device.create_texture(&wgpu::TextureDescriptor {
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
        })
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
    offscreen: Option<wgpu::Texture>,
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

pub fn surface_attached(context_id: u32) {
    let Some(view) = views::get(context_id) else {
        return;
    };
    let result = guard(|| {
        let mut all = contexts();
        let Some(ctx) = all.get_mut(&context_id) else {
            return Ok(());
        };
        if ctx.frame.is_some() || ctx.busy {
            return Ok(());
        }
        if ctx.shows(&view.surface) {
            return Ok(());
        }
        let Some(config) = ctx.config.as_mut() else {
            return Ok(());
        };
        config.fit(&view.surface);
        let config = config.clone();
        let blit = ctx.offscreen.clone().filter(|_| ctx.offscreen_presented);
        let extra = if blit.is_some() {
            wgpu::TextureUsages::COPY_DST
        } else {
            wgpu::TextureUsages::empty()
        };
        ctx.configured = Some(Arc::clone(&view.surface));
        let busy = Busy::new(context_id, ctx);
        drop(all);
        configure_view(context_id, &view.surface, &config, extra);
        if let Some(offscreen) = blit {
            let outcome = blit_and_present(context_id, &view.surface, &config, &offscreen);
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
    let mut textures = Vec::new();
    let mut views = Vec::new();
    for id in ids {
        if let Ok(t) = registry::get::<TextureEntry>(id) {
            if t.frame_of == Some(context) {
                let texture = &t.texture;
                textures.push((
                    id,
                    (t.device, texture.size(), texture.format(), texture.usage()),
                ));
            }
        } else if let Ok(v) = registry::get::<TextureViewEntry>(id)
            && v.frame_of == Some(context)
        {
            views.push((id, (v.device, v.view.texture().format())));
        }
    }
    for (id, (device, size, format, usage)) in textures {
        let Ok(entry) = DeviceEntry::get(device) else {
            registry::release(id);
            continue;
        };
        let texture = expired(&entry.device, size, format, usage);
        texture.destroy();
        registry::replace(
            id,
            TextureEntry {
                texture,
                device,
                frame_of: None,
                tracked: None,
            },
        );
    }
    for (id, (device, format)) in views {
        let Ok(entry) = DeviceEntry::get(device) else {
            registry::release(id);
            continue;
        };
        let size = wgpu::Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        };
        let usage = wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING;
        let texture = expired(&entry.device, size, format, usage);
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        texture.destroy();
        registry::replace(
            id,
            TextureViewEntry {
                view,
                device,
                frame_of: None,
            },
        );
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
) {
    reconfigure(context_id, surface, config, extra);
    #[cfg(all(feature = "surfaces", windows))]
    crate::surface::windows::buffer_size(context_id, config.width, config.height);
}

fn reconfigure(
    context_id: u32,
    surface: &Arc<wgpu::Surface<'static>>,
    config: &Config,
    extra: wgpu::TextureUsages,
) {
    expire_frames(context_id);
    if let Some(before) = views::configured_with(context_id, surface, &config.device) {
        release_swap_chain(surface, &before);
    }
    surface.configure(&config.device, &config.surface(surface, extra));
}

fn release_swap_chain(surface: &wgpu::Surface<'static>, device: &wgpu::Device) {
    #[cfg(any(windows, target_os = "android"))]
    {
        use wgpu::hal::{Api, Surface as _, api};

        fn release<A: Api>(surface: &wgpu::Surface<'static>, device: &wgpu::Device) {
            // SAFETY: neither is destroyed here.
            let (surface, device) = unsafe { (surface.as_hal::<A>(), device.as_hal::<A>()) };
            if let (Some(surface), Some(device)) = (surface, device) {
                // SAFETY: the device the surface was configured with; its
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
        && ctx.offscreen.as_ref() == Some(offscreen)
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
    let (config, offscreen, new, busy) = {
        let mut all = idle_contexts(context);
        let Some(ctx) = all.get_mut(&context) else {
            return false;
        };
        if ctx.frame.is_some() || !ctx.offscreen_presented {
            return false;
        }
        let new = !ctx.shows(&view.surface);
        let (Some(config), Some(offscreen)) = (ctx.config.as_mut(), ctx.offscreen.clone()) else {
            return false;
        };
        if new {
            config.fit(&view.surface);
            ctx.configured = Some(Arc::clone(&view.surface));
        }
        let config = config.clone();
        (config, offscreen, new, Busy::new(context, ctx))
    };
    if new {
        configure_view(
            context,
            &view.surface,
            &config,
            wgpu::TextureUsages::COPY_DST,
        );
    }
    let outcome = blit_and_present(context, &view.surface, &config, &offscreen);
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
) -> Blit {
    let texture = match acquire(context_id, surface, config) {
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
        None => Some(Shown::new(&config.device, texture.texture.format())),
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
            offscreen,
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
    frame: &wgpu::Texture,
    target: &wgpu::Texture,
) {
    let view = wgpu::TextureViewDescriptor::default();
    shown.blitter.copy(
        device,
        encoder,
        &frame.create_view(&view),
        &target.create_view(&view),
    );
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
                "format": format,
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
                if let Some(view) = &view {
                    config.fit(&view.surface);
                }
                ctx.offscreen = None;
                ctx.offscreen_presented = false;
                ctx.offscreen_acquired = false;
                ctx.config = Some(config.clone());
                ctx.configured = view.as_ref().map(|v| Arc::clone(&v.surface));
                (ended, view, Busy::new(context, ctx))
            };
            drop(ended);
            if let Some(view) = view {
                configure_view(
                    context,
                    &view.surface,
                    &config,
                    wgpu::TextureUsages::empty(),
                );
            }
            drop(busy);
            Ok(())
        })
    }

    pub fn unconfigure(context: u32) -> Result<(), String> {
        guard(|| {
            let ended = {
                let mut all = contexts();
                let ctx = all.entry(context).or_default();
                ctx.config = None;
                ctx.offscreen = None;
                ctx.offscreen_presented = false;
                ctx.offscreen_acquired = false;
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
                    offscreen = ctx.offscreen.clone().zip(ctx.config.clone());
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
                offscreen::deliver(
                    context,
                    &device,
                    &texture,
                    config.alpha_mode == wgpu::CompositeAlphaMode::Opaque,
                )?;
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

fn current_texture(context: u32, width: u32, height: u32) -> Result<u32, NativeError> {
    let orphan;
    let (config, ended, view, configure_surface, busy) = {
        let mut all = idle_contexts(context);
        let view = views::get(context);
        let ctx = all.entry(context).or_default();
        let Some(config) = ctx.config.as_mut() else {
            return Err(NativeError::new(
                ErrorName::InvalidStateError,
                "getCurrentTexture() called on a canvas context that is not configured; call context.configure() first",
            ));
        };
        let mut ended = None;
        let mut resized = false;
        if config.width != width || config.height != height {
            config.width = width;
            config.height = height;
            resized = true;
            ended = ctx.end_frame();
            ctx.offscreen = None;
            ctx.offscreen_presented = false;
            ctx.offscreen_acquired = false;
        }
        if let Some(frame) = &ctx.frame {
            return Ok(frame.id);
        }
        orphan = ctx.orphan.take();
        let configure_surface = match &view {
            Some(v) => {
                let new = !ctx
                    .configured
                    .as_ref()
                    .is_some_and(|c| Arc::ptr_eq(c, &v.surface));
                ctx.configured = Some(Arc::clone(&v.surface));
                if new && let Some(config) = ctx.config.as_mut() {
                    config.fit(&v.surface);
                }
                new || resized
            }
            None => {
                ctx.configured = None;
                false
            }
        };
        let config = ctx.config.clone().expect("checked above");
        let busy = Busy::new(context, ctx);
        (config, ended, view, configure_surface, busy)
    };
    drop((ended, orphan));
    let surface = view.map(|v| v.surface);
    if let (Some(surface), true) = (&surface, configure_surface) {
        configure_view(context, surface, &config, wgpu::TextureUsages::empty());
    }
    let start = now_ms();
    let mut occluded = false;
    let mut acquire_failed = false;
    let acquired = surface
        .as_ref()
        .filter(|_| config.shown.is_none())
        .and_then(|s| match acquire(context, s, &config) {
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
        });
    let mut all = contexts();
    let acquired = acquired.filter(|frame| {
        views::get(context).is_some_and(|v| Arc::ptr_eq(&v.surface, &frame.surface))
    });
    let ctx = all.entry(context).or_default();
    let (texture, source, acquisition) = match acquired {
        Some(frame) => (
            frame.texture.texture.clone(),
            Source::Surface(frame),
            Acquisition::Surface,
        ),
        None => {
            let texture = ctx
                .offscreen
                .get_or_insert_with(|| config.offscreen())
                .clone();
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
    Ok(id)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Missed {
    Occluded,
    Other,
}

fn acquire(
    context_id: u32,
    surface: &Arc<wgpu::Surface<'static>>,
    config: &Config,
) -> Result<wgpu::SurfaceTexture, Missed> {
    for attempt in 0..2 {
        match surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(t)
            | wgpu::CurrentSurfaceTexture::Suboptimal(t) => {
                return Ok(t);
            }
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost
                if attempt == 0 =>
            {
                reconfigure(context_id, surface, config, wgpu::TextureUsages::empty());
            }
            wgpu::CurrentSurfaceTexture::Occluded => return Err(Missed::Occluded),
            _ => return Err(Missed::Other),
        }
    }
    Err(Missed::Other)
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
        show(&shown, &device, &mut encoder, &frame, &target);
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
        let id = WgpuCanvasContext::allocate_context_id();
        contexts().insert(
            id,
            Context {
                offscreen: Some(offscreen.clone()),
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
}

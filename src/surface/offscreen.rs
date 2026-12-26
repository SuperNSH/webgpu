#[cfg(any(test, all(feature = "surfaces", target_os = "linux")))]
use std::collections::VecDeque;
#[cfg(any(test, all(feature = "surfaces", target_os = "linux")))]
use std::marker::PhantomData;
use std::sync::Arc;

use nsh_core::{JsonValue, prelude::*};
use parking_lot::{Mutex, MutexGuard};
use rustc_hash::{FxBuildHasher, FxHashMap};
use serde::Deserialize;

use crate::{
    api::{
        device::DeviceEntry,
        texture::{TextureEntry, WgpuTexture, spec_format, spec_usage},
    },
    bytes::swap_red_blue,
    convert::{de, parse},
    error::{NativeError, guard},
    pending, pump,
    registry::{self, Id},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub format: wgpu::TextureFormat,
    pub data: Vec<u8>,
    pub stride: usize,
    pub opaque: bool,
}

impl Frame {
    pub fn to_rgba8(&self) -> Option<Vec<u8>> {
        self.clone().into_rgba8()
    }

    pub fn into_rgba8(self) -> Option<Vec<u8>> {
        use wgpu::TextureFormat as F;
        let row = self.width as usize * 4;
        let unpad = |data: Vec<u8>| {
            if self.stride == row {
                return data;
            }
            if self.stride < row {
                return Vec::new();
            }
            let mut packed = Vec::with_capacity(row * self.height as usize);
            for line in data.chunks_exact(self.stride).take(self.height as usize) {
                packed.extend_from_slice(&line[..row]);
            }
            packed
        };
        match self.format {
            F::Rgba8Unorm | F::Rgba8UnormSrgb => Some(unpad(self.data)),
            F::Bgra8Unorm | F::Bgra8UnormSrgb => {
                let mut data = unpad(self.data);
                swap_red_blue(&mut data);
                Some(data)
            }
            _ => None,
        }
    }
}

pub type Presenter = Arc<dyn Fn(Frame) + Send + Sync>;

#[cfg(any(test, all(feature = "surfaces", target_os = "linux")))]
pub(crate) const DMA_BUF_RING_SIZE: usize = 3;

#[cfg(all(target_os = "linux", any(test, feature = "surfaces")))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct DmabufPoolKey {
    pub(crate) device: Id,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) format: wgpu::TextureFormat,
    pub(crate) opaque: bool,
}

#[cfg(any(test, all(feature = "surfaces", target_os = "linux")))]
struct SlotPoolInner<S> {
    idle: VecDeque<S>,
    allocated: usize,
    retired: bool,
}

#[cfg(any(test, all(feature = "surfaces", target_os = "linux")))]
pub(crate) struct SlotPool<S> {
    cap: usize,
    inner: Arc<Mutex<SlotPoolInner<S>>>,
}

#[cfg(any(test, all(feature = "surfaces", target_os = "linux")))]
pub(crate) struct SlotLease<S> {
    slot: Option<S>,
    pool: Arc<Mutex<SlotPoolInner<S>>>,
}

#[cfg(any(test, all(feature = "surfaces", target_os = "linux")))]
pub(crate) struct SlotReservation<S> {
    pool: Option<Arc<Mutex<SlotPoolInner<S>>>>,
    _marker: PhantomData<fn() -> S>,
}

#[cfg(any(test, all(feature = "surfaces", target_os = "linux")))]
pub(crate) enum Acquire<S> {
    Reuse(SlotLease<S>),
    Reserved(SlotReservation<S>),
    Exhausted,
}

#[cfg(any(test, all(feature = "surfaces", target_os = "linux")))]
impl<S> SlotPool<S> {
    pub(crate) fn new(cap: usize) -> Self {
        Self {
            cap,
            inner: Arc::new(Mutex::new(SlotPoolInner {
                idle: VecDeque::new(),
                allocated: 0,
                retired: false,
            })),
        }
    }

    pub(crate) fn acquire_or_reserve(&self) -> Acquire<S> {
        let mut inner = self.inner.lock();
        if inner.retired {
            return Acquire::Exhausted;
        }
        if let Some(slot) = inner.idle.pop_front() {
            return Acquire::Reuse(SlotLease {
                slot: Some(slot),
                pool: Arc::clone(&self.inner),
            });
        }
        if inner.allocated < self.cap {
            inner.allocated += 1;
            return Acquire::Reserved(SlotReservation {
                pool: Some(Arc::clone(&self.inner)),
                _marker: PhantomData,
            });
        }
        Acquire::Exhausted
    }

    pub(crate) fn retire(&self) {
        let drained: Vec<S> = {
            let mut inner = self.inner.lock();
            inner.retired = true;
            inner.allocated = inner.allocated.saturating_sub(inner.idle.len());
            inner.idle.drain(..).collect()
        };
        drop(drained);
    }

    #[cfg(test)]
    fn allocated(&self) -> usize {
        self.inner.lock().allocated
    }

    #[cfg(test)]
    fn idle_len(&self) -> usize {
        self.inner.lock().idle.len()
    }
}

#[cfg(any(test, all(feature = "surfaces", target_os = "linux")))]
impl<S> Drop for SlotPool<S> {
    fn drop(&mut self) {
        self.retire();
    }
}

#[cfg(any(test, all(feature = "surfaces", target_os = "linux")))]
impl<S> SlotReservation<S> {
    pub(crate) fn commit(mut self, slot: S) -> SlotLease<S> {
        let pool = self.pool.take().expect("slot reservation active");
        SlotLease {
            slot: Some(slot),
            pool,
        }
    }
}

#[cfg(any(test, all(feature = "surfaces", target_os = "linux")))]
impl<S> Drop for SlotReservation<S> {
    fn drop(&mut self) {
        if let Some(pool) = self.pool.take() {
            pool.lock().allocated -= 1;
        }
    }
}

#[cfg(any(test, all(feature = "surfaces", target_os = "linux")))]
impl<S> SlotLease<S> {
    #[cfg(all(feature = "surfaces", target_os = "linux"))]
    pub(crate) fn slot(&self) -> &S {
        self.slot.as_ref().expect("slot lease active")
    }

    #[cfg(all(target_os = "linux", any(test, feature = "surfaces")))]
    pub(crate) fn slot_mut(&mut self) -> &mut S {
        self.slot.as_mut().expect("slot lease active")
    }

    pub(crate) fn discard(mut self) {
        let Some(slot) = self.slot.take() else {
            return;
        };
        {
            self.pool.lock().allocated -= 1;
        }
        drop(slot);
    }
}

#[cfg(any(test, all(feature = "surfaces", target_os = "linux")))]
impl<S> Drop for SlotLease<S> {
    fn drop(&mut self) {
        let Some(slot) = self.slot.take() else {
            return;
        };
        let discarded = {
            let mut inner = self.pool.lock();
            if inner.retired {
                inner.allocated -= 1;
                Some(slot)
            } else {
                inner.idle.push_back(slot);
                None
            }
        };
        drop(discarded);
    }
}

#[cfg(all(target_os = "linux", any(test, feature = "surfaces")))]
pub(crate) type DmabufLease = SlotLease<crate::interop::linux::ExportedDmabuf>;

#[cfg(all(target_os = "linux", any(test, feature = "surfaces")))]
pub(crate) struct DmabufDelivery {
    pub(crate) lease: DmabufLease,
    pub(crate) seq: u64,
    pub(crate) fallback: PendingFrame,
}

#[cfg(all(target_os = "linux", any(test, feature = "surfaces")))]
pub(crate) type DmabufPresenter = Arc<dyn Fn(DmabufDelivery) + Send + Sync>;

#[cfg(all(target_os = "linux", any(test, feature = "surfaces")))]
enum PoolState {
    Active(
        DmabufPoolKey,
        SlotPool<crate::interop::linux::ExportedDmabuf>,
    ),
    Unsupported(DmabufPoolKey),
    Disabled,
}

#[cfg(all(target_os = "linux", any(test, feature = "surfaces")))]
type DmabufFormats = Arc<[(u32, u64)]>;

#[cfg(all(target_os = "linux", any(test, feature = "surfaces")))]
#[derive(Clone)]
struct DmabufSink {
    presenter: DmabufPresenter,
    formats: Arc<Mutex<DmabufFormats>>,
    pool: Arc<Mutex<Option<PoolState>>>,
}

#[cfg(all(target_os = "linux", any(test, feature = "surfaces")))]
enum DmabufAttempt {
    Ready(DmabufLease),
    Fallback,
}

pub(crate) struct PendingFrame {
    device: DeviceEntry,
    texture: wgpu::Texture,
    opaque: bool,
}

struct DeliveryState<T> {
    in_flight: bool,
    pending: Option<(u64, T)>,
    latest_seq: u64,
}

impl<T> Default for DeliveryState<T> {
    fn default() -> Self {
        Self {
            in_flight: false,
            pending: None,
            latest_seq: 0,
        }
    }
}

impl<T> DeliveryState<T> {
    fn enqueue(&mut self, item: T) -> (Option<(u64, T)>, Option<T>) {
        self.latest_seq = self.latest_seq.wrapping_add(1).max(1);
        let seq = self.latest_seq;
        if self.in_flight {
            let replaced = self.pending.replace((seq, item)).map(|(_, old)| old);
            (None, replaced)
        } else {
            self.in_flight = true;
            (Some((seq, item)), None)
        }
    }

    fn finish(&mut self) -> Option<(u64, T)> {
        match self.pending.take() {
            Some(next) => Some(next),
            None => {
                self.in_flight = false;
                None
            }
        }
    }

    fn clear(&mut self) -> Option<T> {
        self.pending.take().map(|(_, item)| item)
    }

    #[cfg(all(target_os = "linux", any(test, feature = "surfaces")))]
    fn begin_fallback(&mut self, seq: u64) -> bool {
        if self.latest_seq == seq && !self.in_flight {
            self.in_flight = true;
            true
        } else {
            false
        }
    }
}

#[derive(Clone)]
struct Shown {
    presenter: Presenter,
    width: u32,
    height: u32,
    delivery: Arc<Mutex<DeliveryState<PendingFrame>>>,
    #[cfg(all(target_os = "linux", any(test, feature = "surfaces")))]
    dmabuf: Option<DmabufSink>,
}

#[derive(Clone)]
struct Target {
    device: Id,
    format: wgpu::TextureFormat,
    usage: u32,
    view_formats: Vec<wgpu::TextureFormat>,
    opaque: bool,
    width: u32,
    height: u32,
    current: Option<(Id, wgpu::Texture)>,
    presented: Option<(Id, wgpu::Texture)>,
}

#[derive(Default)]
struct State {
    targets: FxHashMap<u32, Target>,
    shown: FxHashMap<u32, Shown>,
}

static STATE: Mutex<State> = Mutex::new(State {
    targets: FxHashMap::with_hasher(FxBuildHasher),
    shown: FxHashMap::with_hasher(FxBuildHasher),
});

fn state() -> MutexGuard<'static, State> {
    STATE.lock()
}

pub fn show(context_id: u32, presenter: Presenter, width: u32, height: u32) {
    state().shown.insert(
        context_id,
        Shown {
            presenter,
            width,
            height,
            delivery: Arc::default(),
            #[cfg(all(target_os = "linux", any(test, feature = "surfaces")))]
            dmabuf: None,
        },
    );
}

#[cfg(all(target_os = "linux", any(test, feature = "surfaces")))]
pub(crate) fn show_with_dmabuf(
    context_id: u32,
    presenter: Presenter,
    dmabuf_presenter: DmabufPresenter,
    formats: DmabufFormats,
    width: u32,
    height: u32,
) {
    let previous = state().shown.insert(
        context_id,
        Shown {
            presenter,
            width,
            height,
            delivery: Arc::default(),
            dmabuf: Some(DmabufSink {
                presenter: dmabuf_presenter,
                formats: Arc::new(Mutex::new(formats)),
                pool: Arc::new(Mutex::new(None)),
            }),
        },
    );
    if let Some(sink) = previous.and_then(|s| s.dmabuf) {
        let retired = sink.pool.lock().take();
        drop(retired);
    }
}

#[cfg(all(target_os = "linux", any(test, feature = "surfaces")))]
pub(crate) fn set_dmabuf_formats(context_id: u32, formats: DmabufFormats) {
    let sink = state()
        .shown
        .get(&context_id)
        .and_then(|s| s.dmabuf.clone());
    let Some(sink) = sink else {
        return;
    };
    let changed = {
        let mut current = sink.formats.lock();
        if *current == formats {
            false
        } else {
            *current = formats;
            true
        }
    };
    if changed {
        let retired = sink.pool.lock().take();
        drop(retired);
    }
}

#[cfg(all(target_os = "linux", any(test, feature = "surfaces")))]
pub(crate) fn disable_dmabuf(context_id: u32) {
    let sink = state()
        .shown
        .get(&context_id)
        .and_then(|s| s.dmabuf.clone());
    let Some(sink) = sink else {
        return;
    };
    let retired = sink.pool.lock().replace(PoolState::Disabled);
    drop(retired);
}

#[cfg(all(target_os = "linux", any(test, feature = "surfaces")))]
pub(crate) fn fallback_dmabuf(context_id: u32, seq: u64, frame: PendingFrame) {
    disable_dmabuf(context_id);
    let Some(shown) = state().shown.get(&context_id).cloned() else {
        return;
    };
    if !shown.delivery.lock().begin_fallback(seq) {
        return;
    }
    if let Err(err) = dispatch_readback(frame, shown.presenter, shown.delivery, shown.dmabuf) {
        #[cfg(feature = "surfaces")]
        log::warn!("webgpu.canvas: MemoryTexture fallback failed after DMA-BUF error: {err}");
        #[cfg(not(feature = "surfaces"))]
        let _ = err;
    }
}

pub fn resize(context_id: u32, width: u32, height: u32) {
    #[cfg(all(target_os = "linux", any(test, feature = "surfaces")))]
    let retired = {
        let mut state = state();
        if let Some(shown) = state.shown.get_mut(&context_id) {
            shown.width = width;
            shown.height = height;
            let (w, h) = (width.max(1), height.max(1));
            shown.dmabuf.as_ref().and_then(|sink| {
                let mut pool = sink.pool.lock();
                let mismatch = matches!(
                    pool.as_ref(),
                    Some(PoolState::Active(k, _) | PoolState::Unsupported(k))
                        if k.width != w || k.height != h
                );
                mismatch.then(|| pool.take()).flatten()
            })
        } else {
            None
        }
    };
    #[cfg(all(target_os = "linux", any(test, feature = "surfaces")))]
    drop(retired);
    #[cfg(not(all(target_os = "linux", any(test, feature = "surfaces"))))]
    if let Some(shown) = state().shown.get_mut(&context_id) {
        shown.width = width;
        shown.height = height;
    }
}

pub fn hide(context_id: u32) {
    let shown = state().shown.remove(&context_id);
    if let Some(shown) = shown {
        let pending = shown.delivery.lock().clear();
        drop(pending);
        #[cfg(all(target_os = "linux", any(test, feature = "surfaces")))]
        if let Some(sink) = shown.dmabuf {
            let retired = sink.pool.lock().take();
            drop(retired);
        }
    }
}

pub fn shown_size(context_id: u32) -> Option<(u32, u32)> {
    state().shown.get(&context_id).map(|s| (s.width, s.height))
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
    #[serde(default = "opaque")]
    alpha_mode: String,
}

fn opaque() -> String {
    "opaque".to_owned()
}

fn render_attachment() -> u32 {
    wgpu::TextureUsages::RENDER_ATTACHMENT.bits()
}

pub fn configure(
    context_id: u32,
    configuration: JsonValue,
    width: u32,
    height: u32,
) -> Result<(), NativeError> {
    let config: Configuration = parse("GPUCanvasConfiguration", configuration)?;
    DeviceEntry::get(config.device)?;
    let (width, height) = shown_size(context_id).unwrap_or((width, height));
    state().targets.insert(
        context_id,
        Target {
            device: config.device,
            format: config.format,
            usage: config.usage,
            view_formats: config.view_formats,
            opaque: match config.alpha_mode.as_str() {
                "opaque" => true,
                "premultiplied" => false,
                other => {
                    return Err(NativeError::type_error(format!(
                        "GPUCanvasConfiguration: alphaMode {other:?} is not a GPUCanvasAlphaMode"
                    )));
                }
            },
            width: width.max(1),
            height: height.max(1),
            current: None,
            presented: None,
        },
    );
    Ok(())
}

pub fn unconfigure(context_id: u32) {
    let target = state().targets.remove(&context_id);
    if let Some((_, texture)) = target.and_then(|t| t.current) {
        texture.destroy();
    }
}

pub fn is_configured(context_id: u32) -> bool {
    state().targets.contains_key(&context_id)
}

pub fn current_texture(context_id: u32) -> Result<Id, NativeError> {
    let mut target = {
        let state = state();
        let target = state.targets.get(&context_id).ok_or_else(|| {
            NativeError::new(
                crate::error::ErrorName::InvalidStateError,
                "getCurrentTexture: the context is not configured",
            )
        })?;
        let shown = state
            .shown
            .get(&context_id)
            .map(|s| (s.width.max(1), s.height.max(1)));
        let resized = shown.filter(|&size| size != (target.width, target.height));
        if resized.is_none()
            && let Some((id, _)) = &target.current
        {
            return Ok(*id);
        }
        let mut target = target.clone();
        if let Some((w, h)) = resized {
            target.width = w;
            target.height = h;
            target.current = None;
        }
        target
    };
    let operation = |e: NativeError| NativeError::operation(e.to_string());
    let device = DeviceEntry::get(target.device).map_err(operation)?;
    let format = spec_format(target.format).map_err(operation)?;
    for view_format in &target.view_formats {
        spec_format(*view_format).map_err(operation)?;
    }
    let usage = spec_usage(&device, target.usage | wgpu::TextureUsages::COPY_SRC.bits());
    let id = WgpuTexture::create_internal(
        &device,
        &wgpu::TextureDescriptor {
            label: Some("GPUCanvasContext texture"),
            size: wgpu::Extent3d {
                width: target.width,
                height: target.height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage,
            view_formats: &target.view_formats,
        },
    );
    let texture = registry::with(id, |t: &TextureEntry| t.texture.clone())?;
    target.current = Some((id, texture));
    state().targets.insert(context_id, target);
    Ok(id)
}

pub fn presented_texture(context_id: u32) -> Option<(Id, wgpu::Texture)> {
    state()
        .targets
        .get(&context_id)
        .and_then(|t| t.presented.clone())
}

pub fn size(context_id: u32) -> Option<(u32, u32)> {
    state()
        .targets
        .get(&context_id)
        .map(|t| (t.width, t.height))
}

pub fn present(context_id: u32) -> Result<(), NativeError> {
    let (texture, device, opaque) = {
        let mut state = state();
        let Some(target) = state.targets.get_mut(&context_id) else {
            return Ok(());
        };
        let Some((id, texture)) = target.current.take() else {
            return Ok(());
        };
        target.presented = Some((id, texture.clone()));
        (texture, target.device, target.opaque)
    };
    let device = DeviceEntry::get(device)?;
    deliver(context_id, &device, &texture, opaque)?;
    Ok(())
}

pub fn deliver(
    context_id: u32,
    device: &DeviceEntry,
    texture: &wgpu::Texture,
    opaque: bool,
) -> Result<bool, NativeError> {
    let Some(shown) = state().shown.get(&context_id).cloned() else {
        return Ok(false);
    };
    let next = PendingFrame {
        device: device.clone(),
        texture: texture.clone(),
        opaque,
    };
    let (first, replaced) = shown.delivery.lock().enqueue(next);
    drop(replaced);
    let Some((seq, first)) = first else {
        return Ok(true);
    };
    #[cfg(not(all(target_os = "linux", any(test, feature = "surfaces"))))]
    let _ = seq;
    dispatch_delivery(
        #[cfg(all(target_os = "linux", any(test, feature = "surfaces")))]
        seq,
        first,
        shown.presenter,
        shown.delivery,
        #[cfg(all(target_os = "linux", any(test, feature = "surfaces")))]
        shown.dmabuf,
    )?;
    Ok(true)
}

#[cfg(all(target_os = "linux", any(test, feature = "surfaces")))]
fn dmabuf_candidate(
    sink: &DmabufSink,
    frame: &PendingFrame,
) -> Option<(DmabufPoolKey, DmabufFormats)> {
    if !frame
        .texture
        .usage()
        .contains(wgpu::TextureUsages::COPY_SRC)
    {
        return None;
    }
    let key = DmabufPoolKey {
        device: frame.device.id,
        width: frame.texture.width(),
        height: frame.texture.height(),
        format: frame.texture.format(),
        opaque: frame.opaque,
    };
    crate::interop::linux::dmabuf_fourcc(key.format, key.opaque)?;
    let formats = Arc::clone(&sink.formats.lock());
    if formats.is_empty() {
        return None;
    }
    let blocked = {
        let guard = sink.pool.lock();
        matches!(guard.as_ref(), Some(PoolState::Disabled))
            || matches!(guard.as_ref(), Some(PoolState::Unsupported(cached)) if *cached == key)
    };
    if blocked {
        return None;
    }
    Some((key, formats))
}

#[cfg(all(target_os = "linux", any(test, feature = "surfaces")))]
fn try_deliver_dmabuf(
    sink: &DmabufSink,
    key: DmabufPoolKey,
    formats: &[(u32, u64)],
    frame: &PendingFrame,
) -> DmabufAttempt {
    let (acquire, retired) = {
        let mut guard = sink.pool.lock();
        let retired = match guard.as_ref() {
            Some(PoolState::Disabled) => return DmabufAttempt::Fallback,
            Some(PoolState::Unsupported(cached)) if *cached == key => {
                return DmabufAttempt::Fallback;
            }
            Some(PoolState::Active(cached, _)) if *cached == key => None,
            _ => guard.replace(PoolState::Active(key, SlotPool::new(DMA_BUF_RING_SIZE))),
        };
        let acquire = match guard.as_ref() {
            Some(PoolState::Active(_, pool)) => pool.acquire_or_reserve(),
            _ => Acquire::Exhausted,
        };
        (acquire, retired)
    };
    drop(retired);
    let mut lease = match acquire {
        Acquire::Reuse(lease) => lease,
        Acquire::Reserved(reservation) => {
            match crate::interop::linux::export_dmabuf(
                &frame.device,
                key.width,
                key.height,
                key.format,
                key.opaque,
                formats,
            ) {
                Ok(exported) => reservation.commit(exported),
                Err(err) => {
                    drop(reservation);
                    if err.name == crate::error::ErrorName::Unsupported {
                        let retired = {
                            let mut guard = sink.pool.lock();
                            let same_key = matches!(
                                guard.as_ref(),
                                Some(PoolState::Active(k, _)) if *k == key
                            ) || guard.is_none();
                            if same_key {
                                guard.replace(PoolState::Unsupported(key))
                            } else {
                                None
                            }
                        };
                        drop(retired);
                    }
                    return DmabufAttempt::Fallback;
                }
            }
        }
        Acquire::Exhausted => return DmabufAttempt::Fallback,
    };
    let submitted = match crate::interop::linux::copy_to_dmabuf(
        &frame.device,
        &frame.texture,
        lease.slot_mut(),
    ) {
        Ok(submitted) => submitted,
        Err(_) => {
            drop(lease);
            return DmabufAttempt::Fallback;
        }
    };
    // why: wgpu-hal omits VK_KHR_external_fence_fd and VK_KHR_external_semaphore_fd, so the offscreen worker waits for the copy submission before handing the fd to GDK.
    match frame.device.device.poll(wgpu::PollType::Wait {
        submission_index: Some(submitted),
        timeout: Some(std::time::Duration::from_secs(5)),
    }) {
        Ok(_) => DmabufAttempt::Ready(lease),
        Err(_) => {
            lease.discard();
            DmabufAttempt::Fallback
        }
    }
}

fn dispatch_delivery(
    #[cfg(all(target_os = "linux", any(test, feature = "surfaces")))] seq: u64,
    current: PendingFrame,
    presenter: Presenter,
    delivery: Arc<Mutex<DeliveryState<PendingFrame>>>,
    #[cfg(all(target_os = "linux", any(test, feature = "surfaces")))] dmabuf: Option<DmabufSink>,
) -> Result<(), NativeError> {
    #[cfg(all(target_os = "linux", any(test, feature = "surfaces")))]
    {
        if let Some(sink) = dmabuf {
            if let Some((key, formats)) = dmabuf_candidate(&sink, &current) {
                worker::run(Box::new(move || {
                    match try_deliver_dmabuf(&sink, key, &formats, &current) {
                        DmabufAttempt::Ready(lease) => {
                            let next = delivery.lock().finish();
                            if let Some((next_seq, next)) = next {
                                let _ = dispatch_delivery(
                                    next_seq,
                                    next,
                                    Arc::clone(&presenter),
                                    Arc::clone(&delivery),
                                    Some(sink.clone()),
                                );
                            }
                            (sink.presenter)(DmabufDelivery {
                                lease,
                                seq,
                                fallback: current,
                            });
                        }
                        DmabufAttempt::Fallback => {
                            let _ = dispatch_readback(current, presenter, delivery, Some(sink));
                        }
                    }
                }));
                return Ok(());
            }
            dispatch_readback(current, presenter, delivery, Some(sink))
        } else {
            dispatch_readback(current, presenter, delivery, None)
        }
    }
    #[cfg(not(all(target_os = "linux", any(test, feature = "surfaces"))))]
    dispatch_readback(current, presenter, delivery)
}

fn dispatch_readback(
    mut current: PendingFrame,
    presenter: Presenter,
    delivery: Arc<Mutex<DeliveryState<PendingFrame>>>,
    #[cfg(all(target_os = "linux", any(test, feature = "surfaces")))] dmabuf: Option<DmabufSink>,
) -> Result<(), NativeError> {
    let mut first_error = None;
    loop {
        let readback = match Readback::copy(&current.device, &current.texture, None) {
            Ok((readback, _)) => readback,
            Err(e) => {
                let err = first_error.unwrap_or(e);
                match delivery.lock().finish() {
                    Some((_, next)) => {
                        first_error = Some(err);
                        current = next;
                        continue;
                    }
                    None => return Err(err),
                }
            }
        };
        let opaque = current.opaque;
        let done = Arc::clone(&readback.done);
        #[cfg(all(target_os = "linux", any(test, feature = "surfaces")))]
        let dmabuf_next = dmabuf.clone();
        pump::watch(&current.device.device, &done);
        pending::then(
            &done,
            Box::new(move |outcome| {
                let present = move || {
                    let frame = outcome.and_then(|()| readback.into_padded_frame(opaque));
                    let next = delivery.lock().finish();
                    if let Some((next_seq, next)) = next {
                        #[cfg(not(all(target_os = "linux", any(test, feature = "surfaces"))))]
                        let _ = next_seq;
                        let _ = dispatch_delivery(
                            #[cfg(all(target_os = "linux", any(test, feature = "surfaces")))]
                            next_seq,
                            next,
                            Arc::clone(&presenter),
                            Arc::clone(&delivery),
                            #[cfg(all(target_os = "linux", any(test, feature = "surfaces")))]
                            dmabuf_next,
                        );
                    }
                    if let Ok(frame) = frame {
                        presenter(frame);
                    }
                };
                #[cfg(not(target_arch = "wasm32"))]
                worker::run(Box::new(present));
                #[cfg(target_arch = "wasm32")]
                present();
            }),
        );
        return match first_error {
            Some(err) => Err(err),
            None => Ok(()),
        };
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod worker {
    use std::sync::mpsc;

    use parking_lot::Mutex;

    pub(super) type Job = Box<dyn FnOnce() + Send>;

    static WORKER: Mutex<Option<mpsc::Sender<Job>>> = Mutex::new(None);

    pub(super) fn run(job: Job) {
        let mut worker = WORKER.lock();
        let job = match worker.as_ref() {
            Some(tx) => match tx.send(job) {
                Ok(()) => return,
                Err(mpsc::SendError(job)) => job,
            },
            None => job,
        };
        let (tx, rx) = mpsc::channel::<Job>();
        let spawned = std::thread::Builder::new()
            .name("nsh-webgpu offscreen".into())
            .spawn(move || {
                while let Ok(job) = rx.recv() {
                    job();
                }
            });
        match spawned {
            Ok(_) => {
                let _ = tx.send(job);
                *worker = Some(tx);
            }
            Err(_) => {
                drop(worker);
                job();
            }
        }
    }
}

const POOLED: usize = 4;
const STAGING_GRANULE: u64 = 64 * 1024;

type Staging = Arc<Mutex<Vec<wgpu::Buffer>>>;

fn staging_bucket(used: u64) -> u64 {
    let used = used.max(STAGING_GRANULE);
    let p = used.next_power_of_two();
    let step = (p >> 2).max(STAGING_GRANULE);
    used.next_multiple_of(step)
}

fn return_pooled<T>(pool: &Mutex<Vec<T>>, item: T) {
    let evicted = {
        let mut pool = pool.lock();
        let evicted = (pool.len() >= POOLED).then(|| pool.remove(0));
        pool.push(item);
        evicted
    };
    drop(evicted);
}

fn staging(device: &DeviceEntry, used: u64) -> wgpu::Buffer {
    let pooled = {
        let mut pool = device.staging.lock();
        let best = pool
            .iter()
            .enumerate()
            .filter(|(_, b)| b.size() >= used)
            .min_by_key(|(_, b)| b.size())
            .map(|(i, _)| i);
        best.map(|i| pool.remove(i))
    };
    pooled.unwrap_or_else(|| {
        device.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("nsh-webgpu readback"),
            size: staging_bucket(used),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        })
    })
}

struct Readback {
    buffer: wgpu::Buffer,
    pool: Staging,
    width: u32,
    height: u32,
    format: wgpu::TextureFormat,
    row: u32,
    padded_row: u32,
    used: u64,
    done: pending::Slot,
}

impl Readback {
    fn copy(
        device: &DeviceEntry,
        texture: &wgpu::Texture,
        ticket: Option<pending::Slot>,
    ) -> Result<(Self, wgpu::SubmissionIndex), NativeError> {
        let format = texture.format();
        let bpp = format
            .block_copy_size(None)
            .filter(|_| format.block_dimensions() == (1, 1));
        let Some(bpp) = bpp else {
            return Err(NativeError::operation(format!(
                "readback: format {format:?} cannot be read back"
            )));
        };
        if !texture.usage().contains(wgpu::TextureUsages::COPY_SRC) {
            return Err(NativeError::operation(
                "readback: the texture's usage has no COPY_SRC",
            ));
        }
        let (width, height) = (texture.width(), texture.height());
        let row = width * bpp;
        let padded_row =
            row.div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT) * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let used = u64::from(padded_row) * u64::from(height);
        let buffer = staging(device, used);
        let mut encoder = device
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("nsh-webgpu readback"),
            });
        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded_row),
                    rows_per_image: Some(height),
                },
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        let submitted = device.queue.submit([encoder.finish()]);
        pump::submitted(&device.device, &device.submits);
        let done = ticket.unwrap_or_default();
        let filled = Arc::clone(&done);
        buffer.map_async(wgpu::MapMode::Read, ..used, move |result| {
            let outcome = result.map_err(|e| NativeError::operation(format!("readback: {e}")));
            pending::fill(&filled, outcome);
        });
        let readback = Self {
            buffer,
            pool: Arc::clone(&device.staging),
            width,
            height,
            format,
            row,
            padded_row,
            used,
            done,
        };
        Ok((readback, submitted))
    }

    fn start(device: &DeviceEntry, texture: &wgpu::Texture) -> Result<(Self, Id), NativeError> {
        let (ticket, slot) = pending::start(&device.device);
        match Self::copy(device, texture, Some(slot)) {
            Ok((readback, _)) => Ok((readback, ticket)),
            Err(e) => {
                pending::forget(ticket);
                Err(e)
            }
        }
    }

    fn outcome(&self) -> Option<Result<(), NativeError>> {
        pending::outcome(&self.done)
    }

    #[cfg(target_arch = "wasm32")]
    fn finish(self, device: &wgpu::Device) -> Result<Frame, NativeError> {
        pump::watch(device, &self.done);
        // why: blocking wasm's one thread would stop the event loop the browser finishes the map on.
        if cfg!(target_arch = "wasm32") && self.outcome().is_none() {
            return Err(NativeError::operation("readback: the GPU did not finish"));
        }
        pollster::block_on(pending::finished(&self.done))?;
        self.unpad()
    }

    fn unpad(self) -> Result<Frame, NativeError> {
        let stride = self.row as usize;
        let mut data = Vec::new();
        let (width, height, format) = self.read_into(&mut data)?;
        Ok(Frame {
            width,
            height,
            format,
            data,
            stride,
            opaque: false,
        })
    }

    fn into_padded_frame(self, opaque: bool) -> Result<Frame, NativeError> {
        let mut data = Vec::new();
        let read = self
            .buffer
            .slice(..self.used)
            .get_mapped_range()
            .map(|mapped| {
                data.extend_from_slice(&mapped[..self.used as usize]);
            })
            .map_err(|e| NativeError::operation(format!("readback: {e}")));
        self.buffer.unmap();
        return_pooled(&self.pool, self.buffer);
        read.map(|()| Frame {
            width: self.width,
            height: self.height,
            format: self.format,
            data,
            stride: self.padded_row as usize,
            opaque,
        })
    }

    fn read_into(self, dst: &mut Vec<u8>) -> Result<(u32, u32, wgpu::TextureFormat), NativeError> {
        let (row, padded_row) = (self.row as usize, self.padded_row as usize);
        let read = self
            .buffer
            .slice(..self.used)
            .get_mapped_range()
            .map(|mapped| {
                dst.clear();
                if row == padded_row {
                    dst.extend_from_slice(&mapped[..row * self.height as usize]);
                } else {
                    dst.reserve(row * self.height as usize);
                    for line in mapped.chunks_exact(padded_row) {
                        dst.extend_from_slice(&line[..row]);
                    }
                }
            })
            .map_err(|e| NativeError::operation(format!("readback: {e}")));
        self.buffer.unmap();
        return_pooled(&self.pool, self.buffer);
        read.map(|()| (self.width, self.height, self.format))
    }
}

static READBACKS: Mutex<FxHashMap<Id, Readback>> =
    Mutex::new(FxHashMap::with_hasher(FxBuildHasher));

fn readbacks() -> MutexGuard<'static, FxHashMap<Id, Readback>> {
    READBACKS.lock()
}

#[cfg(not(target_arch = "wasm32"))]
pub fn read_texture(texture: Id) -> Result<Frame, NativeError> {
    let mut data = Vec::new();
    let (width, height, format) = read_texture_into(texture, &mut data)?;
    let bpp = format
        .block_copy_size(None)
        .filter(|_| format.block_dimensions() == (1, 1))
        .unwrap_or(0);
    Ok(Frame {
        width,
        height,
        format,
        data,
        stride: width as usize * bpp as usize,
        opaque: false,
    })
}

#[cfg(target_arch = "wasm32")]
pub fn read_texture(texture: Id) -> Result<Frame, NativeError> {
    let entry = registry::get::<TextureEntry>(texture)?;
    let device = DeviceEntry::get(entry.device)?;
    let (readback, ticket) = Readback::start(&device, &entry.texture)?;
    let frame = readback.finish(&device.device);
    pending::forget(ticket);
    frame
}

#[cfg(not(target_arch = "wasm32"))]
pub fn read_texture_into(
    texture: Id,
    dst: &mut Vec<u8>,
) -> Result<(u32, u32, wgpu::TextureFormat), NativeError> {
    let entry = registry::get::<TextureEntry>(texture)?;
    let device = DeviceEntry::get(entry.device)?;
    let (readback, submitted) = Readback::copy(&device, &entry.texture, None)?;
    device
        .device
        .poll(wgpu::PollType::Wait {
            submission_index: Some(submitted),
            timeout: Some(std::time::Duration::from_secs(5)),
        })
        .map_err(|e| NativeError::operation(format!("readback: {e}")))?;
    match readback.outcome() {
        Some(Ok(())) => readback.read_into(dst),
        Some(Err(e)) => Err(e),
        None => Err(NativeError::operation("readback: the GPU did not finish")),
    }
}

#[module]
pub struct WgpuOffscreenCanvas;

#[module]
impl WgpuOffscreenCanvas {
    pub fn read_pixels(texture: u32) -> Result<u32, String> {
        guard(|| {
            let entry = registry::get::<TextureEntry>(texture)?;
            let device = DeviceEntry::get(entry.device)?;
            let (readback, ticket) = Readback::start(&device, &entry.texture)?;
            readbacks().insert(ticket, readback);
            Ok(ticket)
        })
    }

    pub fn take_pixels(ticket: u32) -> Result<Vec<u8>, String> {
        guard(|| {
            let readback = readbacks()
                .remove(&ticket)
                .ok_or_else(|| NativeError::type_error(format!("no readback {ticket}")))?;
            match readback.outcome() {
                Some(Ok(())) => Ok(readback.unpad()?.data),
                Some(Err(e)) => Err(e),
                None => Err(NativeError::operation(
                    "takePixels: the readback has not finished (await Wgpu.wait first)",
                )),
            }
        })
    }

    pub fn configure(
        context: u32,
        configuration: JsonValue,
        width: u32,
        height: u32,
    ) -> Result<(), String> {
        guard(|| configure(context, configuration, width, height))
    }

    pub fn unconfigure(context: u32) {
        unconfigure(context);
    }

    pub fn current_texture(context: u32) -> Result<u32, String> {
        guard(|| current_texture(context))
    }

    pub fn present(context: u32) -> Result<(), String> {
        guard(|| present(context))
    }

    pub fn size(context: u32) -> Option<Vec<u32>> {
        size(context).map(|(w, h)| vec![w, h])
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use std::{
        sync::{Arc, Weak, mpsc},
        time::Duration,
    };

    use parking_lot::Mutex;

    use super::{
        DeliveryState, Frame, POOLED, Readback, STAGING_GRANULE, deliver, hide, return_pooled,
        show, staging, staging_bucket,
    };
    use crate::{api::device::DeviceEntry, pending, registry};

    fn device() -> (crate::registry::Id, DeviceEntry) {
        let adapter = crate::instance::request_adapter(&Default::default()).expect("an adapter");
        let (device, queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
                .expect("a device");
        let id = DeviceEntry::register(device, queue, Some(adapter));
        (id, DeviceEntry::get(id).expect("the device"))
    }

    fn pattern(entry: &DeviceEntry, side: u32) -> (wgpu::Texture, Vec<u8>) {
        let texture = entry.device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width: side,
                height: side,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let pixels: Vec<u8> = (0..side * side * 4).map(|i| (i * 7 % 251) as u8).collect();
        entry.queue.write_texture(
            texture.as_image_copy(),
            &pixels,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(side * 4),
                rows_per_image: None,
            },
            texture.size(),
        );
        (texture, pixels)
    }

    fn read(entry: &DeviceEntry, texture: &wgpu::Texture) -> (wgpu::Buffer, Vec<u8>) {
        let (readback, submitted) = Readback::copy(entry, texture, None).expect("a copy");
        let buffer = readback.buffer.clone();
        entry
            .device
            .poll(wgpu::PollType::Wait {
                submission_index: Some(submitted),
                timeout: None,
            })
            .expect("the copy");
        let mut pixels = Vec::new();
        readback.read_into(&mut pixels).expect("the pixels");
        (buffer, pixels)
    }

    #[test]
    fn staged_readbacks_come_in_buckets_and_the_pool_keeps_the_most_recent() {
        let (id, entry) = device();
        for side in [64u32, 96, 128, 160, 192, 224, 256] {
            let (texture, pixels) = pattern(&entry, side);
            let (buffer, read) = read(&entry, &texture);
            assert!(buffer.size().is_multiple_of(STAGING_GRANULE));
            assert_eq!(read, pixels);
            assert!(entry.staging.lock().len() <= POOLED);
        }
        let largest = entry.staging.lock().iter().map(wgpu::Buffer::size).max();
        let hit = staging(&entry, STAGING_GRANULE + 1);
        assert!(hit.size() > STAGING_GRANULE);
        assert!(Some(hit.size()) <= largest);
        registry::release(id);
    }

    #[test]
    fn a_resize_within_a_bucket_reuses_the_pooled_buffer() {
        let (id, entry) = device();
        let (small, small_pixels) = pattern(&entry, 64);
        let (first, read_small) = read(&entry, &small);
        let (large, large_pixels) = pattern(&entry, 96);
        let (second, read_large) = read(&entry, &large);
        assert_eq!(first, second);
        assert_eq!(read_small, small_pixels);
        assert_eq!(read_large, large_pixels);
        registry::release(id);
    }

    #[test]
    fn a_readback_reports_what_its_ticket_was_filled_with() {
        let (id, entry) = device();
        let (texture, _) = pattern(&entry, 8);
        let (ticket, slot) = pending::start(&entry.device);
        let (readback, _) = Readback::copy(&entry, &texture, Some(slot.clone())).expect("a copy");
        pending::fill(
            &slot,
            Err(crate::error::NativeError::operation("the GPU stalled")),
        );
        let shown = |o: Option<Result<(), crate::error::NativeError>>| format!("{o:?}");
        assert_eq!(shown(readback.outcome()), shown(pending::outcome(&slot)));
        assert!(std::sync::Arc::ptr_eq(&readback.done, &slot));
        pending::forget(ticket);
        drop(readback);
        registry::release(id);
    }

    #[test]
    fn a_delivered_frame_takes_no_ticket_and_wakes_the_pump() {
        let (id, entry) = device();
        let context = crate::api::canvas_context::WgpuCanvasContext::allocate_context_id();
        let (tx, rx) = mpsc::channel();
        show(
            context,
            std::sync::Arc::new(move |frame| {
                let _ = tx.send(frame);
            }),
            8,
            8,
        );
        let (texture, pixels) = pattern(&entry, 8);
        assert!(deliver(context, &entry, &texture, true).expect("a delivery"));
        assert_eq!(pending::count_for(&entry.device), 0);
        assert!(entry.submits.tracked());
        let frame = rx.recv_timeout(Duration::from_secs(5)).expect("the frame");
        assert!(frame.opaque);
        assert_eq!(frame.stride, wgpu::COPY_BYTES_PER_ROW_ALIGNMENT as usize);
        assert_eq!(frame.into_rgba8().expect("rgba8"), pixels);
        hide(context);
        registry::release(id);
    }

    #[test]
    fn delivery_state_keeps_latest_pending_frame_until_in_flight_finishes() {
        let mut state = DeliveryState::default();
        assert_eq!(state.enqueue(1), (Some((1, 1)), None));
        assert_eq!(state.enqueue(2), (None, None));
        assert_eq!(state.enqueue(3), (None, Some(2)));
        assert_eq!(state.finish(), Some((3, 3)));
        assert_eq!(state.finish(), None);
        assert_eq!(state.enqueue(4), (Some((4, 4)), None));
        assert_eq!(state.enqueue(5), (None, None));
        assert_eq!(state.clear(), Some(5));
        assert_eq!(state.finish(), None);
        assert_eq!(state.enqueue(6), (Some((6, 6)), None));
    }

    #[test]
    fn padded_frame_preserves_stride_and_into_rgba8_unpads_odd_width() {
        let (width, height) = (6_u32, 4_u32);
        let row = width as usize * 4;
        let stride = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT as usize;
        let mut expected_rgba = Vec::with_capacity(row * height as usize);
        let mut padded_bgra = vec![0xAA_u8; stride * height as usize];
        for y in 0..height as usize {
            for x in 0..width as usize {
                let r = (x * 37) as u8;
                let g = (y * 53) as u8;
                let b = ((x + y) * 19) as u8;
                let a = 255;
                expected_rgba.extend_from_slice(&[r, g, b, a]);
                let off = y * stride + x * 4;
                padded_bgra[off..off + 4].copy_from_slice(&[b, g, r, a]);
            }
        }
        let bgra = Frame {
            width,
            height,
            format: wgpu::TextureFormat::Bgra8Unorm,
            data: padded_bgra,
            stride,
            opaque: true,
        };
        assert_eq!(bgra.to_rgba8().expect("rgba8"), expected_rgba);
        assert_eq!(bgra.into_rgba8().expect("rgba8"), expected_rgba);

        let (id, entry) = device();
        let texture = entry.device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        entry.queue.write_texture(
            texture.as_image_copy(),
            &expected_rgba,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(row as u32),
                rows_per_image: None,
            },
            texture.size(),
        );
        let (readback, submitted) = Readback::copy(&entry, &texture, None).expect("a copy");
        entry
            .device
            .poll(wgpu::PollType::Wait {
                submission_index: Some(submitted),
                timeout: None,
            })
            .expect("the copy");
        let frame = readback.into_padded_frame(true).expect("padded frame");
        assert_eq!(frame.stride, stride);
        assert_eq!(frame.data.len(), stride * height as usize);
        assert!(frame.opaque);
        assert_eq!(frame.into_rgba8().expect("rgba8"), expected_rgba);
        registry::release(id);
    }

    #[test]
    fn staging_bucket_is_monotonic_aligned_and_tight_at_hd_and_4k() {
        let samples = [
            0_u64,
            1,
            STAGING_GRANULE - 1,
            STAGING_GRANULE,
            STAGING_GRANULE + 1,
            256 * 1024,
            512 * 1024 + 1,
            1024 * 1024,
            1024 * 1024 + 1,
            1920 * 1080 * 4,
            2560 * 1440 * 4,
            3840 * 2160 * 4,
        ];
        let mut prev = 0;
        for used in samples {
            let bucket = staging_bucket(used);
            assert!(bucket >= used);
            assert!(bucket >= prev);
            assert!(bucket.is_multiple_of(STAGING_GRANULE));
            prev = bucket;
        }
        for used in [1920_u64 * 1080 * 4, 3840_u64 * 2160 * 4] {
            let bucket = staging_bucket(used);
            assert!(bucket - used <= used / 4);
        }
    }

    #[test]
    fn staging_eviction_drops_lru_outside_lock_and_keeps_mru() {
        struct DropProbe {
            id: usize,
            pool: Weak<Mutex<Vec<DropProbe>>>,
            dropped: Arc<Mutex<Vec<(usize, bool)>>>,
        }

        impl Drop for DropProbe {
            fn drop(&mut self) {
                if let Some(pool) = self.pool.upgrade() {
                    let unlocked = pool.try_lock().is_some();
                    self.dropped.lock().push((self.id, unlocked));
                }
            }
        }

        let pool = Arc::new(Mutex::new(Vec::new()));
        let dropped = Arc::new(Mutex::new(Vec::new()));
        for id in 0..=POOLED {
            return_pooled(
                &pool,
                DropProbe {
                    id,
                    pool: Arc::downgrade(&pool),
                    dropped: Arc::clone(&dropped),
                },
            );
        }
        let ids: Vec<usize> = pool.lock().iter().map(|p| p.id).collect();
        assert_eq!(ids, (1..=POOLED).collect::<Vec<_>>());
        assert_eq!(*dropped.lock(), vec![(0, true)]);
    }

    #[test]
    fn repeated_current_texture_returns_the_same_id_without_allocating() {
        let (device_id, _) = device();
        let context = crate::api::canvas_context::WgpuCanvasContext::allocate_context_id();
        super::configure(
            context,
            serde_json::json!({
                "device": device_id,
                "format": "rgba8unorm",
                "viewFormats": ["rgba8unorm-srgb"],
            }),
            8,
            8,
        )
        .expect("configure");
        let first = super::current_texture(context).expect("first texture");
        let before = crate::alloc_count::allocations();
        let second = super::current_texture(context).expect("second texture");
        let allocated = crate::alloc_count::allocations() - before;
        assert_eq!(second, first);
        assert_eq!(allocated, 0);
        super::unconfigure(context);
        registry::release(first);
        registry::release(device_id);
    }

    #[test]
    fn slot_pool_caps_at_three_and_returns_each_slot_once() {
        use super::{Acquire, DMA_BUF_RING_SIZE, SlotPool};

        struct Probe {
            id: usize,
            pool: Arc<Mutex<Vec<(usize, bool)>>>,
            guard: Weak<Mutex<super::SlotPoolInner<Probe>>>,
        }

        impl Drop for Probe {
            fn drop(&mut self) {
                if let Some(inner) = self.guard.upgrade() {
                    let unlocked = inner.try_lock().is_some();
                    self.pool.lock().push((self.id, unlocked));
                }
            }
        }

        let dropped = Arc::new(Mutex::new(Vec::new()));
        let pool = SlotPool::new(DMA_BUF_RING_SIZE);
        let probe = |id| Probe {
            id,
            pool: Arc::clone(&dropped),
            guard: Arc::downgrade(&pool.inner),
        };

        let r0 = match pool.acquire_or_reserve() {
            Acquire::Reserved(r) => r,
            _ => panic!("expected reservation 0"),
        };
        assert_eq!(pool.allocated(), 1);
        drop(r0);
        assert_eq!(pool.allocated(), 0);

        let l0 = match pool.acquire_or_reserve() {
            Acquire::Reserved(r) => r.commit(probe(0)),
            _ => panic!("expected reservation 0"),
        };
        let l1 = match pool.acquire_or_reserve() {
            Acquire::Reserved(r) => r.commit(probe(1)),
            _ => panic!("expected reservation 1"),
        };
        let l2 = match pool.acquire_or_reserve() {
            Acquire::Reserved(r) => r.commit(probe(2)),
            _ => panic!("expected reservation 2"),
        };
        assert_eq!(pool.allocated(), 3);
        assert!(matches!(pool.acquire_or_reserve(), Acquire::Exhausted));

        drop(l1);
        assert_eq!(pool.idle_len(), 1);
        assert_eq!(pool.allocated(), 3);
        let reused = match pool.acquire_or_reserve() {
            Acquire::Reuse(lease) => lease,
            _ => panic!("expected reuse of slot 1"),
        };
        assert_eq!(reused.slot.as_ref().unwrap().id, 1);
        assert_eq!(pool.idle_len(), 0);

        reused.discard();
        assert_eq!(pool.allocated(), 2);
        assert_eq!(*dropped.lock(), vec![(1, true)]);

        let replacement = match pool.acquire_or_reserve() {
            Acquire::Reserved(r) => r.commit(probe(3)),
            _ => panic!("expected replacement reservation"),
        };
        assert_eq!(pool.allocated(), 3);
        drop(l0);
        drop(l2);
        drop(replacement);
        assert_eq!(pool.idle_len(), 3);
        pool.retire();
        assert_eq!(pool.allocated(), 0);
        assert_eq!(pool.idle_len(), 0);
    }

    #[test]
    fn slot_pool_retire_on_resize_drops_idle_and_frees_in_flight_on_drop() {
        use super::{Acquire, DMA_BUF_RING_SIZE, SlotPool};

        struct Probe {
            id: usize,
            dropped: Arc<Mutex<Vec<(usize, bool)>>>,
            guard: Weak<Mutex<super::SlotPoolInner<Probe>>>,
        }

        impl Drop for Probe {
            fn drop(&mut self) {
                if let Some(inner) = self.guard.upgrade() {
                    self.dropped
                        .lock()
                        .push((self.id, inner.try_lock().is_some()));
                }
            }
        }

        let dropped = Arc::new(Mutex::new(Vec::new()));
        let old_pool = SlotPool::new(DMA_BUF_RING_SIZE);
        let in_flight = match old_pool.acquire_or_reserve() {
            Acquire::Reserved(r) => r.commit(Probe {
                id: 1,
                dropped: Arc::clone(&dropped),
                guard: Arc::downgrade(&old_pool.inner),
            }),
            _ => panic!("expected reservation 1"),
        };
        let idle = match old_pool.acquire_or_reserve() {
            Acquire::Reserved(r) => r.commit(Probe {
                id: 2,
                dropped: Arc::clone(&dropped),
                guard: Arc::downgrade(&old_pool.inner),
            }),
            _ => panic!("expected reservation 2"),
        };
        drop(idle);
        assert_eq!(old_pool.idle_len(), 1);
        assert_eq!(old_pool.allocated(), 2);

        old_pool.retire();
        assert_eq!(old_pool.idle_len(), 0);
        assert_eq!(old_pool.allocated(), 1);
        assert_eq!(*dropped.lock(), vec![(2, true)]);
        assert!(matches!(old_pool.acquire_or_reserve(), Acquire::Exhausted));

        let new_pool = SlotPool::<usize>::new(DMA_BUF_RING_SIZE);
        assert_eq!(new_pool.allocated(), 0);
        drop(in_flight);
        assert_eq!(old_pool.allocated(), 0);
        assert_eq!(*dropped.lock(), vec![(2, true), (1, true)]);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn dmabuf_fallback_delivers_memory_frame_when_unsupported_or_disabled() {
        enum Presented {
            Memory(super::Frame),
            Dmabuf(super::DmabufDelivery),
        }

        let (id, entry) = device();
        let context = crate::api::canvas_context::WgpuCanvasContext::allocate_context_id();
        let (tx, rx) = mpsc::channel();
        let mem_tx = tx.clone();
        let dma_tx = tx;
        super::show_with_dmabuf(
            context,
            Arc::new(move |frame| {
                let _ = mem_tx.send(Presented::Memory(frame));
            }),
            Arc::new(move |delivery| {
                let _ = dma_tx.send(Presented::Dmabuf(delivery));
            }),
            Arc::from([]),
            8,
            8,
        );
        let (texture, pixels) = pattern(&entry, 8);
        assert!(deliver(context, &entry, &texture, true).expect("delivery with empty formats"));
        match rx
            .recv_timeout(Duration::from_secs(5))
            .expect("fallback frame")
        {
            Presented::Memory(frame) => assert_eq!(frame.into_rgba8().expect("rgba8"), pixels),
            Presented::Dmabuf(_) => panic!("expected MemoryTexture fallback for empty formats"),
        }

        let fourcc = crate::interop::linux::dmabuf_fourcc(wgpu::TextureFormat::Rgba8Unorm, true)
            .expect("fourcc");
        super::set_dmabuf_formats(
            context,
            Arc::from([(fourcc, crate::interop::linux::DRM_FORMAT_MOD_LINEAR)]),
        );
        assert!(deliver(context, &entry, &texture, true).expect("delivery with linear format"));
        match rx
            .recv_timeout(Duration::from_secs(5))
            .expect("linear delivery")
        {
            Presented::Dmabuf(delivery) => {
                assert_eq!(delivery.lease.slot.as_ref().unwrap().fourcc, fourcc);
                assert!(delivery.seq > 0);
                drop(delivery.lease);
                super::fallback_dmabuf(context, delivery.seq, delivery.fallback);
                match rx
                    .recv_timeout(Duration::from_secs(5))
                    .expect("redelivered fallback frame")
                {
                    Presented::Memory(frame) => {
                        assert_eq!(frame.into_rgba8().expect("rgba8"), pixels);
                    }
                    Presented::Dmabuf(_) => panic!("expected MemoryTexture redelivery"),
                }
            }
            Presented::Memory(frame) => assert_eq!(frame.into_rgba8().expect("rgba8"), pixels),
        }

        super::disable_dmabuf(context);
        assert!(deliver(context, &entry, &texture, true).expect("delivery after disable"));
        match rx
            .recv_timeout(Duration::from_secs(5))
            .expect("disabled fallback frame")
        {
            Presented::Memory(frame) => assert_eq!(frame.into_rgba8().expect("rgba8"), pixels),
            Presented::Dmabuf(_) => panic!("expected MemoryTexture fallback after disable"),
        }

        hide(context);
        registry::release(id);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn dmabuf_fallback_redelivers_single_latest_frame_and_skips_stale_frames() {
        enum Presented {
            Memory(super::Frame),
            Dmabuf,
        }

        let (id, entry) = device();
        let context = crate::api::canvas_context::WgpuCanvasContext::allocate_context_id();
        let (tx, rx) = mpsc::channel();
        let mem_tx = tx.clone();
        let dma_tx = tx;
        let fourcc = crate::interop::linux::dmabuf_fourcc(wgpu::TextureFormat::Rgba8Unorm, true)
            .expect("fourcc");
        super::show_with_dmabuf(
            context,
            Arc::new(move |frame| {
                let _ = mem_tx.send(Presented::Memory(frame));
            }),
            Arc::new(move |_| {
                let _ = dma_tx.send(Presented::Dmabuf);
            }),
            Arc::from([(fourcc, crate::interop::linux::DRM_FORMAT_MOD_LINEAR)]),
            8,
            8,
        );
        let (texture, pixels) = pattern(&entry, 8);
        let shown = super::state()
            .shown
            .get(&context)
            .cloned()
            .expect("shown entry");
        let (first, _) = shown.delivery.lock().enqueue(super::PendingFrame {
            device: entry.clone(),
            texture: texture.clone(),
            opaque: true,
        });
        let (seq, frame) = first.expect("first frame");
        assert!(shown.delivery.lock().finish().is_none());

        super::fallback_dmabuf(context, seq, frame);
        match rx
            .recv_timeout(Duration::from_secs(5))
            .expect("redelivered memory frame")
        {
            Presented::Memory(frame) => assert_eq!(frame.into_rgba8().expect("rgba8"), pixels),
            Presented::Dmabuf => panic!("expected MemoryTexture redelivery after DMA-BUF failure"),
        }

        let (stale_first, _) = shown.delivery.lock().enqueue(super::PendingFrame {
            device: entry.clone(),
            texture: texture.clone(),
            opaque: true,
        });
        let (stale_seq, stale_frame) = stale_first.expect("stale frame");
        assert!(shown.delivery.lock().finish().is_none());
        let (newer, _) = shown.delivery.lock().enqueue(super::PendingFrame {
            device: entry.clone(),
            texture: texture.clone(),
            opaque: true,
        });
        assert!(newer.is_some());
        super::fallback_dmabuf(context, stale_seq, stale_frame);
        assert!(rx.recv_timeout(Duration::from_millis(100)).is_err());
        assert!(shown.delivery.lock().finish().is_none());

        assert!(deliver(context, &entry, &texture, true).expect("post-fallback delivery"));
        match rx
            .recv_timeout(Duration::from_secs(5))
            .expect("subsequent memory frame")
        {
            Presented::Memory(frame) => assert_eq!(frame.into_rgba8().expect("rgba8"), pixels),
            Presented::Dmabuf => panic!("expected DMA-BUF to remain disabled after fallback"),
        }

        hide(context);
        registry::release(id);
    }
}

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
    convert::parse,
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
    pub opaque: bool,
}

impl Frame {
    pub fn to_rgba8(&self) -> Option<Vec<u8>> {
        self.clone().into_rgba8()
    }

    pub fn into_rgba8(self) -> Option<Vec<u8>> {
        use wgpu::TextureFormat as F;
        match self.format {
            F::Rgba8Unorm | F::Rgba8UnormSrgb => Some(self.data),
            F::Bgra8Unorm | F::Bgra8UnormSrgb => {
                let mut data = self.data;
                swap_red_blue(&mut data);
                Some(data)
            }
            _ => None,
        }
    }
}

pub type Presenter = Arc<dyn Fn(Frame) + Send + Sync>;

#[derive(Clone)]
struct Shown {
    presenter: Presenter,
    width: u32,
    height: u32,
    in_flight: Arc<Mutex<bool>>,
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
            in_flight: Arc::default(),
        },
    );
}

pub fn resize(context_id: u32, width: u32, height: u32) {
    if let Some(shown) = state().shown.get_mut(&context_id) {
        shown.width = width;
        shown.height = height;
    }
}

pub fn hide(context_id: u32) {
    let shown = state().shown.remove(&context_id);
    drop(shown);
}

pub fn shown_size(context_id: u32) -> Option<(u32, u32)> {
    state().shown.get(&context_id).map(|s| (s.width, s.height))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Configuration {
    device: Id,
    format: wgpu::TextureFormat,
    #[serde(default = "render_attachment")]
    usage: u32,
    #[serde(default)]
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
    {
        let mut busy = shown.in_flight.lock();
        if *busy {
            return Ok(true);
        }
        *busy = true;
    }
    let readback = match Readback::copy(device, texture, None) {
        Ok((readback, _)) => readback,
        Err(e) => {
            *shown.in_flight.lock() = false;
            return Err(e);
        }
    };
    let Shown {
        presenter,
        in_flight,
        ..
    } = shown;
    let done = Arc::clone(&readback.done);
    pump::watch(&device.device, &done);
    pending::then(
        &done,
        Box::new(move |outcome| {
            let present = move || {
                let frame = outcome
                    .and_then(|()| readback.unpad())
                    .map(|f| Frame { opaque, ..f });
                *in_flight.lock() = false;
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
    Ok(true)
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
            size: used.next_multiple_of(STAGING_GRANULE),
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
        let mut data = Vec::new();
        let (width, height, format) = self.read_into(&mut data)?;
        Ok(Frame {
            width,
            height,
            format,
            data,
            opaque: false,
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
        let mut pool = self.pool.lock();
        if pool.len() >= POOLED {
            pool.remove(0);
        }
        pool.push(self.buffer);
        drop(pool);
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
    Ok(Frame {
        width,
        height,
        format,
        data,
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
    use std::{sync::mpsc, time::Duration};

    use super::{POOLED, Readback, STAGING_GRANULE, deliver, hide, show, staging};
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
        assert_eq!(frame.data, pixels);
        assert!(frame.opaque);
        hide(context);
        registry::release(id);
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
}

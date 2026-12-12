use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, MutexGuard},
};

use nsh_core::{JsonValue, prelude::*};
use serde::Deserialize;

use crate::{
    api::{
        device::DeviceEntry,
        texture::{TextureEntry, WgpuTexture, spec_format, spec_usage},
    },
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
                for pixel in data.as_chunks_mut::<4>().0 {
                    pixel.swap(0, 2);
                }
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
    targets: BTreeMap<u32, Target>,
    shown: BTreeMap<u32, Shown>,
}

static STATE: Mutex<State> = Mutex::new(State {
    targets: BTreeMap::new(),
    shown: BTreeMap::new(),
});

fn state() -> MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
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
    let mut target = state().targets.get(&context_id).cloned().ok_or_else(|| {
        NativeError::new(
            crate::error::ErrorName::InvalidStateError,
            "getCurrentTexture: the context is not configured",
        )
    })?;
    if let Some((w, h)) = shown_size(context_id)
        && (w.max(1), h.max(1)) != (target.width, target.height)
    {
        target.width = w.max(1);
        target.height = h.max(1);
        target.current = None;
    }
    if let Some((id, _)) = &target.current {
        return Ok(*id);
    }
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
    let texture = registry::get::<TextureEntry>(id)?.texture;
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
    let (texture, target) = {
        let mut state = state();
        let Some(target) = state.targets.get_mut(&context_id) else {
            return Ok(());
        };
        let Some((id, texture)) = target.current.take() else {
            return Ok(());
        };
        target.presented = Some((id, texture.clone()));
        (texture, target.clone())
    };
    let device = DeviceEntry::get(target.device)?;
    deliver(context_id, &device, &texture, target.opaque)?;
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
        let mut busy = shown.in_flight.lock().unwrap_or_else(|e| e.into_inner());
        if *busy {
            return Ok(true);
        }
        *busy = true;
    }
    let (readback, ticket) = match Readback::start(device, texture) {
        Ok(started) => started,
        Err(e) => {
            *shown.in_flight.lock().unwrap_or_else(|e| e.into_inner()) = false;
            return Err(e);
        }
    };
    let Shown {
        presenter,
        in_flight,
        ..
    } = shown;
    let poll = device.device.clone();
    let run = move || {
        let frame = readback.finish(&poll).map(|f| Frame { opaque, ..f });
        pending::forget(ticket);
        *in_flight.lock().unwrap_or_else(|e| e.into_inner()) = false;
        if let Ok(frame) = frame {
            presenter(frame);
        }
    };
    #[cfg(not(target_arch = "wasm32"))]
    worker::run(Box::new(run));
    #[cfg(target_arch = "wasm32")]
    run();
    Ok(true)
}

#[cfg(not(target_arch = "wasm32"))]
mod worker {
    use std::sync::{Mutex, mpsc};

    pub(super) type Job = Box<dyn FnOnce() + Send>;

    static WORKER: Mutex<Option<mpsc::Sender<Job>>> = Mutex::new(None);

    pub(super) fn run(job: Job) {
        let mut worker = WORKER.lock().unwrap_or_else(|e| e.into_inner());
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

type Staging = Arc<Mutex<Vec<wgpu::Buffer>>>;

fn staging(device: &DeviceEntry, size: u64) -> wgpu::Buffer {
    let pooled = {
        let mut pool = device.staging.lock().unwrap_or_else(|e| e.into_inner());
        pool.iter()
            .position(|b| b.size() == size)
            .map(|i| pool.remove(i))
    };
    pooled.unwrap_or_else(|| {
        device.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("nsh-webgpu readback"),
            size,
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
        let buffer = staging(device, u64::from(padded_row) * u64::from(height));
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
        let done = pending::Slot::default();
        let filled = Arc::clone(&done);
        buffer.map_async(wgpu::MapMode::Read, .., move |result| {
            let outcome = result.map_err(|e| NativeError::operation(format!("readback: {e}")));
            if let Some(ticket) = ticket {
                pending::fill(&ticket, outcome.clone());
            }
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
            .slice(..)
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
        let mut pool = self.pool.lock().unwrap_or_else(|e| e.into_inner());
        if pool.len() >= POOLED {
            pool.remove(0);
        }
        pool.push(self.buffer);
        drop(pool);
        read.map(|()| (self.width, self.height, self.format))
    }
}

static READBACKS: Mutex<BTreeMap<Id, Readback>> = Mutex::new(BTreeMap::new());

fn readbacks() -> MutexGuard<'static, BTreeMap<Id, Readback>> {
    READBACKS.lock().unwrap_or_else(|e| e.into_inner())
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
    use super::{POOLED, Readback, staging};
    use crate::{api::device::DeviceEntry, registry};

    #[test]
    fn the_staging_pool_keeps_the_most_recent_sizes() {
        let adapter = crate::instance::request_adapter(&Default::default()).expect("an adapter");
        let (device, queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
                .expect("a device");
        let id = DeviceEntry::register(device, queue, Some(adapter));
        let entry = DeviceEntry::get(id).expect("the device");
        let sizes = [64u32, 96, 128, 160, 192, 224];
        let mut buffer_sizes = Vec::new();
        let mut pixels = Vec::new();
        for side in sizes {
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
                usage: wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            let (readback, submitted) = Readback::copy(&entry, &texture, None).expect("a copy");
            buffer_sizes.push(readback.buffer.size());
            entry
                .device
                .poll(wgpu::PollType::Wait {
                    submission_index: Some(submitted),
                    timeout: None,
                })
                .expect("the copy");
            let (w, h, _) = readback.read_into(&mut pixels).expect("the pixels");
            assert_eq!(pixels.len(), (w * h * 4) as usize);
            assert!(entry.staging.lock().unwrap().len() <= POOLED);
        }
        let pooled: Vec<u64> = entry
            .staging
            .lock()
            .unwrap()
            .iter()
            .map(wgpu::Buffer::size)
            .collect();
        assert_eq!(pooled, buffer_sizes[sizes.len() - POOLED..]);
        let hit = staging(&entry, buffer_sizes[sizes.len() - 2]);
        assert_eq!(hit.size(), buffer_sizes[sizes.len() - 2]);
        assert_eq!(entry.staging.lock().unwrap().len(), POOLED - 1);
        registry::release(id);
    }
}

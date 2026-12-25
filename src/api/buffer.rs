use std::{
    ops::Deref,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use nsh_core::{JsonValue, prelude::*};
use parking_lot::Mutex;
use serde::Deserialize;

use crate::{
    api::device::{DeviceEntry, TrackedBytes, TrackedKind},
    bytes::Bytes,
    convert::parse,
    error::{GpuErrorKind, NativeError, guard},
    pending::{self, Slot},
    registry::{self, Id},
};

const SPEC_USAGE: u32 = 0x3ff;
const MAP_READ: u32 = 1;
const MAP_WRITE: u32 = 2;

#[derive(Debug, Clone)]
pub(crate) enum MapState {
    Unmapped,
    Pending(Slot),
    Mapped { offset: u64, size: u64, write: bool },
}

pub struct BufferInner {
    pub buffer: wgpu::Buffer,
    pub device: Id,
    pub(crate) map: Arc<Mutex<MapState>>,
    copy: Option<Mutex<Option<wgpu::Buffer>>>,
    written: Option<Mutex<Vec<u8>>>,
    destroyed: AtomicBool,
    tracked: Option<Arc<TrackedBytes>>,
}

#[derive(Clone)]
pub struct BufferEntry(Arc<BufferInner>);

impl Deref for BufferEntry {
    type Target = BufferInner;

    fn deref(&self) -> &BufferInner {
        &self.0
    }
}

fn reads_copies(device: &DeviceEntry, usage: wgpu::BufferUsages, mapped: bool) -> bool {
    cfg!(target_os = "android")
        && !mapped
        && usage == wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST
        && device
            .adapter
            .as_ref()
            .is_some_and(|a| a.get_info().backend == wgpu::Backend::Gl)
}

pub fn wgpu_device(device: u32) -> Option<(wgpu::Device, wgpu::Queue)> {
    DeviceEntry::get(device)
        .ok()
        .map(|d| (d.device.clone(), d.queue.clone()))
}

impl BufferEntry {
    pub fn lookup(id: u32) -> Option<Self> {
        registry::get::<BufferEntry>(id).ok()
    }

    fn map_state(&self) -> MapState {
        self.map.lock().clone()
    }

    fn set_map_state(&self, state: MapState) {
        *self.map.lock() = state;
    }

    fn to_map(&self, device: &DeviceEntry, offset: u64, size: u64) -> wgpu::Buffer {
        let Some(copy) = &self.copy else {
            return self.buffer.clone();
        };
        let fresh = device.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("readback copy"),
            size: self.buffer.size(),
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        if size > 0 {
            let mut encoder = device.device.create_command_encoder(&Default::default());
            encoder.copy_buffer_to_buffer(&self.buffer, offset, &fresh, offset, size);
            device.queue.submit([encoder.finish()]);
        }
        *copy.lock() = Some(fresh.clone());
        fresh
    }

    fn mapped(&self) -> wgpu::Buffer {
        self.copy
            .as_ref()
            .and_then(|c| c.lock().clone())
            .unwrap_or_else(|| self.buffer.clone())
    }

    fn written_bytes(&self, offset: u64, size: u64) -> Vec<u8> {
        let mut out = vec![0; size as usize];
        if let Some(written) = &self.written {
            let written = written.lock();
            let start = (offset as usize).min(written.len());
            let end = (offset as usize + out.len()).min(written.len());
            out[..end - start].copy_from_slice(&written[start..end]);
        }
        out
    }

    fn remember_written(&self, offset: u64, bytes: &[u8]) {
        let Some(written) = &self.written else {
            return;
        };
        let mut written = written.lock();
        let end = offset as usize + bytes.len();
        if written.len() < end {
            written.resize(end, 0);
        }
        written[offset as usize..end].copy_from_slice(bytes);
    }

    fn end_map(&self) {
        let copy = self.copy.as_ref().and_then(|c| c.lock().take());
        match copy {
            Some(copy) => copy.unmap(),
            None => self.buffer.unmap(),
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BufferDescriptor {
    #[serde(default)]
    label: String,
    size: u64,
    usage: u32,
    #[serde(default)]
    mapped_at_creation: bool,
}

fn mapped_range(
    entry: &BufferEntry,
    offset: u64,
    size: Option<u64>,
) -> Result<(u64, u64, bool), NativeError> {
    let MapState::Mapped {
        offset: start,
        size: len,
        write,
    } = entry.map_state()
    else {
        return Err(NativeError::operation(
            "getMappedRange: the buffer is not mapped",
        ));
    };
    let size = size.unwrap_or_else(|| (start + len).saturating_sub(offset));
    if !offset.is_multiple_of(8) || !size.is_multiple_of(4) {
        return Err(NativeError::operation(format!(
            "getMappedRange: offset {offset} must be a multiple of 8 and size {size} of 4"
        )));
    }
    let end = offset.checked_add(size);
    if offset < start || end.is_none_or(|end| end > start + len) {
        return Err(NativeError::operation(format!(
            "getMappedRange: [{offset}, {offset} + {size}) is outside the mapped range [{start}, {})",
            start + len
        )));
    }
    Ok((offset, size, write))
}

fn create_buffer(entry: &DeviceEntry, desc: BufferDescriptor) -> Result<u32, NativeError> {
    let device = entry.id;
    if desc.mapped_at_creation && !desc.size.is_multiple_of(4) {
        return Err(NativeError::new(
            crate::error::ErrorName::RangeError,
            format!(
                "createBuffer: mappedAtCreation needs a size that is a multiple of 4, not {}",
                desc.size
            ),
        ));
    }
    let usage = if desc.usage & !SPEC_USAGE != 0 {
        entry.report(
            GpuErrorKind::Validation,
            format!(
                "createBuffer: usage 0x{:x} has bits WebGPU does not define",
                desc.usage
            ),
        );
        wgpu::BufferUsages::empty()
    } else {
        wgpu::BufferUsages::from_bits_truncate(desc.usage)
    };
    let copied = reads_copies(entry, usage, desc.mapped_at_creation);
    let buffer = entry.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(desc.label.as_str()).filter(|l| !l.is_empty()),
        size: desc.size,
        usage: if copied {
            wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::COPY_DST
        } else {
            usage
        },
        mapped_at_creation: desc.mapped_at_creation,
    });
    let map = if desc.mapped_at_creation {
        MapState::Mapped {
            offset: 0,
            size: desc.size,
            write: true,
        }
    } else {
        MapState::Unmapped
    };
    let tracked = TrackedBytes::new(Arc::clone(&entry.memory), TrackedKind::Buffer, desc.size);
    Ok(registry::insert(BufferEntry(Arc::new(BufferInner {
        buffer,
        device,
        map: Arc::new(Mutex::new(map)),
        copy: copied.then(Mutex::default),
        written: usage
            .contains(wgpu::BufferUsages::MAP_WRITE)
            .then(Mutex::default),
        destroyed: AtomicBool::new(false),
        tracked,
    }))))
}

#[module]
pub struct WgpuBuffer;

#[module]
impl WgpuBuffer {
    pub fn create(device: u32, descriptor: JsonValue) -> Result<u32, String> {
        guard(|| {
            let entry = DeviceEntry::get(device)?;
            let desc: BufferDescriptor = parse("GPUBufferDescriptor", descriptor)?;
            create_buffer(&entry, desc)
        })
    }

    pub fn create_plain(
        device: u32,
        size: f64,
        usage: u32,
        mapped_at_creation: bool,
        label: Option<String>,
    ) -> Result<u32, String> {
        guard(|| {
            let entry = DeviceEntry::get(device)?;
            let desc = BufferDescriptor {
                label: label.unwrap_or_default(),
                size: size as u64,
                usage,
                mapped_at_creation,
            };
            create_buffer(&entry, desc)
        })
    }

    pub fn map_async(
        buffer: u32,
        mode: u32,
        offset: Option<f64>,
        size: Option<f64>,
    ) -> Result<u32, String> {
        guard(|| {
            let entry = registry::get::<BufferEntry>(buffer)?;
            let device = DeviceEntry::get(entry.device)?;
            let offset = offset.unwrap_or(0.0) as u64;
            let total = entry.buffer.size();
            let size = size.map_or_else(|| total.saturating_sub(offset), |s| s as u64);
            let fail = |message: String| {
                device.report(GpuErrorKind::Validation, message.clone());
                Ok(pending::settled(
                    &device.device,
                    Err(NativeError::operation(message)),
                ))
            };
            if !matches!(entry.map_state(), MapState::Unmapped) {
                return Ok(pending::settled(
                    &device.device,
                    Err(NativeError::operation(
                        "mapAsync: the buffer is already mapped or mapping",
                    )),
                ));
            }
            if entry.copy.is_some() && entry.destroyed.load(Ordering::Relaxed) {
                return fail("mapAsync: the buffer was destroyed".into());
            }
            let usage = entry.buffer.usage();
            let wgpu_mode = match mode {
                MAP_READ
                    if entry.copy.is_some() || usage.contains(wgpu::BufferUsages::MAP_READ) =>
                {
                    wgpu::MapMode::Read
                }
                MAP_WRITE if usage.contains(wgpu::BufferUsages::MAP_WRITE) => wgpu::MapMode::Write,
                _ => {
                    return fail(format!(
                        "mapAsync: mode {mode} does not match the buffer's usage 0x{:x}",
                        usage.bits()
                    ));
                }
            };
            if !offset.is_multiple_of(8)
                || !size.is_multiple_of(4)
                || offset.checked_add(size).is_none_or(|end| end > total)
            {
                return fail(format!(
                    "mapAsync: [{offset}, {offset} + {size}) must start at a multiple of 8, have a size that is a multiple of 4 and fit in {total} bytes"
                ));
            }
            device.queue.submit([]);
            let (ticket, slot) = pending::start(&device.device);
            entry.set_map_state(MapState::Pending(Arc::clone(&slot)));
            let map = Arc::clone(&entry.map);
            let write = wgpu_mode == wgpu::MapMode::Write;
            entry.to_map(&device, offset, size).map_async(
                wgpu_mode,
                offset..offset + size,
                move |result| {
                    let mut state = map.lock();
                    if matches!(&*state, MapState::Pending(s) if Arc::ptr_eq(s, &slot)) {
                        match result {
                            Ok(()) => {
                                *state = MapState::Mapped {
                                    offset,
                                    size,
                                    write,
                                };
                                pending::fill(&slot, Ok(()));
                            }
                            Err(e) => {
                                *state = MapState::Unmapped;
                                pending::fill(
                                    &slot,
                                    Err(NativeError::operation(format!("mapAsync: {e}"))),
                                );
                            }
                        }
                    }
                },
            );
            Ok(ticket)
        })
    }

    pub fn get_mapped_range(
        buffer: u32,
        offset: Option<f64>,
        size: Option<f64>,
    ) -> Result<Vec<u8>, String> {
        guard(|| {
            let entry = registry::get::<BufferEntry>(buffer)?;
            let (offset, size, write) =
                mapped_range(&entry, offset.unwrap_or(0.0) as u64, size.map(|s| s as u64))?;
            if size == 0 {
                return Ok(Vec::new());
            }
            // why: wgpu 30 write mappings are write-only, and WebGPU lets only mapped writes change a MAP_WRITE buffer.
            if write {
                return Ok(entry.written_bytes(offset, size));
            }
            let mapped = entry.mapped();
            let view = mapped
                .slice(offset..offset + size)
                .get_mapped_range()
                .map_err(|e| NativeError::operation(format!("getMappedRange: {e}")))?;
            Ok(view.to_vec())
        })
    }

    pub fn write_mapped(buffer: u32, offset: f64, bytes: Bytes) -> Result<(), String> {
        guard(|| {
            let entry = registry::get::<BufferEntry>(buffer)?;
            let offset = offset as u64;
            let (offset, size, write) = mapped_range(&entry, offset, Some(bytes.0.len() as u64))?;
            if !write {
                return Err(NativeError::operation("the buffer is mapped for reading"));
            }
            if size > 0 {
                entry
                    .buffer
                    .slice(offset..offset + size)
                    .get_mapped_range_mut()
                    .map_err(|e| NativeError::operation(format!("writeMapped: {e}")))?
                    .copy_from_slice(&bytes.0);
                entry.remember_written(offset, &bytes.0);
            }
            Ok(())
        })
    }

    pub fn unmap(buffer: u32) -> Result<(), String> {
        guard(|| {
            let entry = registry::get::<BufferEntry>(buffer)?;
            match entry.map_state() {
                MapState::Unmapped => {}
                MapState::Pending(slot) => {
                    entry.set_map_state(MapState::Unmapped);
                    pending::fill(
                        &slot,
                        Err(NativeError::new(
                            crate::error::ErrorName::AbortError,
                            "mapAsync: the buffer was unmapped before the mapping finished",
                        )),
                    );
                    entry.end_map();
                }
                MapState::Mapped { .. } => {
                    entry.set_map_state(MapState::Unmapped);
                    entry.end_map();
                }
            }
            Ok(())
        })
    }

    pub fn map_state(buffer: u32) -> Result<String, String> {
        guard(|| {
            Ok(match registry::get::<BufferEntry>(buffer)?.map_state() {
                MapState::Unmapped => "unmapped",
                MapState::Pending(_) => "pending",
                MapState::Mapped { .. } => "mapped",
            }
            .into())
        })
    }

    pub fn destroy(buffer: u32) -> Result<(), String> {
        Self::unmap(buffer)?;
        guard(|| {
            let entry = registry::get::<BufferEntry>(buffer)?;
            entry.destroyed.store(true, Ordering::Relaxed);
            entry.buffer.destroy();
            if let Some(tracked) = &entry.tracked {
                tracked.release();
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::api::{gpu::Wgpu, queue::WgpuQueue};

    #[test]
    fn a_buffer_entry_clones_one_reference() {
        assert_eq!(size_of::<BufferEntry>(), size_of::<usize>());
    }

    #[test]
    fn a_buffer_read_through_copies_reads_what_it_holds() {
        let adapter = crate::instance::request_adapter(&Default::default()).expect("an adapter");
        let (device, queue) =
            pollster::block_on(adapter.request_device(&Default::default())).expect("a device");
        let device = DeviceEntry::register(device, queue, None);
        let plain = WgpuBuffer::create(device, json!({ "size": 16, "usage": 0x0c })).unwrap();
        let plain = registry::get::<BufferEntry>(plain).unwrap();
        let buffer = registry::insert(BufferEntry(Arc::new(BufferInner {
            buffer: plain.buffer.clone(),
            device: plain.device,
            map: Arc::new(Mutex::new(MapState::Unmapped)),
            copy: Some(Mutex::default()),
            written: None,
            destroyed: AtomicBool::new(false),
            tracked: None,
        })));
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("a runtime");
        let wait = |ticket| runtime.block_on(Wgpu::wait(ticket));
        for value in 1..=3u8 {
            WgpuQueue::write_buffer(device, buffer, 0.0, Bytes(vec![value; 16])).unwrap();
            wait(WgpuBuffer::map_async(buffer, MAP_READ, None, None).unwrap()).unwrap();
            assert_eq!(WgpuBuffer::map_state(buffer).unwrap(), "mapped");
            let bytes = WgpuBuffer::get_mapped_range(buffer, Some(8.0), Some(4.0)).unwrap();
            assert_eq!(bytes, [value; 4]);
            WgpuBuffer::unmap(buffer).unwrap();
            assert_eq!(WgpuBuffer::map_state(buffer).unwrap(), "unmapped");
            WgpuBuffer::get_mapped_range(buffer, None, None).unwrap_err();
        }
        wait(WgpuBuffer::map_async(buffer, MAP_READ, Some(8.0), Some(8.0)).unwrap()).unwrap();
        assert_eq!(
            WgpuBuffer::get_mapped_range(buffer, Some(8.0), None).unwrap(),
            [3; 8]
        );
        WgpuBuffer::unmap(buffer).unwrap();
        let ticket = WgpuBuffer::map_async(buffer, MAP_READ, None, None).unwrap();
        WgpuBuffer::unmap(buffer).unwrap();
        assert!(wait(ticket).unwrap_err().contains("AbortError"));
        WgpuBuffer::destroy(buffer).unwrap();
        let ticket = WgpuBuffer::map_async(buffer, MAP_READ, None, None).unwrap();
        assert!(wait(ticket).unwrap_err().contains("OperationError"));
    }
}

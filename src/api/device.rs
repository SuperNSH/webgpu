use std::{
    cell::RefCell,
    ops::Deref,
    sync::{Arc, OnceLock},
};

use nsh_core::{JsonValue, prelude::*};
use parking_lot::{Mutex, MutexGuard};
use rustc_hash::{FxBuildHasher, FxHashMap};
use serde_json::json;

use crate::{
    api::{features, limits},
    error::{ErrorSink, GpuError, GpuErrorKind, guard},
    pump,
    registry::{self, Id},
};

pub(crate) type LostInfo = (String, String);

pub struct DeviceInner {
    pub id: Id,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub(crate) errors: Arc<ErrorSink>,
    pub(crate) lost: Arc<Mutex<Option<LostInfo>>>,
    pub(crate) adapter: Option<wgpu::Adapter>,
    pub(crate) staging: Arc<Mutex<Vec<wgpu::Buffer>>>,
    empty_vertex: OnceLock<wgpu::Buffer>,
    pub(crate) submits: Arc<pump::Submits>,
}

#[derive(Clone)]
pub struct DeviceEntry(Arc<DeviceInner>);

impl Deref for DeviceEntry {
    type Target = DeviceInner;

    fn deref(&self) -> &DeviceInner {
        &self.0
    }
}

static RETIRED: Mutex<FxHashMap<Id, DeviceEntry>> =
    Mutex::new(FxHashMap::with_hasher(FxBuildHasher));

fn retired() -> MutexGuard<'static, FxHashMap<Id, DeviceEntry>> {
    RETIRED.lock()
}

thread_local! {
    #[allow(clippy::missing_const_for_thread_local)]
    static LOST: RefCell<FxHashMap<Id, Callback<(String, String)>>> =
        const { RefCell::new(FxHashMap::with_hasher(FxBuildHasher)) };
}

impl DeviceEntry {
    pub(crate) fn register(
        device: wgpu::Device,
        queue: wgpu::Queue,
        adapter: Option<wgpu::Adapter>,
    ) -> Id {
        Self::register_with(device, queue, adapter, true)
    }

    pub(crate) fn register_with(
        device: wgpu::Device,
        queue: wgpu::Queue,
        adapter: Option<wgpu::Adapter>,
        install_callbacks: bool,
    ) -> Id {
        registry::insert_with(|id| {
            let errors = ErrorSink::new(id);
            let lost: Arc<Mutex<Option<LostInfo>>> = Arc::default();
            if install_callbacks {
                errors.install(&device);
                Self::forward_lost(&device, id, Arc::clone(&lost));
            }
            DeviceEntry(Arc::new(DeviceInner {
                id,
                device,
                queue,
                errors,
                lost,
                adapter,
                staging: Arc::default(),
                empty_vertex: OnceLock::new(),
                submits: Arc::default(),
            }))
        })
    }

    fn forward_lost(device: &wgpu::Device, id: Id, lost_slot: Arc<Mutex<Option<LostInfo>>>) {
        device.set_device_lost_callback(move |reason, message| {
            let reason = match reason {
                wgpu::DeviceLostReason::Destroyed => "destroyed",
                _ => "unknown",
            };
            let info = (reason.to_owned(), message);
            lost_slot.lock().get_or_insert(info.clone());
            let _ = LOST.try_with(|l| {
                if let Some(listener) = l.borrow_mut().remove(&id) {
                    listener.post(info);
                }
            });
        });
    }

    pub fn get(id: Id) -> Result<DeviceEntry, crate::error::NativeError> {
        registry::get::<DeviceEntry>(id).or_else(|e| retired().get(&id).cloned().ok_or(e))
    }

    pub(crate) fn every_device() -> Vec<wgpu::Device> {
        let mut devices: Vec<wgpu::Device> = retired().values().map(|d| d.device.clone()).collect();
        let live = registry::find::<DeviceEntry, _>(|d| Some(d.device.clone()));
        devices.extend(live.into_iter().map(|(_, device)| device));
        devices
    }

    pub(crate) fn empty_vertex_buffer(&self) -> wgpu::Buffer {
        self.empty_vertex
            .get_or_init(|| {
                self.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("nsh-webgpu: empty vertex buffer range"),
                    size: 4,
                    usage: wgpu::BufferUsages::VERTEX,
                    mapped_at_creation: false,
                })
            })
            .clone()
    }

    pub(crate) fn report(&self, kind: GpuErrorKind, message: impl Into<String>) {
        self.errors.report(GpuError {
            kind,
            message: message.into(),
        });
    }
}

#[module]
pub struct WgpuDevice;

#[module]
impl WgpuDevice {
    pub fn features(device: u32) -> Result<Vec<String>, String> {
        guard(|| Ok(features::names(DeviceEntry::get(device)?.device.features())))
    }

    pub fn limits(device: u32) -> Result<JsonValue, String> {
        guard(|| {
            Ok(json!(limits::to_map(
                &DeviceEntry::get(device)?.device.limits()
            )))
        })
    }

    pub fn push_error_scope(device: u32, filter: String) -> Result<(), String> {
        guard(|| {
            let kind = GpuErrorKind::parse(&filter)?;
            DeviceEntry::get(device)?.errors.push(kind);
            Ok(())
        })
    }

    pub fn pop_error_scope(device: u32) -> Result<JsonValue, String> {
        guard(|| {
            Ok(match DeviceEntry::get(device)?.errors.pop()? {
                Some(e) => json!({ "kind": e.kind.as_str(), "message": e.message }),
                None => JsonValue::Null,
            })
        })
    }

    pub fn on_uncaptured_error(
        device: u32,
        #[args(kind, message)] listener: Callback<(String, String)>,
    ) {
        ErrorSink::listen(device, listener);
    }

    pub fn take_uncaptured_errors(device: u32) -> Result<Vec<JsonValue>, String> {
        guard(|| {
            Ok(DeviceEntry::get(device)?
                .errors
                .take_pending()
                .into_iter()
                .map(|e| json!({ "kind": e.kind.as_str(), "message": e.message }))
                .collect())
        })
    }

    pub fn on_lost(device: u32, #[args(reason, message)] listener: Callback<(String, String)>) {
        LOST.with(|l| l.borrow_mut().insert(device, listener));
    }

    pub fn lost_info(device: u32) -> Result<JsonValue, String> {
        guard(|| {
            let entry = DeviceEntry::get(device)?;
            let lost = entry.lost.lock().clone();
            Ok(match lost {
                Some((reason, message)) => json!({ "reason": reason, "message": message }),
                None => JsonValue::Null,
            })
        })
    }

    pub fn destroy(device: u32) -> Result<(), String> {
        guard(|| {
            let entry = DeviceEntry::get(device)?;
            entry.device.destroy();
            entry
                .lost
                .lock()
                .get_or_insert_with(|| ("destroyed".into(), String::new()));
            entry.errors.silence();
            forget_listeners(device);
            if let Some(entry) = registry::take::<DeviceEntry>(device) {
                retired().insert(device, entry);
            }
            Ok(())
        })
    }

    pub fn release(device: u32) -> Result<(), String> {
        forget_listeners(device);
        guard(|| {
            let entry = retired().remove(&device);
            drop(entry);
            registry::release(device);
            Ok(())
        })
    }

    pub fn live_count() -> u32 {
        let destroyed = retired().len();
        (registry::count::<DeviceEntry>() + destroyed) as u32
    }
}

fn forget_listeners(device: Id) {
    ErrorSink::forget(device);
    let listener = LOST
        .try_with(|l| l.borrow_mut().remove(&device))
        .ok()
        .flatten();
    drop(listener);
}

#[cfg(test)]
mod tests {
    use super::DeviceEntry;

    #[test]
    fn a_device_entry_clones_one_reference() {
        assert_eq!(size_of::<DeviceEntry>(), size_of::<usize>());
    }
}

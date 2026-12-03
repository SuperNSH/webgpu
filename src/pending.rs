use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

use crate::{
    error::NativeError,
    registry::{Id, next_id},
};

pub(crate) type Slot = Arc<Mutex<Option<Result<(), NativeError>>>>;

struct Ticket {
    device: wgpu::Device,
    slot: Slot,
}

static TICKETS: Mutex<BTreeMap<Id, Ticket>> = Mutex::new(BTreeMap::new());

fn tickets() -> std::sync::MutexGuard<'static, BTreeMap<Id, Ticket>> {
    TICKETS.lock().unwrap_or_else(|e| e.into_inner())
}

pub(crate) fn start(device: &wgpu::Device) -> (Id, Slot) {
    let slot: Slot = Arc::default();
    let id = next_id();
    tickets().insert(
        id,
        Ticket {
            device: device.clone(),
            slot: Arc::clone(&slot),
        },
    );
    (id, slot)
}

pub(crate) fn settled(device: &wgpu::Device, outcome: Result<(), NativeError>) -> Id {
    let (id, slot) = start(device);
    fill(&slot, outcome);
    id
}

pub(crate) fn fill(slot: &Slot, outcome: Result<(), NativeError>) {
    slot.lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert(outcome);
}

pub(crate) fn check(id: Id) -> Result<Result<Result<(), NativeError>, wgpu::Device>, NativeError> {
    let mut tickets = tickets();
    let ticket = tickets
        .get(&id)
        .ok_or_else(|| NativeError::type_error(format!("no pending work {id}")))?;
    let outcome = ticket.slot.lock().unwrap_or_else(|e| e.into_inner()).take();
    Ok(match outcome {
        Some(outcome) => {
            tickets.remove(&id);
            Ok(outcome)
        }
        None => Err(ticket.device.clone()),
    })
}

pub(crate) fn forget(id: Id) {
    let ticket = tickets().remove(&id);
    drop(ticket);
}

pub fn count() -> usize {
    tickets().len()
}

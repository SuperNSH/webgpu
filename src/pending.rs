use std::{
    future::poll_fn,
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
    task::{Poll, Waker},
};

use parking_lot::{Mutex, MutexGuard};
use rustc_hash::{FxBuildHasher, FxHashMap};

use crate::{error::NativeError, pump, registry::Id};

#[derive(Debug, Default)]
pub(crate) struct Pending {
    outcome: Option<Result<(), NativeError>>,
    waker: Option<Waker>,
}

pub(crate) type Slot = Arc<Mutex<Pending>>;

struct Ticket {
    device: wgpu::Device,
    slot: Slot,
}

static TICKETS: Mutex<FxHashMap<Id, Ticket>> = Mutex::new(FxHashMap::with_hasher(FxBuildHasher));
static NEXT_TICKET: AtomicU32 = AtomicU32::new(1);

fn tickets() -> MutexGuard<'static, FxHashMap<Id, Ticket>> {
    TICKETS.lock()
}

fn lock(slot: &Slot) -> MutexGuard<'_, Pending> {
    slot.lock()
}

pub(crate) fn start(device: &wgpu::Device) -> (Id, Slot) {
    let slot: Slot = Arc::default();
    let id = NEXT_TICKET.fetch_add(1, Ordering::Relaxed);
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
    let waker = {
        let mut pending = lock(slot);
        pending.outcome.get_or_insert(outcome);
        pending.waker.take()
    };
    if let Some(waker) = waker {
        waker.wake();
    }
}

pub(crate) fn outcome(slot: &Slot) -> Option<Result<(), NativeError>> {
    lock(slot).outcome.clone()
}

pub(crate) async fn finished(slot: &Slot) -> Result<(), NativeError> {
    poll_fn(|cx| {
        let mut pending = lock(slot);
        if let Some(outcome) = pending.outcome.clone() {
            return Poll::Ready(outcome);
        }
        pending.waker = Some(cx.waker().clone());
        Poll::Pending
    })
    .await
}

pub(crate) async fn wait(id: Id) -> Result<(), NativeError> {
    let slot = {
        let ticket = tickets().remove(&id);
        let Ticket { device, slot } =
            ticket.ok_or_else(|| NativeError::type_error(format!("no pending work {id}")))?;
        if outcome(&slot).is_none() {
            pump::watch(&device, &slot);
        }
        slot
    };
    finished(&slot).await
}

pub(crate) fn forget(id: Id) {
    let ticket = tickets().remove(&id);
    drop(ticket);
}

pub fn count() -> usize {
    tickets().len()
}

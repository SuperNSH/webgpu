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

pub(crate) type Then = Box<dyn FnOnce(Result<(), NativeError>) + Send>;

#[derive(Default)]
pub(crate) struct Pending {
    outcome: Option<Result<(), NativeError>>,
    waker: Option<Waker>,
    then: Option<Then>,
}

impl std::fmt::Debug for Pending {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Pending")
            .field("outcome", &self.outcome)
            .field("then", &self.then.is_some())
            .finish_non_exhaustive()
    }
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
    let (waker, then) = {
        let mut pending = lock(slot);
        let outcome = pending.outcome.get_or_insert(outcome).clone();
        (
            pending.waker.take(),
            pending.then.take().map(|then| (then, outcome)),
        )
    };
    if let Some(waker) = waker {
        waker.wake();
    }
    if let Some((then, outcome)) = then {
        then(outcome);
    }
}

pub(crate) fn then(slot: &Slot, then: Then) {
    let mut pending = lock(slot);
    match pending.outcome.clone() {
        Some(outcome) => {
            drop(pending);
            then(outcome);
        }
        None => pending.then = Some(then),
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

#[cfg(test)]
pub(crate) fn count_for(device: &wgpu::Device) -> usize {
    tickets().values().filter(|t| t.device == *device).count()
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    use super::{Slot, fill, then};
    use crate::error::NativeError;

    #[test]
    fn a_continuation_runs_once_its_work_is_filled_or_at_once_if_it_was() {
        let ran = Arc::new(AtomicUsize::new(0));
        let counter = |ran: &Arc<AtomicUsize>| {
            let ran = Arc::clone(ran);
            Box::new(move |outcome: Result<(), NativeError>| {
                assert!(outcome.is_ok());
                ran.fetch_add(1, Ordering::SeqCst);
            })
        };
        let slot = Slot::default();
        then(&slot, counter(&ran));
        assert_eq!(ran.load(Ordering::SeqCst), 0);
        fill(&slot, Ok(()));
        assert_eq!(ran.load(Ordering::SeqCst), 1);
        fill(&slot, Ok(()));
        assert_eq!(ran.load(Ordering::SeqCst), 1);
        then(&slot, counter(&ran));
        assert_eq!(ran.load(Ordering::SeqCst), 2);
    }
}

use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use parking_lot::{Condvar, Mutex, MutexGuard};

use crate::{
    error::{NativeError, caught},
    pending::{self, Slot},
};

// why: a waiting `Device::poll` holds the fence lock `Queue::submit` needs, so only non-waiting polls are safe here.

const AWAITED: [(Duration, Duration); 4] = [
    (Duration::from_micros(500), Duration::from_micros(100)),
    (Duration::from_millis(4), Duration::from_micros(250)),
    (Duration::from_millis(32), Duration::from_millis(1)),
    (Duration::from_millis(128), Duration::from_millis(2)),
];
const AWAITED_LAST: Duration = Duration::from_millis(4);

const IDLE: [Duration; 8] = [
    Duration::from_millis(100),
    Duration::from_millis(200),
    Duration::from_millis(400),
    Duration::from_millis(800),
    Duration::from_millis(1600),
    Duration::from_millis(1600),
    Duration::from_millis(1600),
    Duration::from_millis(1600),
];

const STALLED: Duration = Duration::from_secs(5);

fn awaited_interval(since: Duration) -> Duration {
    AWAITED
        .iter()
        .find(|(until, _)| since < *until)
        .map_or(AWAITED_LAST, |(_, interval)| *interval)
}

const TRACKED: u64 = 1;
const SUBMIT: u64 = 2;

// why: Apple Silicon prefetches 128-byte pairs of lines, so a 64-byte alignment still shares one.
#[derive(Default)]
#[repr(align(128))]
pub(crate) struct Submits(AtomicU64);

impl Submits {
    fn load(&self) -> u64 {
        self.0.load(Ordering::Acquire)
    }

    fn track(&self) {
        self.0.fetch_or(TRACKED, Ordering::AcqRel);
    }

    #[cfg(test)]
    pub(crate) fn tracked(&self) -> bool {
        self.load() & TRACKED != 0
    }

    fn untrack(&self, seen: u64) -> bool {
        self.0
            .compare_exchange(seen, seen & !TRACKED, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }
}

struct Awaited {
    slot: Slot,
    stalled_since: Option<Instant>,
}

struct Entry {
    device: wgpu::Device,
    awaited: Vec<Awaited>,
    awaited_since: Instant,
    idle_polls: Option<usize>,
    submits: Arc<Submits>,
    due: Instant,
}

struct Polled {
    device: wgpu::Device,
    work: u64,
    queue_empty: Result<bool, NativeError>,
}

impl Entry {
    fn new(device: wgpu::Device, now: Instant) -> Self {
        Self {
            device,
            awaited: Vec::new(),
            awaited_since: now,
            idle_polls: None,
            submits: Arc::default(),
            due: now + IDLE[0],
        }
    }

    fn after(
        &mut self,
        polled: &Polled,
        now: Instant,
        failed: &mut Vec<(Slot, NativeError)>,
    ) -> bool {
        self.awaited.retain_mut(|awaited| {
            if pending::outcome(&awaited.slot).is_some() {
                return false;
            }
            let error = match &polled.queue_empty {
                Err(error) => error.clone(),
                Ok(false) => {
                    awaited.stalled_since = None;
                    return true;
                }
                Ok(true) => {
                    let since = *awaited.stalled_since.get_or_insert(now);
                    if now.duration_since(since) < STALLED {
                        return true;
                    }
                    NativeError::operation("the GPU did not finish the work")
                }
            };
            failed.push((Arc::clone(&awaited.slot), error));
            false
        });
        self.idle_polls = if self.submits.load() != polled.work {
            Some(0)
        } else {
            match (self.idle_polls, &polled.queue_empty) {
                (Some(polls), Ok(false)) if polls + 1 < IDLE.len() => Some(polls + 1),
                _ => None,
            }
        };
        if !self.awaited.is_empty() {
            self.due = now + awaited_interval(now.duration_since(self.awaited_since));
        } else if let Some(polls) = self.idle_polls {
            self.due = now + IDLE[polls];
        } else if self.submits.untrack(polled.work) {
            return false;
        } else {
            self.idle_polls = Some(0);
            self.due = now + IDLE[0];
        }
        true
    }
}

struct State {
    entries: Vec<Entry>,
    started: bool,
    awake: bool,
    wake_at: Option<Instant>,
}

static STATE: Mutex<State> = Mutex::new(State {
    entries: Vec::new(),
    started: false,
    awake: true,
    wake_at: None,
});
static WAKE: Condvar = Condvar::new();

fn lock() -> MutexGuard<'static, State> {
    STATE.lock()
}

fn schedule(
    device: &wgpu::Device,
    change: impl FnOnce(&mut Entry, Instant),
) -> std::io::Result<()> {
    let mut state = lock();
    if !state.started {
        std::thread::Builder::new()
            .name("nsh-webgpu pump".into())
            .spawn(run)?;
        state.started = true;
    }
    let now = Instant::now();
    let index = match state.entries.iter().position(|e| e.device == *device) {
        Some(index) => index,
        None => {
            state.entries.push(Entry::new(device.clone(), now));
            state.entries.len() - 1
        }
    };
    change(&mut state.entries[index], now);
    let due = state.entries[index].due;
    if !state.awake && state.wake_at.is_none_or(|at| due < at) {
        state.wake_at = Some(due);
        WAKE.notify_one();
    }
    Ok(())
}

pub(crate) fn watch(device: &wgpu::Device, slot: &Slot) {
    let watched = schedule(device, |entry, now| {
        if entry.awaited.is_empty() {
            entry.awaited_since = now;
        }
        entry.awaited.push(Awaited {
            slot: Arc::clone(slot),
            stalled_since: None,
        });
        entry.due = entry.due.min(now + awaited_interval(Duration::ZERO));
    });
    if let Err(e) = watched {
        let error = NativeError::operation(format!("no thread to poll the GPU on: {e}"));
        pending::fill(slot, Err(error));
    }
}

pub(crate) fn submitted(device: &wgpu::Device, submits: &Arc<Submits>) {
    if submits.0.fetch_add(SUBMIT, Ordering::AcqRel) & TRACKED != 0 {
        return;
    }
    let _ = schedule(device, |entry, now| {
        if !Arc::ptr_eq(&entry.submits, submits) {
            entry.submits.0.fetch_and(!TRACKED, Ordering::AcqRel);
            entry.submits = Arc::clone(submits);
        }
        submits.track();
        entry.idle_polls = Some(0);
        if entry.awaited.is_empty() {
            entry.due = entry.due.min(now + IDLE[0]);
        }
    });
}

pub(crate) fn purge(device: &wgpu::Device) {
    let _ = schedule(device, |entry, now| {
        entry.submits.0.fetch_add(SUBMIT, Ordering::AcqRel);
        entry.idle_polls = Some(0);
        entry.due = now;
    });
}

fn poll(device: &wgpu::Device) -> Result<bool, NativeError> {
    caught(|| {
        device
            .poll(wgpu::PollType::Poll)
            .map(|status| status.is_queue_empty())
            .map_err(|e| NativeError::operation(format!("poll: {e}")))
    })
}

fn run() {
    let mut due: Vec<(wgpu::Device, u64)> = Vec::new();
    let mut polled: Vec<Polled> = Vec::new();
    let mut failed: Vec<(Slot, NativeError)> = Vec::new();
    let mut gone: Vec<Entry> = Vec::new();
    let mut state = lock();
    loop {
        let now = Instant::now();
        due.extend(
            state
                .entries
                .iter()
                .filter(|e| e.due <= now)
                .map(|e| (e.device.clone(), e.submits.load())),
        );
        if due.is_empty() {
            state.awake = false;
            state.wake_at = state.entries.iter().map(|e| e.due).min();
            match state.wake_at {
                None => WAKE.wait(&mut state),
                Some(at) => {
                    WAKE.wait_for(&mut state, at.saturating_duration_since(now));
                }
            }
            state.awake = true;
            continue;
        }
        // why: wgpu runs its callbacks inside `poll` and inside a device's drop, and they lock `STATE` again.
        drop(state);
        polled.extend(due.drain(..).map(|(device, work)| Polled {
            queue_empty: poll(&device),
            device,
            work,
        }));
        let now = Instant::now();
        state = lock();
        for polled in &polled {
            let Some(index) = state.entries.iter().position(|e| e.device == polled.device) else {
                continue;
            };
            if !state.entries[index].after(polled, now, &mut failed) {
                gone.push(state.entries.swap_remove(index));
            }
        }
        drop(state);
        for (slot, error) in failed.drain(..) {
            pending::fill(&slot, Err(error));
        }
        gone.clear();
        polled.clear();
        state = lock();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn polls_back_off_with_how_long_work_has_been_awaited() {
        let at = |ms| awaited_interval(Duration::from_millis(ms));
        assert_eq!(at(0), Duration::from_micros(100));
        assert_eq!(at(1), Duration::from_micros(250));
        assert_eq!(at(10), Duration::from_millis(1));
        assert_eq!(at(100), Duration::from_millis(2));
        assert_eq!(at(60_000), Duration::from_millis(4));
    }

    #[test]
    fn submit_counters_sit_on_cache_lines_of_their_own() {
        assert_eq!(align_of::<Submits>(), 128);
    }

    #[test]
    fn a_submit_after_the_last_poll_keeps_the_device_tracked() {
        let submits = Submits::default();
        submits.track();
        let seen = submits.load();
        submits.0.fetch_add(SUBMIT, Ordering::AcqRel);
        assert!(!submits.untrack(seen));
        assert!(submits.untrack(submits.load()));
        assert_eq!(submits.0.fetch_add(SUBMIT, Ordering::AcqRel) & TRACKED, 0);
    }
}

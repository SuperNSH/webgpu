use std::{
    sync::{Arc, Condvar, Mutex, MutexGuard},
    time::{Duration, Instant},
};

use crate::{
    error::{NativeError, caught},
    pending::{self, Slot},
};

// One thread polls wgpu and never waits in it: `Device::poll` with a wait holds the fence lock a submit needs, so a
// wait for GPU work held up the JS thread's next submit until that work was done.

const AWAITED: [(Duration, Duration); 4] = [
    (Duration::from_micros(500), Duration::from_micros(100)),
    (Duration::from_millis(4), Duration::from_micros(250)),
    (Duration::from_millis(32), Duration::from_millis(1)),
    (Duration::from_millis(128), Duration::from_millis(2)),
];
const AWAITED_LAST: Duration = Duration::from_millis(4);

// Longer than a frame, so that a render loop, whose submits poll wgpu themselves, is never polled.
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

struct Awaited {
    slot: Slot,
    stalled_since: Option<Instant>,
}

struct Entry {
    device: wgpu::Device,
    awaited: Vec<Awaited>,
    awaited_since: Instant,
    idle_polls: Option<usize>,
    work: u64,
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
            work: 0,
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
        if self.work == polled.work {
            self.idle_polls = match (self.idle_polls, &polled.queue_empty) {
                (Some(polls), Ok(false)) if polls + 1 < IDLE.len() => Some(polls + 1),
                _ => None,
            };
        }
        if !self.awaited.is_empty() {
            self.due = now + awaited_interval(now.duration_since(self.awaited_since));
        } else if let Some(polls) = self.idle_polls {
            self.due = now + IDLE[polls];
        } else {
            return false;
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
    STATE.lock().unwrap_or_else(|e| e.into_inner())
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

pub(crate) fn submitted(device: &wgpu::Device) {
    // With no thread to be had, the next submit frees what this one used.
    let _ = schedule(device, |entry, now| {
        entry.idle_polls = Some(0);
        entry.work += 1;
        if entry.awaited.is_empty() {
            entry.due = now + IDLE[0];
        }
    });
}

pub(crate) fn purge(device: &wgpu::Device) {
    let _ = schedule(device, |entry, now| {
        entry.idle_polls = Some(0);
        entry.work += 1;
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
    let mut state = lock();
    loop {
        let now = Instant::now();
        let due: Vec<(wgpu::Device, u64)> = state
            .entries
            .iter()
            .filter(|e| e.due <= now)
            .map(|e| (e.device.clone(), e.work))
            .collect();
        if due.is_empty() {
            state.awake = false;
            state.wake_at = state.entries.iter().map(|e| e.due).min();
            state = match state.wake_at {
                None => WAKE.wait(state).unwrap_or_else(|e| e.into_inner()),
                Some(at) => {
                    WAKE.wait_timeout(state, at.saturating_duration_since(now))
                        .unwrap_or_else(|e| e.into_inner())
                        .0
                }
            };
            state.awake = true;
            continue;
        }
        // A poll runs wgpu's callbacks, and the last clone of a device may go here: no lock held.
        drop(state);
        let polled: Vec<Polled> = due
            .into_iter()
            .map(|(device, work)| Polled {
                queue_empty: poll(&device),
                device,
                work,
            })
            .collect();
        let mut failed = Vec::new();
        let mut gone = Vec::new();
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
        for (slot, error) in failed {
            pending::fill(&slot, Err(error));
        }
        drop(gone);
        drop(polled);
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
}

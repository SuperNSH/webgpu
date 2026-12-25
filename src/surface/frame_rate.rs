use std::time::{Duration, Instant};

#[cfg(target_os = "android")]
pub(crate) const MIN_VOTE_SDK: i32 = 31;
#[cfg(target_os = "android")]
pub(crate) const MIN_SURFACE_VOTE_SDK: i32 = 30;
#[cfg(target_os = "android")]
pub(crate) const FRAME_RATE_COMPATIBILITY_DEFAULT: i32 = 0;

pub(crate) const ANIMATING_INTERVAL: Duration = Duration::from_millis(25);
pub(crate) const IDLE_AFTER: Duration = Duration::from_millis(500);

#[derive(Default)]
pub(crate) struct Timing {
    active: bool,
    last_present: Option<Instant>,
    last_animating: Option<Instant>,
    update_pending: bool,
}

impl Timing {
    pub(crate) fn set_active(&mut self, active: bool) {
        self.active = active;
        if !active {
            self.last_present = None;
            self.last_animating = None;
            self.update_pending = false;
        }
    }

    pub(crate) fn record_present(&mut self, now: Instant) -> bool {
        if !self.active {
            return false;
        }
        let last = match self.last_present.replace(now) {
            Some(last) => last,
            None => return false,
        };
        if now.saturating_duration_since(last) > ANIMATING_INTERVAL {
            return false;
        }
        self.last_animating = Some(now);
        if self.update_pending {
            return false;
        }
        self.update_pending = true;
        true
    }

    pub(crate) fn poll_vote(&mut self, now: Instant) -> Option<Duration> {
        let remaining = self
            .active
            .then_some(self.last_animating)
            .flatten()
            .and_then(|last| IDLE_AFTER.checked_sub(now.saturating_duration_since(last)))
            .filter(|remaining| !remaining.is_zero());
        self.update_pending = remaining.is_some();
        remaining
    }

    pub(crate) fn clear_pending(&mut self) {
        self.update_pending = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn animating_present_requests_one_pending_vote() {
        let start = Instant::now();
        let mut timing = Timing::default();
        timing.set_active(true);
        assert!(!timing.record_present(start));
        assert!(timing.record_present(start + Duration::from_millis(16)));
        assert!(!timing.record_present(start + Duration::from_millis(32)));
        assert_eq!(timing.last_present, Some(start + Duration::from_millis(32)));
        assert_eq!(
            timing.last_animating,
            Some(start + Duration::from_millis(32))
        );
        assert!(timing.update_pending);
    }

    #[test]
    fn slow_or_inactive_present_does_not_vote() {
        let start = Instant::now();
        let mut timing = Timing::default();
        assert!(!timing.record_present(start));
        assert!(!timing.record_present(start + Duration::from_millis(16)));
        timing.set_active(true);
        assert!(!timing.record_present(start));
        let slow_at = start + ANIMATING_INTERVAL + Duration::from_millis(1);
        assert!(!timing.record_present(slow_at));
        assert_eq!(timing.last_animating, None);
        assert!(!timing.update_pending);
        assert!(timing.record_present(slow_at + ANIMATING_INTERVAL));
    }

    #[test]
    fn poll_vote_schedules_idle_cutoff_then_clears() {
        let start = Instant::now();
        let mut timing = Timing::default();
        timing.set_active(true);
        assert!(!timing.record_present(start));
        assert!(timing.record_present(start + Duration::from_millis(16)));
        let animating_at = start + Duration::from_millis(16);
        let polled = timing.poll_vote(animating_at + Duration::from_millis(100));
        assert_eq!(polled, Some(Duration::from_millis(400)));
        assert!(timing.update_pending);
        assert_eq!(timing.poll_vote(animating_at + IDLE_AFTER), None);
        assert!(!timing.update_pending);
    }

    #[test]
    fn deactivating_resets_timing() {
        let start = Instant::now();
        let mut timing = Timing::default();
        timing.set_active(true);
        assert!(!timing.record_present(start));
        assert!(timing.record_present(start + Duration::from_millis(16)));
        timing.set_active(false);
        assert!(!timing.active);
        assert_eq!(timing.last_present, None);
        assert_eq!(timing.last_animating, None);
        assert!(!timing.update_pending);
        assert_eq!(timing.poll_vote(start + Duration::from_millis(16)), None);
        timing.set_active(true);
        assert!(!timing.record_present(start + Duration::from_millis(24)));
    }

    #[test]
    fn clear_pending_allows_next_animating_present() {
        let start = Instant::now();
        let mut timing = Timing::default();
        timing.set_active(true);
        assert!(!timing.record_present(start));
        assert!(timing.record_present(start + Duration::from_millis(16)));
        timing.clear_pending();
        assert!(!timing.update_pending);
        assert!(timing.record_present(start + Duration::from_millis(32)));
        assert!(timing.update_pending);
    }
}

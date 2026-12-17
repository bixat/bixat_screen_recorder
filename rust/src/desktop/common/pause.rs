//! Pause/resume bookkeeping shared by the backends and the cursor track.
//!
//! A recording's pauses are kept as host-time intervals (the clock of
//! `host_time_now`). The capture keeps running while paused; whatever was
//! captured inside a pause is dropped, and everything after it moves back
//! by the time spent paused, so the file has no gap.

use std::sync::Mutex;

#[derive(Debug, Default)]
pub(crate) struct PauseClock {
    /// `(start, end)` in host seconds, oldest first; `end` is `None` while
    /// the pause is going on.
    intervals: Mutex<Vec<(f64, Option<f64>)>>,
}

impl PauseClock {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Starts a pause at `now`. Returns false when already paused.
    pub(crate) fn pause(&self, now: f64) -> bool {
        let Ok(mut intervals) = self.intervals.lock() else {
            return false;
        };
        if intervals.last().is_some_and(|(_, end)| end.is_none()) {
            return false;
        }
        intervals.push((now, None));
        true
    }

    /// Ends the current pause at `now`. Returns false when not paused.
    pub(crate) fn resume(&self, now: f64) -> bool {
        let Ok(mut intervals) = self.intervals.lock() else {
            return false;
        };
        match intervals.last_mut() {
            Some((start, end @ None)) => {
                *end = Some(now.max(*start));
                true
            }
            _ => false,
        }
    }

    #[cfg(test)]
    pub(crate) fn is_paused(&self) -> bool {
        self.intervals
            .lock()
            .map(|i| i.last().is_some_and(|(_, end)| end.is_none()))
            .unwrap_or(false)
    }

    /// Whether something captured at host time `t` falls in a pause.
    pub(crate) fn is_paused_at(&self, t: f64) -> bool {
        self.intervals
            .lock()
            .map(|i| {
                i.iter()
                    .any(|&(start, end)| t >= start && end.is_none_or(|end| t < end))
            })
            .unwrap_or(false)
    }

    /// Seconds spent paused between host times `from` and `to`.
    pub(crate) fn paused_between(&self, from: f64, to: f64) -> f64 {
        if to <= from {
            return 0.0;
        }
        self.intervals
            .lock()
            .map(|i| {
                i.iter()
                    .map(|&(start, end)| {
                        let end = end.unwrap_or(to).min(to);
                        (end - start.max(from)).max(0.0)
                    })
                    .sum()
            })
            .unwrap_or(0.0)
    }

    /// Where host time `t` lands in the video whose first frame was at host
    /// time `first`: `None` when it is before `first` or inside a pause.
    pub(crate) fn media_time(&self, first: f64, t: f64) -> Option<f64> {
        if t < first || self.is_paused_at(t) {
            return None;
        }
        Some(t - first - self.paused_between(first, t))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pause_and_resume_toggle_once() {
        let clock = PauseClock::new();
        assert!(!clock.is_paused());
        assert!(!clock.resume(1.0));
        assert!(clock.pause(1.0));
        assert!(!clock.pause(1.5));
        assert!(clock.is_paused());
        assert!(clock.resume(2.0));
        assert!(!clock.resume(2.5));
        assert!(!clock.is_paused());
    }

    #[test]
    fn media_time_skips_pauses() {
        let clock = PauseClock::new();
        clock.pause(12.0);
        clock.resume(15.0);
        clock.pause(20.0);
        clock.resume(21.0);
        let first = 10.0;
        assert_eq!(clock.media_time(first, 9.0), None);
        assert_eq!(clock.media_time(first, 11.0), Some(1.0));
        assert_eq!(clock.media_time(first, 12.0), None);
        assert_eq!(clock.media_time(first, 14.9), None);
        assert_eq!(clock.media_time(first, 15.0), Some(2.0));
        assert_eq!(clock.media_time(first, 20.5), None);
        assert_eq!(clock.media_time(first, 22.0), Some(8.0));
    }

    #[test]
    fn an_open_pause_counts_up_to_now() {
        let clock = PauseClock::new();
        clock.pause(5.0);
        assert!(clock.is_paused_at(100.0));
        assert_eq!(clock.paused_between(0.0, 7.0), 2.0);
        assert_eq!(clock.paused_between(6.0, 7.0), 1.0);
    }
}

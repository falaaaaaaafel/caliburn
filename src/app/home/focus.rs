//! The focus timer: a stretch of work, then a short rest.

use std::time::{Duration, Instant};

pub const WORK: Duration = Duration::from_secs(25 * 60);
pub const REST: Duration = Duration::from_secs(5 * 60);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Focus {
    pub resting: bool,
    /// What was left when it was last started or stopped.
    left: Duration,
    /// Since when it runs.
    since: Option<Instant>,
}

/// What has just come to its end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ended {
    Work,
    Rest,
}

impl Default for Focus {
    fn default() -> Self {
        Self { resting: false, left: WORK, since: None }
    }
}

impl Focus {
    fn whole(&self) -> Duration {
        if self.resting { REST } else { WORK }
    }

    pub fn left(&self, now: Instant) -> Duration {
        self.since.map_or(self.left, |since| self.left.saturating_sub(now.saturating_duration_since(since)))
    }

    pub fn is_running(&self) -> bool {
        self.since.is_some()
    }

    /// It was started, and has not come to its end.
    pub fn has_begun(&self, now: Instant) -> bool {
        self.is_running() || self.left(now) < self.whole()
    }

    pub fn part_left(&self, now: Instant) -> f32 {
        self.left(now).as_secs_f32() / self.whole().as_secs_f32()
    }

    pub fn toggle(&mut self, now: Instant) {
        self.left = self.left(now);
        self.since = if self.since.is_some() { None } else { Some(now) };
    }

    /// Back to the beginning of a stretch of work, also from a rest.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// If the time is up: what is over, and on to the next. The rest begins by itself; the work after
    /// it waits for the user.
    pub fn advance(&mut self, now: Instant) -> Option<Ended> {
        if !self.is_running() || !self.left(now).is_zero() {
            return None;
        }
        let ended = if self.resting { Ended::Rest } else { Ended::Work };
        *self = match ended {
            Ended::Work => Self { resting: true, left: REST, since: Some(now) },
            Ended::Rest => Self::default(),
        };
        Some(ended)
    }

    /// 24:59. A second that has begun counts, so that it starts with 25:00 and ends with 0:00.
    pub fn text(&self, now: Instant) -> String {
        let seconds = self.left(now).as_millis().div_ceil(1000);
        format!("{}:{:02}", seconds / 60, seconds % 60)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn work_then_rest_then_it_waits() {
        let start = Instant::now();
        let mut focus = Focus::default();
        assert_eq!((focus.text(start).as_str(), focus.has_begun(start), focus.advance(start)), ("25:00", false, None));
        focus.toggle(start);
        assert_eq!(focus.text(start + Duration::from_millis(1500)), "24:59");
        assert_eq!(focus.advance(start + WORK - Duration::from_secs(1)), None);
        let noon = start + WORK;
        assert_eq!(focus.advance(noon), Some(Ended::Work));
        assert!(focus.resting && focus.is_running());
        assert_eq!(focus.text(noon), "5:00");
        assert_eq!(focus.advance(noon + REST), Some(Ended::Rest));
        assert_eq!(focus, Focus::default());
    }

    #[test]
    fn a_pause_takes_no_time_away() {
        let start = Instant::now();
        let mut focus = Focus::default();
        focus.toggle(start);
        focus.toggle(start + Duration::from_secs(60));
        let later = start + Duration::from_secs(9999);
        assert_eq!((focus.text(later).as_str(), focus.is_running(), focus.has_begun(later)), ("24:00", false, true));
        assert_eq!(focus.advance(later), None);
        focus.toggle(later);
        assert_eq!(focus.text(later + Duration::from_secs(60)), "23:00");
        assert!((focus.part_left(later) - 0.96).abs() < 1e-4);
        focus.reset();
        assert!(!focus.has_begun(later));
    }
}

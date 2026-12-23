//! How fast a long operation goes, for an estimate of the time it has left:
//! a parity check, a rebuild, a disk folded in or out. Kept in memory only:
//! after a restart it is measured again.

use std::time::Instant;

/// The time the speed is smoothed over, in seconds: long enough to ride out
/// bursts of file I/O, short enough to follow the disks' slower inner tracks.
const WINDOW: f64 = 180.0;

/// A gap between steps longer than this is a pause or a wait (for another
/// operation, for missing disks), not a slow step: it is not measured.
const GAP: f64 = 30.0;

/// Seconds measured before an estimate is given.
const SURE: f64 = 20.0;

/// The speed of an operation, from the steps it takes.
#[derive(Clone, Debug)]
pub struct Pace {
    /// When it last went forward.
    last: Instant,
    /// Bytes a second, smoothed over [`WINDOW`].
    rate: f64,
    /// Seconds measured so far.
    measured: f64,
}

impl Default for Pace {
    fn default() -> Pace {
        Pace::new()
    }
}

impl Pace {
    /// One that starts now.
    pub fn new() -> Pace {
        Pace {
            last: Instant::now(),
            rate: 0.0,
            measured: 0.0,
        }
    }

    /// Counts `bytes` just done.
    pub fn moved(&mut self, bytes: u64) {
        let now = Instant::now();
        let gap = now.duration_since(self.last).as_secs_f64();
        self.last = now;
        self.count(bytes, gap);
    }

    /// Counts `bytes` done in `secs` seconds: the average of all so far, and
    /// of about the last [`WINDOW`] once it has gone on for longer.
    fn count(&mut self, bytes: u64, secs: f64) {
        if secs <= 0.0 || secs > GAP {
            return;
        }
        self.measured += secs;
        let weight = secs / self.measured.min(WINDOW).max(secs);
        self.rate += weight * (bytes as f64 / secs - self.rate);
    }

    /// One that has gone at `rate` for long enough to tell.
    #[cfg(test)]
    pub(crate) fn at(rate: f64) -> Pace {
        Pace {
            last: Instant::now(),
            rate,
            measured: SURE,
        }
    }

    /// Bytes a second lately: `None` before it has gone long enough to tell,
    /// or while it stands still.
    pub fn per_second(&self) -> Option<u64> {
        (self.measured >= SURE && self.rate >= 1.0).then_some(self.rate as u64)
    }

    /// Seconds that `bytes` more take at that speed.
    pub fn seconds_for(&self, bytes: u64) -> Option<u64> {
        self.per_second()?;
        Some((bytes as f64 / self.rate).ceil() as u64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_speed_once_it_is_known() {
        let mut p = Pace::new();
        for _ in 0..19 {
            p.count(1000, 1.0);
        }
        assert_eq!(p.per_second(), None, "not long enough to tell");
        p.count(1000, 1.0);
        assert_eq!(p.per_second(), Some(1000));
        assert_eq!(p.seconds_for(900_000), Some(900));
        // A pause is not a slow step.
        p.count(1000, 600.0);
        assert_eq!(p.per_second(), Some(1000));
    }

    #[test]
    fn it_follows_the_disk() {
        let mut p = Pace::new();
        for _ in 0..1000 {
            p.count(2000, 1.0);
        }
        for _ in 0..1000 {
            p.count(1000, 1.0);
        }
        let now = p.per_second().unwrap();
        assert!((1000..1020).contains(&now), "{now}");
        let mut still = Pace::new();
        for _ in 0..100 {
            still.count(0, 1.0);
        }
        assert_eq!(still.seconds_for(1), None);
    }
}

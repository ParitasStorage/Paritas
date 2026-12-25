//! Hours of the day. For notifications: quiet hours, during which only alerts
//! are sent, and a time at which the information of a day is sent together.
//! And those that scheduled parity checks keep to (see [`crate::check`]).
//!
//! What waits is kept with the notification (see
//! [`Notification::later`](crate::notify::Notification::later)), so it is
//! sent after a restart too. Times are the server's own, as set in its
//! settings.

use crate::cache::parse_time;
use crate::notify::Level;
use serde::{Deserialize, Serialize};

const DAY: u64 = 86_400;

/// Quiet hours, each day: from one time (`HH:MM`) to another, over midnight
/// if the second is the earlier.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Quiet {
    /// When they begin.
    pub from: String,
    /// When they end.
    pub to: String,
}

/// A time of day in seconds after midnight.
fn seconds(time: &str) -> Result<u64, String> {
    let (h, m) = parse_time(time)?;
    Ok(u64::from(h) * 3600 + u64::from(m) * 60)
}

/// Seconds from `now` to the next `then`, both after midnight.
fn until(now: u64, then: u64) -> u64 {
    (then + DAY - now % DAY) % DAY
}

/// Checks the times.
pub fn check(quiet: Option<&Quiet>, digest: Option<&str>) -> Result<(), String> {
    if let Some(q) = quiet {
        if seconds(&q.from)? == seconds(&q.to)? {
            return Err("quiet hours cannot begin and end at the same time".into());
        }
    }
    digest.map_or(Ok(()), |d| seconds(d).map(|_| ()))
}

/// How many seconds quiet hours keep back something of `level` at `now`,
/// in seconds after midnight; `None` if they do not.
pub fn quiet_for(quiet: Option<&Quiet>, level: Level, now: u64) -> Option<u64> {
    if level >= Level::Alert {
        return None;
    }
    let q = quiet?;
    let (_, to) = q.times()?;
    (q.begin_in(now) == 0).then(|| until(now, to))
}

impl Quiet {
    /// Reads `01:00-06:00`.
    pub fn parse(text: &str) -> Result<Quiet, String> {
        let bad =
            || format!("{text:?} are no hours: give two times of day, such as 01:00-06:00, or any");
        let (from, to) = text.split_once('-').ok_or_else(bad)?;
        let time = |t: &str| -> Result<String, String> {
            let (h, m) = parse_time(t.trim())?;
            Ok(format!("{h:02}:{m:02}"))
        };
        let q = Quiet {
            from: time(from)?,
            to: time(to)?,
        };
        if q.from == q.to {
            return Err("the hours cannot begin and end at the same time".into());
        }
        Ok(q)
    }

    /// Both times, in seconds after midnight. None that cannot be read, or
    /// are the same: in a file that someone changed, they are no hours to
    /// keep to.
    fn times(&self) -> Option<(u64, u64)> {
        let times = (seconds(&self.from).ok()?, seconds(&self.to).ok()?);
        (times.0 != times.1).then_some(times)
    }

    /// How long until they begin, at `now` in seconds after midnight: 0
    /// within them.
    pub fn begin_in(&self, now: u64) -> u64 {
        let Some((from, to)) = self.times() else {
            return 0;
        };
        let (begins, ends) = (until(now, from), until(now, to));
        // In them, their end comes before their next beginning.
        if ends > 0 && ends < begins { 0 } else { begins }
    }

    /// When `work` seconds of something that goes on only within them are
    /// done, in seconds from `now`.
    pub fn done_in(&self, work: u64, now: u64) -> u64 {
        let Some((from, to)) = self.times() else {
            return work;
        };
        if work == 0 {
            return 0;
        }
        let wait = self.begin_in(now);
        // What is left of the hours it begins in.
        let left = until(now + wait, to);
        if work <= left {
            return wait + work;
        }
        // Then a day for each time that they are full.
        let each = until(from, to);
        let rest = work - left;
        let full = (rest - 1) / each;
        let next = wait + left + until(to, from);
        next.saturating_add(full.saturating_mul(DAY))
            .saturating_add(rest - full * each)
    }
}

impl std::fmt::Display for Quiet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} to {}", self.from, self.to)
    }
}

/// How many seconds a new notification of `level` waits at `now`, in seconds
/// after midnight; `None` if it is sent at once.
pub fn wait(quiet: Option<&Quiet>, digest: Option<&str>, level: Level, now: u64) -> Option<u64> {
    let digest = digest
        .filter(|_| level == Level::Info)
        .and_then(|d| seconds(d).ok())
        .map_or(0, |d| until(now, d));
    let total = digest + quiet_for(quiet, level, (now + digest) % DAY).unwrap_or(0);
    (total > 0).then_some(total)
}

/// The local time of day now, in seconds after midnight.
#[cfg(target_os = "linux")]
pub fn time_of_day() -> u64 {
    let (_, (h, m)) = crate::cache::local_day_and_time();
    u64::from(h) * 3600 + u64::from(m) * 60 + crate::notify::now() % 60
}

/// The time of day now (UTC: only the server on Linux sends).
#[cfg(not(target_os = "linux"))]
pub fn time_of_day() -> u64 {
    crate::notify::now() % DAY
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(time: &str) -> u64 {
        seconds(time).unwrap()
    }

    #[test]
    fn over_midnight() {
        let q = Quiet {
            from: "22:00".into(),
            to: "07:00".into(),
        };
        let quiet = |level, now| quiet_for(Some(&q), level, at(now));
        assert_eq!(quiet(Level::Warning, "21:59"), None);
        assert_eq!(quiet(Level::Warning, "22:00"), Some(9 * 3600));
        assert_eq!(quiet(Level::Info, "00:00"), Some(7 * 3600));
        assert_eq!(quiet(Level::Info, "06:59"), Some(60));
        assert_eq!(quiet(Level::Info, "07:00"), None);
        assert_eq!(quiet(Level::Alert, "03:00"), None, "never kept back");
    }

    #[test]
    fn hours_are_read() {
        for (text, from, to) in [
            ("1:00-6:00", "01:00", "06:00"),
            (" 22:30 - 07:05 ", "22:30", "07:05"),
        ] {
            let q = Quiet::parse(text).unwrap();
            assert_eq!((q.from.as_str(), q.to.as_str()), (from, to));
        }
        for bad in [
            "",
            "-",
            "any",
            "01:00",
            "01:00-",
            "01:00-01:00",
            "1-6",
            "01:00-24:00",
            "01:00-02:00-03:00",
            "\u{661}:00-04:00",
        ] {
            assert!(Quiet::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn hours_for_work() {
        let hour = 3600;
        for (text, now, begin) in [
            ("01:00-06:00", "00:00", hour),
            ("01:00-06:00", "01:00", 0),
            ("01:00-06:00", "05:59", 0),
            ("01:00-06:00", "06:00", 19 * hour),
            ("22:00-07:00", "23:00", 0),
            ("22:00-07:00", "00:00", 0),
            ("22:00-07:00", "07:00", 15 * hour),
            ("22:00-07:00", "21:59", 60),
        ] {
            let q = Quiet::parse(text).unwrap();
            assert_eq!(q.begin_in(at(now)), begin, "{text} at {now}");
        }
        // Of five hours a night.
        let q = Quiet::parse("01:00-06:00").unwrap();
        for (work, now, done) in [
            (0, "12:00", 0),
            (5 * hour, "01:00", 5 * hour),
            (hour, "05:30", 20 * hour),
            (hour, "00:00", 2 * hour),
            (5 * hour, "00:00", 6 * hour),
            (5 * hour + 1, "00:00", 25 * hour + 1),
            (10 * hour, "00:00", 30 * hour),
            (11 * hour, "12:00", (13 + 48 + 1) * hour),
        ] {
            assert_eq!(q.done_in(work, at(now)), done, "{work} at {now}");
        }
        // Minute by minute, it comes to the same.
        for text in ["01:00-06:00", "22:00-07:00", "23:59-00:01"] {
            let q = Quiet::parse(text).unwrap();
            for (work, start) in [(1, 0), (7, 1439), (300, 400), (301, 61), (2000, 1000)] {
                let (mut left, mut minutes) = (work, 0);
                while left > 0 {
                    left -= u64::from(q.begin_in((start + minutes) % 1440 * 60) == 0);
                    minutes += 1;
                }
                let done = q.done_in(work * 60, start * 60);
                assert_eq!(done, minutes * 60, "{text} {work} {start}");
            }
        }
        let _ = q.done_in(u64::MAX, 0);
        // As someone may have written them in the file.
        for (from, to) in [("x", "06:00"), ("06:00", ""), ("05:00", "05:00")] {
            let odd = Quiet {
                from: from.into(),
                to: to.into(),
            };
            assert_eq!((odd.begin_in(5), odd.done_in(9, 5)), (0, 9));
        }
    }

    #[test]
    fn within_a_day() {
        let q = Quiet {
            from: "12:00".into(),
            to: "13:30".into(),
        };
        let quiet = |now| quiet_for(Some(&q), Level::Warning, at(now));
        assert_eq!(quiet("11:59"), None);
        assert_eq!(quiet("12:00"), Some(5400));
        assert_eq!(quiet("13:29"), Some(60));
        assert_eq!(quiet("13:30"), None);
    }

    #[test]
    fn information_once_a_day() {
        let q = Quiet {
            from: "22:00".into(),
            to: "07:00".into(),
        };
        let w = |digest, level, now| wait(Some(&q), digest, level, at(now));
        assert_eq!(w(Some("18:00"), Level::Info, "17:00"), Some(3600));
        assert_eq!(w(Some("18:00"), Level::Info, "19:00"), Some(23 * 3600));
        assert_eq!(w(Some("18:00"), Level::Warning, "17:00"), None);
        assert_eq!(w(Some("18:00"), Level::Alert, "23:00"), None);
        // A digest set for the quiet hours comes when they end.
        assert_eq!(w(Some("06:00"), Level::Info, "05:00"), Some(2 * 3600));
        assert_eq!(w(None, Level::Info, "12:00"), None);
    }

    #[test]
    fn times_are_checked() {
        let q = |from: &str, to: &str| Quiet {
            from: from.into(),
            to: to.into(),
        };
        assert!(check(Some(&q("22:00", "07:00")), Some("08:00")).is_ok());
        assert!(check(Some(&q("22:00", "22:00")), None).is_err());
        assert!(check(Some(&q("22:00", "7")), None).is_err());
        assert!(check(None, Some("25:00")).is_err());
        assert!(check(None, None).is_ok());
    }
}

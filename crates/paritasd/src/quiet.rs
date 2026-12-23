//! When notifications are sent: quiet hours, during which only alerts are,
//! and a time of day at which the information of a day is sent together.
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
    let (from, to) = (seconds(&q.from).ok()?, seconds(&q.to).ok()?);
    // In them, their end comes before their next beginning.
    let end = until(now, to);
    (end > 0 && (until(now, from) == 0 || end < until(now, from))).then_some(end)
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

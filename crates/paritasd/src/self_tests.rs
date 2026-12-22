//! The schedule of the disks' SMART self-tests.
//!
//! An extended self-test reads a disk's whole surface by itself, so failing
//! sectors are found before a rebuild needs them, also where the array does
//! not reach (a parity check reads its data region). Each disk of the array
//! is tested every so many days, one disk at a time, and never while the
//! array checks or rebuilds. When each is due is kept by serial number, so
//! it follows the disk.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Mutex;

/// The days between a disk's tests at first.
pub const DEFAULT_DAYS: u32 = 90;
/// The most there can be.
pub const MAX_DAYS: u32 = 365;
/// A disk seen for the first time is tested after this many days, and the
/// next new one a day later, so that not all are due at once.
const FIRST: u64 = 7;
const DAY: u64 = 86_400;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Book {
    #[serde(default = "default_days")]
    every_days: u32,
    /// When each disk is next due, by serial number, in seconds since 1970.
    #[serde(default)]
    due: BTreeMap<String, u64>,
}

fn default_days() -> u32 {
    DEFAULT_DAYS
}

/// The schedule.
#[derive(Debug)]
pub struct Schedule {
    file: Option<PathBuf>,
    book: Mutex<Book>,
}

impl Default for Schedule {
    fn default() -> Schedule {
        Schedule::new(None)
    }
}

impl Schedule {
    /// The schedule kept in `file` (`None`: nowhere).
    pub fn new(file: Option<PathBuf>) -> Schedule {
        let book = file
            .as_deref()
            .and_then(crate::record::load)
            .unwrap_or(Book {
                every_days: DEFAULT_DAYS,
                due: BTreeMap::new(),
            });
        Schedule {
            file,
            book: Mutex::new(book),
        }
    }

    /// The days between a disk's tests; 0 for none.
    pub fn every_days(&self) -> u32 {
        self.book.lock().unwrap().every_days
    }

    /// Sets the days between a disk's tests (0 for none); a disk due later
    /// than that is due then.
    pub fn set(&self, days: u32, now: u64) -> Result<String, String> {
        if days > MAX_DAYS || (1..7).contains(&days) {
            return Err(format!("from 7 to {MAX_DAYS} days, or 0 for never"));
        }
        let mut book = self.book.lock().unwrap();
        book.every_days = days;
        let latest = now + u64::from(days) * DAY;
        for due in book.due.values_mut() {
            *due = (*due).min(latest);
        }
        self.save(&book)?;
        Ok(if days == 0 {
            "the disks are no longer tested on a schedule".into()
        } else {
            format!("each disk tests itself every {days} days")
        })
    }

    /// Which of the disks with these serial numbers is to be tested `now`,
    /// if any: the one longest due. New ones get their date.
    pub fn next(&self, serials: &[String], now: u64) -> Option<String> {
        let mut book = self.book.lock().unwrap();
        if book.every_days == 0 {
            return None;
        }
        let new: Vec<&String> = serials
            .iter()
            .filter(|s| !book.due.contains_key(*s))
            .collect();
        if !new.is_empty() {
            let first = book.due.values().copied().max().unwrap_or(0);
            let mut at = (now + FIRST * DAY).max((first + DAY).min(now + 30 * DAY));
            for s in new {
                book.due.insert(s.clone(), at);
                at += DAY;
            }
            let _ = self.save(&book);
        }
        serials
            .iter()
            .filter(|s| book.due[*s] <= now)
            .min_by_key(|s| book.due[*s])
            .cloned()
    }

    /// Notes that the disk with `serial` was tested `now` (or cannot be).
    pub fn tested(&self, serial: &str, now: u64) {
        let mut book = self.book.lock().unwrap();
        let due = now + u64::from(book.every_days.max(1)) * DAY;
        book.due.insert(serial.into(), due);
        let _ = self.save(&book);
    }

    fn save(&self, book: &Book) -> Result<(), String> {
        let Some(file) = &self.file else {
            return Ok(());
        };
        let text = serde_json::to_vec_pretty(book).expect("serialises");
        crate::record::save(file, &text).map_err(|e| {
            let e = format!("{}: {e}", file.display());
            eprintln!("paritasd: {e}");
            e
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_at_a_time_and_kept() {
        let file = std::env::temp_dir().join(format!("paritas-tests-{}", std::process::id()));
        let _ = std::fs::remove_file(&file);
        let s = Schedule::new(Some(file.clone()));
        let disks = ["a".to_string(), "b".to_string()];
        let day = |d: u64| 1_000_000_000 + d * DAY;
        assert_eq!(s.next(&disks, day(0)), None, "new disks wait a week");
        assert_eq!(s.next(&disks, day(6)), None);
        assert_eq!(s.next(&disks, day(7)).as_deref(), Some("a"));
        s.tested("a", day(7));
        assert_eq!(s.next(&disks, day(7)), None);
        // Kept over a restart.
        let s = Schedule::new(Some(file.clone()));
        assert_eq!(s.next(&disks, day(8)).as_deref(), Some("b"));
        s.tested("b", day(8));
        assert_eq!(s.next(&disks, day(96)), None);
        assert_eq!(s.next(&disks, day(98)).as_deref(), Some("a"), "longest due");
        // A disk that is gone is not waited for.
        assert_eq!(s.next(&disks[1..], day(98)).as_deref(), Some("b"));
        // Sooner takes effect at once; never, too.
        s.tested("a", day(98));
        s.tested("b", day(98));
        assert!(s.set(3, day(98)).is_err() && s.set(400, day(98)).is_err());
        s.set(30, day(98)).unwrap();
        assert_eq!(s.next(&disks, day(128)).as_deref(), Some("a"));
        s.set(0, day(98)).unwrap();
        assert_eq!(s.next(&disks, day(500)), None);
        assert_eq!(Schedule::new(Some(file.clone())).every_days(), 0);
        std::fs::remove_file(&file).unwrap();
    }
}

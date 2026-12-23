//! Parity checks run by the server while the array is served (design doc
//! §8): the one in progress, its schedule, and the history of past checks,
//! kept in a file so a check resumes after a restart.
//!
//! The server checks one region at a time between other work (see
//! [`crate::serve`]); this module only keeps the books.

use paritas_core::engine::ops::{CheckPolicy, CheckReport};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Mutex;

/// Checks kept in the history.
const HISTORY: usize = 50;

/// Days between scheduled checks unless set otherwise.
pub const DEFAULT_EVERY_DAYS: u32 = 30;

/// What a check does about mismatches.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Policy {
    /// Count and attribute them; change nothing.
    #[default]
    Report,
    /// Rewrite parity to match the data.
    Rewrite,
    /// Fix the member identified as corrupt, data or parity; elsewhere
    /// rewrite parity.
    Repair,
}

impl Policy {
    /// The engine's policy.
    pub fn engine(self) -> CheckPolicy {
        match self {
            Policy::Report => CheckPolicy::Report,
            Policy::Rewrite => CheckPolicy::RewriteParity,
            Policy::Repair => CheckPolicy::Repair,
        }
    }

    /// Parses `report`, `rewrite` or `repair`.
    pub fn parse(s: &str) -> Result<Policy, String> {
        match s {
            "report" => Ok(Policy::Report),
            "rewrite" => Ok(Policy::Rewrite),
            "repair" => Ok(Policy::Repair),
            _ => Err(format!(
                "{s:?} is not a check policy: report, rewrite or repair"
            )),
        }
    }
}

/// A check in progress.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Running {
    /// The array checked.
    pub array_uuid: String,
    /// When it started (Unix seconds).
    pub started: u64,
    /// Whether the schedule started it (otherwise a person did).
    pub scheduled: bool,
    /// What it does about mismatches.
    pub policy: Policy,
    /// Bytes checked so far: it goes on from here.
    pub position: u64,
    /// Bytes to check.
    pub total: u64,
    /// Whether it is paused.
    pub paused: bool,
    /// Milliseconds spent checking so far (not counting pauses).
    pub millis: u64,
    /// What it found so far.
    pub found: Found,
}

/// What a check found.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Found {
    /// Bytes compared against at least one parity disk.
    pub checked: u64,
    /// Bytes where parity disagreed with the data.
    pub mismatched: u64,
    /// Mismatched bytes put down to one disk, by name.
    pub attributed: BTreeMap<String, u64>,
    /// Mismatched bytes not put down to one disk.
    pub unattributed: u64,
    /// Bytes that could not be checked (data disks there unavailable).
    pub skipped: u64,
    /// Where the mismatches are: the first of them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub places: Vec<Place>,
    /// Whether there are more places.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub more_places: bool,
}

/// A place where parity disagreed with the data: bytes of the data disks,
/// at the same position on each.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Place {
    /// The disk found wrong there, by name, if that could be told.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disk: Option<String>,
    /// The first byte.
    pub from: u64,
    /// The byte after the last.
    pub to: u64,
}

/// The most places kept of a check: they are on the USB stick.
const MOST_PLACES: usize = 100;

impl Found {
    /// Adds a region's report.
    pub fn add(&mut self, r: &CheckReport) {
        self.checked += r.checked;
        self.mismatched += r.mismatched;
        self.unattributed += r.unattributed;
        for (m, n) in &r.attributed {
            *self
                .attributed
                .entry(crate::names::member_name(*m))
                .or_default() += n;
        }
        self.skipped += r.skipped.iter().map(|s| s.end - s.start).sum::<u64>();
        for (range, who) in &r.places {
            let disk = who.map(crate::names::member_name);
            // Going on from the step before.
            if let Some(last) = self
                .places
                .last_mut()
                .filter(|p| p.disk == disk && p.to + 4096 >= range.start)
            {
                last.to = last.to.max(range.end);
            } else if self.places.len() < MOST_PLACES {
                self.places.push(Place {
                    disk,
                    from: range.start,
                    to: range.end,
                });
            } else {
                self.more_places = true;
            }
        }
        self.more_places |= r.more_places;
    }
}

/// How a check ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    /// It went through the whole array.
    Finished,
    /// It was cancelled.
    Cancelled,
    /// It stopped on an error.
    Failed,
}

/// A past check.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    /// The array checked.
    pub array_uuid: String,
    /// When it started and ended (Unix seconds).
    pub started: u64,
    /// When it ended.
    pub ended: u64,
    /// Whether the schedule started it.
    pub scheduled: bool,
    /// What it did about mismatches.
    pub policy: Policy,
    /// How it ended.
    pub outcome: Outcome,
    /// Why it failed, if it did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Seconds spent checking.
    pub seconds: u64,
    /// What it found.
    pub found: Found,
    /// The files where it found mismatches, once they were looked up.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub files: Option<crate::damage::Files>,
}

/// Everything kept in the file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Book {
    /// The check in progress.
    #[serde(default)]
    pub running: Option<Running>,
    /// Days between scheduled checks; 0 for none.
    #[serde(default = "default_every")]
    pub every_days: u32,
    /// When the schedule starts the next check (Unix seconds), if it does:
    /// `every_days` after the last check ended, or after the server first
    /// ran with none.
    #[serde(default)]
    pub next_due: Option<u64>,
    /// Past checks, oldest first.
    #[serde(default)]
    pub history: Vec<Record>,
}

fn default_every() -> u32 {
    DEFAULT_EVERY_DAYS
}

impl Default for Book {
    fn default() -> Book {
        Book {
            running: None,
            every_days: DEFAULT_EVERY_DAYS,
            next_due: None,
            history: Vec::new(),
        }
    }
}

/// The check books, kept in a file (or only in memory).
#[derive(Debug)]
pub struct Checks {
    file: Option<PathBuf>,
    book: Mutex<Book>,
    saved: Mutex<Option<std::time::Instant>>,
    /// When saving last failed and said so: said again only after
    /// [`COMPLAIN_EVERY`], as it is tried at every change.
    complained: Mutex<Option<std::time::Instant>>,
    pace: Mutex<Option<Pace>>,
}

/// How fast the check in progress has gone lately, for an estimate of the
/// time left. Kept in memory only: after a restart it is measured again.
#[derive(Debug)]
struct Pace {
    /// The run measured (array and start time).
    run: (String, u64),
    /// When it last went forward.
    last: std::time::Instant,
    /// Bytes a second, smoothed over about [`PACE_WINDOW`].
    rate: f64,
    /// Seconds measured so far.
    measured: f64,
}

/// The time the speed is smoothed over: long enough to ride out bursts of
/// file I/O, short enough to follow the disks' slower inner tracks.
const PACE_WINDOW: f64 = 180.0;

/// A gap between steps longer than this is a pause or a wait (for a
/// rebuild, for missing disks), not a slow step: it is not measured.
const PACE_GAP: f64 = 30.0;

/// Seconds measured before an estimate is given.
const PACE_SURE: f64 = 20.0;

/// How often a check's progress is saved: losing a little of it to a crash
/// only means checking a few minutes of it again, and on Paritas OS each
/// save is a write to the USB stick. A pause, a stop and the end are saved
/// at once.
const SAVE_EVERY: std::time::Duration = std::time::Duration::from_secs(300);

/// How often a record that cannot be saved (a read-only stick) is said so.
const COMPLAIN_EVERY: std::time::Duration = std::time::Duration::from_secs(600);

/// Unix seconds now.
pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

impl Checks {
    /// Books kept in `file` (read now if it exists), or in memory only.
    pub fn new(file: Option<PathBuf>) -> Checks {
        let book = file
            .as_deref()
            .and_then(crate::record::load)
            .unwrap_or_default();
        Checks {
            file,
            book: Mutex::new(book),
            saved: Mutex::new(None),
            complained: Mutex::new(None),
            pace: Mutex::new(None),
        }
    }

    /// A copy of the books.
    pub fn book(&self) -> Book {
        self.book.lock().unwrap().clone()
    }

    /// Changes the books and saves them.
    pub fn change<T>(&self, f: impl FnOnce(&mut Book) -> T) -> T {
        let mut book = self.book.lock().unwrap();
        let out = f(&mut book);
        self.save(&book);
        out
    }

    /// Changes the books, saving them only if they were not saved lately:
    /// for a check's progress.
    pub fn progress<T>(&self, f: impl FnOnce(&mut Book) -> T) -> T {
        let mut book = self.book.lock().unwrap();
        let out = f(&mut book);
        let lately = self
            .saved
            .lock()
            .unwrap()
            .is_some_and(|t| t.elapsed() < SAVE_EVERY);
        if !lately {
            self.save(&book);
        }
        out
    }

    /// Saves the books as they are: a check's latest progress too.
    pub fn save_now(&self) {
        let book = self.book.lock().unwrap();
        self.save(&book);
    }

    fn save(&self, book: &Book) {
        *self.saved.lock().unwrap() = Some(std::time::Instant::now());
        let Some(file) = &self.file else { return };
        let r = serde_json::to_vec_pretty(book)
            .map_err(|e| e.to_string())
            .and_then(|bytes| crate::record::save(file, &bytes).map_err(|e| e.to_string()));
        let mut complained = self.complained.lock().unwrap();
        match r {
            Err(e) if !complained.is_some_and(|t| t.elapsed() < COMPLAIN_EVERY) => {
                eprintln!("paritasd: cannot keep the parity check record: {e}");
                *complained = Some(std::time::Instant::now());
            }
            Err(_) => {}
            Ok(()) => *complained = None,
        }
    }

    /// Starts a check of `array_uuid`, `total` bytes. Refused if one is in
    /// progress.
    pub fn start(
        &self,
        array_uuid: &str,
        total: u64,
        policy: Policy,
        scheduled: bool,
    ) -> Result<(), String> {
        self.change(|b| {
            if b.running.is_some() {
                return Err("a parity check is already in progress".to_string());
            }
            b.running = Some(Running {
                array_uuid: array_uuid.to_string(),
                started: now(),
                scheduled,
                policy,
                total,
                ..Running::default()
            });
            Ok(())
        })
    }

    /// Whether `from` (the check as a step began) is still the check in
    /// progress, where it was: not cancelled meanwhile, and not replaced by
    /// a new one.
    fn same_run(running: Option<&Running>, from: &Running) -> bool {
        running.is_some_and(|r| {
            r.array_uuid == from.array_uuid
                && r.started == from.started
                && r.policy == from.policy
                && r.position == from.position
        })
    }

    /// Records a step of the check `from` (as it was when the step began):
    /// it goes on at `next`, `found` adds what it found. Ignored, returning
    /// false, if that check was cancelled or replaced while the step ran.
    pub fn advance(
        &self,
        from: &Running,
        next: u64,
        millis: u64,
        found: impl FnOnce(&mut Found),
    ) -> bool {
        self.progress(|b| {
            if !Self::same_run(b.running.as_ref(), from) {
                return false;
            }
            let r = b.running.as_mut().unwrap();
            let moved = next.min(r.total).saturating_sub(r.position);
            r.position = next.min(r.total);
            found(&mut r.found);
            r.millis += millis;
            self.measure(r, moved);
            true
        })
    }

    /// Counts `moved` bytes just checked into the pace of `run`.
    fn measure(&self, run: &Running, moved: u64) {
        let now = std::time::Instant::now();
        let id = (run.array_uuid.clone(), run.started);
        let mut pace = self.pace.lock().unwrap();
        match pace.as_mut() {
            Some(p) if p.run == id => {
                let gap = now.duration_since(p.last).as_secs_f64();
                p.last = now;
                if gap > PACE_GAP || gap <= 0.0 {
                    return;
                }
                let rate = moved as f64 / gap;
                if p.measured == 0.0 {
                    p.rate = rate;
                } else {
                    let weight = 1.0 - (-gap / PACE_WINDOW).exp();
                    p.rate += weight * (rate - p.rate);
                }
                p.measured += gap;
            }
            _ => {
                *pace = Some(Pace {
                    run: id,
                    last: now,
                    rate: 0.0,
                    measured: 0.0,
                })
            }
        }
    }

    /// Seconds the check in progress has left, at its recent speed: `None`
    /// while it is paused, or has not gone long enough to tell.
    pub fn seconds_left(&self) -> Option<u64> {
        let book = self.book();
        let run = book.running.as_ref()?;
        if run.paused {
            return None;
        }
        let pace = self.pace.lock().unwrap();
        let p = pace.as_ref()?;
        if p.run != (run.array_uuid.clone(), run.started) || p.measured < PACE_SURE || p.rate <= 0.0
        {
            return None;
        }
        Some((run.total.saturating_sub(run.position) as f64 / p.rate).ceil() as u64)
    }

    /// Ends the check `from` as failed, unless it was cancelled or replaced
    /// while its step ran.
    pub fn fail(&self, from: &Running, error: String) -> Option<Record> {
        if !Self::same_run(self.book().running.as_ref(), from) {
            return None;
        }
        self.end(Outcome::Failed, Some(error))
    }

    /// Pauses (`true`) or resumes the check in progress.
    pub fn pause(&self, paused: bool) -> Result<(), String> {
        self.change(|b| match &mut b.running {
            None => Err("no parity check is in progress".to_string()),
            Some(r) if r.paused == paused => Err(format!(
                "the parity check is already {}",
                if paused { "paused" } else { "running" }
            )),
            Some(r) => {
                r.paused = paused;
                Ok(())
            }
        })
    }

    /// Ends the check in progress, keeping it in the history; returns it.
    pub fn end(&self, outcome: Outcome, error: Option<String>) -> Option<Record> {
        self.change(|b| {
            let r = b.running.take()?;
            let record = Record {
                array_uuid: r.array_uuid,
                started: r.started,
                ended: now(),
                scheduled: r.scheduled,
                policy: r.policy,
                outcome,
                error,
                seconds: r.millis / 1000,
                found: r.found,
                files: None,
            };
            b.history.push(record.clone());
            if b.history.len() > HISTORY {
                b.history.remove(0);
            }
            if outcome == Outcome::Finished && b.every_days > 0 {
                b.next_due = Some(record.ended + u64::from(b.every_days) * 86_400);
            }
            Some(record)
        })
    }

    /// Adds to the record `of` the files where it found mismatches.
    pub fn set_files(&self, of: &Record, files: crate::damage::Files) {
        self.change(|b| {
            let same = |r: &&mut Record| r.array_uuid == of.array_uuid && r.started == of.started;
            if let Some(r) = b.history.iter_mut().rev().find(same) {
                r.files = Some(files);
            }
        });
    }

    /// Sets the days between scheduled checks (0 for none); the next is
    /// due that long after the last finished check, or from now.
    pub fn set_every(&self, days: u32) {
        self.change(|b| {
            b.every_days = days;
            let last = b
                .history
                .iter()
                .rev()
                .find(|r| r.outcome == Outcome::Finished)
                .map_or_else(now, |r| r.ended);
            b.next_due = (days > 0).then(|| last + u64::from(days) * 86_400);
        });
    }

    /// Whether the schedule wants a check started now. Without a due date
    /// yet (the first time), sets one. Asked between every two steps of
    /// the server's work, so the books are saved only when it sets one:
    /// they live on the USB stick.
    pub fn due(&self) -> bool {
        let mut book = self.book.lock().unwrap();
        if book.running.is_some() || book.every_days == 0 {
            return false;
        }
        match book.next_due {
            Some(t) => t <= now(),
            None => {
                book.next_due = Some(now() + u64::from(book.every_days) * 86_400);
                self.save(&book);
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The time left comes from the recent speed, and only once measured
    /// for a while; none while paused.
    #[test]
    fn time_left() {
        let checks = Checks::new(None);
        checks.start("a", 1_000_000, Policy::Report, false).unwrap();
        let run = checks.book().running.unwrap();
        assert!(checks.advance(&run, 100_000, 10, |_| {}));
        assert_eq!(checks.seconds_left(), None, "nothing measured yet");
        {
            let mut pace = checks.pace.lock().unwrap();
            let p = pace.as_mut().unwrap();
            p.rate = 1000.0;
            p.measured = PACE_SURE / 2.0;
        }
        assert_eq!(checks.seconds_left(), None, "not long enough to tell");
        checks.pace.lock().unwrap().as_mut().unwrap().measured = PACE_SURE;
        assert_eq!(checks.seconds_left(), Some(900));
        checks.pause(true).unwrap();
        assert_eq!(checks.seconds_left(), None, "paused");
    }

    #[test]
    fn a_check_runs_and_is_kept() {
        let dir = std::env::temp_dir().join(format!("paritas-checks-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("checks.json");
        let _ = std::fs::remove_file(&file);
        let checks = Checks::new(Some(file.clone()));
        assert!(!checks.due(), "the first time sets a due date");
        assert!(checks.book().next_due.is_some());
        // Asking again changes nothing, so writes nothing: the books are
        // on the USB stick, and the server asks between every two steps.
        std::fs::remove_file(&file).unwrap();
        assert!(!checks.due());
        assert!(
            !file.exists(),
            "asking whether a check is due wrote the books"
        );
        checks.change(|_| {});
        checks.start("a", 100, Policy::Report, false).unwrap();
        assert!(checks.start("a", 100, Policy::Report, false).is_err());
        checks.pause(true).unwrap();
        assert!(checks.pause(true).is_err());
        checks.change(|b| {
            let r = b.running.as_mut().unwrap();
            r.position = 40;
            r.found.mismatched = 3;
        });
        // Kept across a restart.
        let again = Checks::new(Some(file.clone()));
        let r = again.book().running.unwrap();
        assert_eq!((r.position, r.paused, r.found.mismatched), (40, true, 3));
        let done = again.end(Outcome::Finished, None).unwrap();
        assert_eq!(done.found.mismatched, 3);
        let book = again.book();
        assert!(book.running.is_none());
        assert_eq!(book.history.len(), 1);
        assert!(book.next_due.unwrap() >= done.ended + 29 * 86_400);
        again.set_every(0);
        assert!(again.book().next_due.is_none());
        // A step of a check cancelled while it ran does not touch the next
        // check, nor fail it.
        again.start("a", 100, Policy::Report, false).unwrap();
        again.advance(&again.book().running.unwrap(), 70, 5, |_| {});
        let old = again.book().running.unwrap();
        again.end(Outcome::Cancelled, None);
        again.start("a", 100, Policy::Report, false).unwrap();
        assert!(!again.advance(&old, 90, 5, |f| f.mismatched = 1));
        assert!(again.fail(&old, "gone".into()).is_none());
        let fresh = again.book().running.unwrap();
        assert_eq!((fresh.position, fresh.found.mismatched), (0, 0));
        assert!(again.advance(&fresh, 10, 5, |_| {}));
        assert_eq!(again.book().running.unwrap().position, 10);
        again.end(Outcome::Cancelled, None);
        assert!(!again.due());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

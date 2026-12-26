//! Transfers on a schedule: a [`Transfer`](crate::transfers::Transfer) done
//! at a time of day, on the days chosen, with how the last ones went, and a
//! notification when one fails. This server's settings can be sent the same
//! way: a second copy of what the boot stick holds.
//!
//! One that was due while the server was off is done once it is back, and so
//! is one that the server's stop cut short.
//!
//! The password for the other computer has to be kept for this, with the
//! settings on the boot stick, which only root can read; a connection with
//! this server's own SSH key needs none.

use crate::transfers::{Direction, Existing, Transfer};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Mutex;

/// How many past runs are kept of each.
const RUNS: usize = 20;
/// The most plans.
const MOST: usize = 50;

/// What is copied.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum What {
    /// Files, as the transfer has it.
    #[default]
    Files,
    /// This server's settings, as a backup of the boot stick has them.
    Settings,
}

/// A transfer done on a schedule.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plan {
    /// Its name.
    pub name: String,
    /// What is copied.
    #[serde(default)]
    pub what: What,
    /// From where to where, with the password if it needs one.
    pub transfer: Transfer,
    /// The days it is done on, 0 for Monday to 6 for Sunday; every day if
    /// none is named.
    #[serde(default)]
    pub days: Vec<u8>,
    /// The time of day: `02:30`.
    pub at: String,
    /// Whether it waits: nothing is done until it goes on.
    #[serde(default)]
    pub paused: bool,
}

/// How a run ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Ended {
    /// All was copied, or there already.
    Done,
    /// It failed.
    Failed,
    /// Someone cancelled it.
    Cancelled,
    /// The server stopped meanwhile: it is done again once it is back.
    CutShort,
}

/// One time it was done.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Run {
    /// When it started, in seconds since 1970.
    pub started: u64,
    /// When it ended.
    pub ended: u64,
    /// How.
    pub result: Ended,
    /// What there is to say of it.
    pub message: String,
    /// The bytes copied.
    pub bytes: u64,
}

/// What is known of a plan's past.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Past {
    /// The last day whose turn was taken, or that needs none.
    day: i64,
    /// The last runs, the newest first.
    runs: Vec<Run>,
}

/// A plan, as shown: without its password.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanInfo {
    /// It.
    pub plan: Plan,
    /// Whether a password is kept for it.
    pub password_kept: bool,
    /// Whether it is under way.
    pub running: bool,
    /// How many days from now it is done next, 0 for today; `None` if it is
    /// paused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_in_days: Option<u32>,
    /// The last runs, the newest first.
    pub runs: Vec<Run>,
}

/// A moment by the server's clock and time zone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Local {
    /// The day, counted from 1 January 1970.
    pub day: i64,
    /// The time of day.
    pub time: (u8, u8),
}

impl Local {
    /// Day `day`'s place in the week, 0 for Monday.
    fn weekday(day: i64) -> u8 {
        // 1 January 1970 was a Thursday.
        (day + 3).rem_euclid(7) as u8
    }
}

impl Plan {
    /// Checks, and tidies, what the user gave.
    pub fn check(&mut self) -> Result<(), String> {
        self.name = self.name.trim().to_string();
        if self.name.is_empty() || self.name.len() > 60 || self.name.chars().any(char::is_control) {
            return Err("give it a name of up to 60 characters".into());
        }
        crate::cache::parse_time(&self.at)?;
        self.days.sort_unstable();
        self.days.dedup();
        if self.days.iter().any(|d| *d > 6) {
            return Err("days go from 0, Monday, to 6, Sunday".into());
        }
        if self.days.len() == 7 {
            self.days.clear();
        }
        if self.what == What::Settings {
            let t = &mut self.transfer;
            t.direction = Direction::Put;
            t.existing = Existing::Replace;
            t.all = false;
            t.names = vec![settings_file(0)];
            (t.place, t.path) = (String::new(), String::new());
        }
        self.transfer.check()?;
        let t = &self.transfer;
        if t.remote.protocol.ssh() && t.remote.host_keys.is_empty() {
            return Err("confirm the other computer's host key first".into());
        }
        Ok(())
    }

    /// The day whose turn it is at `now`, if the last one taken is `last`:
    /// today's from its time on, or one missed.
    fn due(&self, last: i64, now: Local) -> Option<i64> {
        due(&self.days, &self.at, last, now)
    }

    /// Days from `now` to its next turn.
    fn next(&self, last: i64, now: Local) -> Option<u32> {
        if self.paused {
            return None;
        }
        next(&self.days, &self.at, last, now)
    }
}

/// Whether day `day` is one of `days`, which are every day if empty.
fn on_day(days: &[u8], day: i64) -> bool {
    days.is_empty() || days.contains(&Local::weekday(day))
}

/// The day whose turn it is at `now`, for what is done on `days` at the time
/// `at`, if the last one taken is `last`: today's from its time on, or one
/// missed.
pub(crate) fn due(days: &[u8], at: &str, last: i64, now: Local) -> Option<i64> {
    let at = crate::cache::parse_time(at).ok()?;
    let last = taken(last, now);
    // More than a week back is the same as a week: once is enough.
    (last.max(now.day - 7) + 1..=now.day)
        .rev()
        .filter(|d| *d < now.day || now.time >= at)
        .find(|d| on_day(days, *d))
}

/// The last day whose turn is taken, once what began at `began` is done: the
/// one that was due then. One that was started by hand takes none that is still
/// to come.
pub(crate) fn turn(days: &[u8], at: &str, last: i64, began: Local) -> i64 {
    due(days, at, last, began).unwrap_or(taken(last, began))
}

/// Days from `now` to its next turn.
pub(crate) fn next(days: &[u8], at: &str, last: i64, now: Local) -> Option<u32> {
    if due(days, at, last, now).is_some() {
        return Some(0);
    }
    let time = crate::cache::parse_time(at).ok()?;
    let last = taken(last, now);
    (0..=7).find(|n| {
        let day = now.day + i64::from(*n);
        on_day(days, day) && day > last && (*n > 0 || now.time < time)
    })
}

/// The last day whose turn is taken, of `last`, which was kept: one well in the
/// future was taken while the clock was wrong, and is yesterday instead. By a
/// day it can be after a change of the time zone.
fn taken(last: i64, now: Local) -> i64 {
    if last > now.day + 1 {
        now.day - 1
    } else {
        last
    }
}

/// The name a backup of the settings is sent by on day `day`: one for each
/// day of the week, so that there are up to seven, and the oldest is
/// replaced.
pub fn settings_file(day: i64) -> String {
    let names = [
        "monday",
        "tuesday",
        "wednesday",
        "thursday",
        "friday",
        "saturday",
        "sunday",
    ];
    format!(
        "paritas-settings-{}.tar",
        names[usize::from(Local::weekday(day))]
    )
}

/// The plans, and how they went.
#[derive(Debug, Default)]
pub struct Plans {
    /// Where the plans are; `None` where it is not managed.
    file: Option<PathBuf>,
    /// Where their past is.
    past_file: Option<PathBuf>,
    past: Mutex<BTreeMap<String, Past>>,
    running: Mutex<Vec<String>>,
}

impl Plans {
    /// The plans in `file`, and their past in `past_file`.
    pub fn new(file: Option<PathBuf>, past_file: Option<PathBuf>) -> Plans {
        let past = past_file
            .as_deref()
            .and_then(crate::record::load)
            .unwrap_or_default();
        Plans {
            file,
            past_file,
            past: Mutex::new(past),
            running: Mutex::default(),
        }
    }

    fn all(&self) -> Vec<Plan> {
        self.file
            .as_deref()
            .and_then(crate::record::load)
            .unwrap_or_default()
    }

    fn keep(&self, mut all: Vec<Plan>) -> Result<(), String> {
        let file = self.file.as_deref().ok_or(crate::transfers::NOT_MANAGED)?;
        all.sort_by_key(|p| p.name.to_lowercase());
        let text = serde_json::to_vec_pretty(&all).expect("serialises");
        crate::record::save(file, &text).map_err(|e| format!("{}: {e}", file.display()))
    }

    fn keep_past(&self, past: &BTreeMap<String, Past>) {
        if let Some(file) = &self.past_file {
            let text = serde_json::to_vec_pretty(past).expect("serialises");
            if let Err(e) = crate::record::save(file, &text) {
                eprintln!("paritasd: {}: {e}", file.display());
            }
        }
    }

    /// The plan `name`, with its password.
    pub fn get(&self, name: &str) -> Result<Plan, String> {
        self.all()
            .into_iter()
            .find(|p| p.name == name)
            .ok_or_else(|| format!("there is no scheduled transfer {name}"))
    }

    /// Them all, as shown.
    pub fn list(&self, now: Local) -> Vec<PlanInfo> {
        let past = self.past.lock().unwrap();
        let running = self.running.lock().unwrap();
        self.all()
            .into_iter()
            .map(|mut plan| {
                let known = past.get(&plan.name).cloned().unwrap_or_default();
                PlanInfo {
                    password_kept: plan.transfer.password.take().is_some(),
                    running: running.contains(&plan.name),
                    next_in_days: plan.next(known.day, now),
                    runs: known.runs,
                    plan,
                }
            })
            .collect()
    }

    /// Keeps `plan`, in place of one by its name. Without a password, the
    /// one kept for the same user of the same computer stays.
    pub fn save(&self, mut plan: Plan, now: Local) -> Result<String, String> {
        plan.check()?;
        let mut all = self.all();
        let old = all
            .iter()
            .position(|p| p.name == plan.name)
            .map(|i| all.remove(i));
        if all.len() >= MOST {
            return Err(format!("at most {MOST} transfers are scheduled"));
        }
        let given = plan.transfer.password.take().filter(|p| !p.is_empty());
        plan.transfer.password = given.or_else(|| {
            let was = &old.as_ref()?.transfer;
            let who = |t: &Transfer| {
                let r = &t.remote;
                (
                    r.protocol,
                    r.host.clone(),
                    r.port,
                    r.user.clone(),
                    r.domain.clone(),
                )
            };
            (who(was) == who(&plan.transfer)).then(|| was.password.clone())?
        });
        let name = plan.name.clone();
        let words = plan.when();
        {
            // The first turn is the next one to come, also after it changed.
            let mut past = self.past.lock().unwrap();
            let at = crate::cache::parse_time(&plan.at)?;
            let known = past.entry(name.clone()).or_default();
            known.day = if now.time >= at { now.day } else { now.day - 1 };
            self.keep_past(&past);
        }
        all.push(plan);
        self.keep(all)?;
        Ok(format!("{name} is done {words}"))
    }

    /// Forgets the plan `name`. One under way goes on to its end.
    pub fn forget(&self, name: &str) -> Result<String, String> {
        self.get(name)?;
        let mut all = self.all();
        all.retain(|p| p.name != name);
        self.keep(all)?;
        let mut past = self.past.lock().unwrap();
        past.remove(name);
        self.keep_past(&past);
        Ok(format!("{name} is not done any more: what it copied stays"))
    }

    /// The plans whose turn it is.
    pub fn due(&self, now: Local) -> Vec<Plan> {
        let past = self.past.lock().unwrap();
        let running = self.running.lock().unwrap();
        self.all()
            .into_iter()
            .filter(|p| !p.paused && !running.contains(&p.name))
            // One without a past was copied here by hand, or its record is
            // lost: its next turn is the first.
            .filter(|p| {
                past.get(&p.name)
                    .is_some_and(|k| p.due(k.day, now).is_some())
            })
            .collect()
    }

    /// Notes that `name` starts; `false` if it is under way already.
    pub fn begin(&self, name: &str) -> bool {
        let mut running = self.running.lock().unwrap();
        if running.iter().any(|r| r == name) {
            return false;
        }
        running.push(name.to_string());
        true
    }

    /// Notes how `name` went, and says what to tell of it, if anything:
    /// whether it is bad news, a subject and the text. `began` is when it did:
    /// one that goes on past midnight has not had the next day's turn.
    pub fn end(&self, name: &str, run: Run, began: Local) -> Option<(bool, String, String)> {
        self.running.lock().unwrap().retain(|r| r != name);
        // Forgotten meanwhile.
        let plan = self.get(name).ok()?;
        let mut past = self.past.lock().unwrap();
        let known = past.entry(name.to_string()).or_default();
        let failed_before = known
            .runs
            .iter()
            .find(|r| matches!(r.result, Ended::Done | Ended::Failed))
            .is_some_and(|r| r.result == Ended::Failed);
        if run.result != Ended::CutShort {
            known.day = turn(&plan.days, &plan.at, known.day, began);
        }
        let told = match run.result {
            Ended::Failed => Some((
                true,
                format!("The transfer {name} failed"),
                format!("{}. It is tried again at its next time.", run.message),
            )),
            Ended::Done if failed_before => Some((
                false,
                format!("The transfer {name} works again"),
                run.message.clone(),
            )),
            _ => None,
        };
        known.runs.insert(0, run);
        known.runs.truncate(RUNS);
        self.keep_past(&past);
        told
    }
}

impl Plan {
    /// When it is done, in words: `every Monday and Friday at 02:30`.
    pub fn when(&self) -> String {
        const DAYS: [&str; 7] = [
            "Monday",
            "Tuesday",
            "Wednesday",
            "Thursday",
            "Friday",
            "Saturday",
            "Sunday",
        ];
        let days: Vec<String> = self
            .days
            .iter()
            .filter_map(|d| DAYS.get(usize::from(*d)))
            .map(|d| d.to_string())
            .collect();
        let days = if days.is_empty() {
            "day".to_string()
        } else {
            crate::names::list(&days)
        };
        format!("every {days} at {}", self.at)
    }
}

/// Now, by the server's clock and time zone.
#[cfg(target_os = "linux")]
pub fn local_now() -> Local {
    unsafe extern "C" {
        fn tzset();
    }
    // SAFETY: tzset reads the time zone; localtime_r fills the struct.
    let (now, tm) = unsafe {
        tzset();
        let now = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&now, &mut tm);
        (now, tm)
    };
    #[allow(clippy::useless_conversion)]
    let there = i64::from(now) + i64::from(tm.tm_gmtoff);
    Local {
        day: there.div_euclid(86_400),
        time: (tm.tm_hour as u8, tm.tm_min as u8),
    }
}

/// Now, in UTC.
#[cfg(not(target_os = "linux"))]
pub fn local_now() -> Local {
    let now = crate::notify::now();
    Local {
        day: (now / 86_400) as i64,
        time: ((now / 3600 % 24) as u8, (now / 60 % 60) as u8),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transfers::{Protocol, Remote};

    /// 21 December 2026, a Monday.
    const MONDAY: i64 = 20_808;

    fn at(day: i64, h: u8, m: u8) -> Local {
        Local { day, time: (h, m) }
    }

    fn plan(name: &str, days: &[u8]) -> Plan {
        Plan {
            name: name.into(),
            transfer: Transfer {
                remote: Remote {
                    protocol: Protocol::Smb,
                    host: "nas.example".into(),
                    user: "me".into(),
                    ..Remote::default()
                },
                password: Some("secret".into()),
                remote_path: "backup".into(),
                place: "share/media".into(),
                all: true,
                ..Transfer::default()
            },
            days: days.to_vec(),
            at: "02:30".into(),
            ..Plan::default()
        }
    }

    /// One of ten in the evening that ends after midnight is done again the next
    /// evening, and one that was missed does not take the coming one's turn.
    #[test]
    fn each_night_has_its_own_turn() {
        let at = |day, hour| Local {
            day,
            time: (hour, 0),
        };
        let every: [u8; 0] = [];
        let night = "22:00";
        assert_eq!(due(&every, night, 99, at(100, 22)), Some(100));
        // It began at ten on day 100, however long it took.
        let last = turn(&every, night, 99, at(100, 22));
        assert_eq!(last, 100);
        assert_eq!(due(&every, night, last, at(101, 1)), None);
        assert_eq!(due(&every, night, last, at(101, 22)), Some(101));
        // The server was off that evening: done the next morning, and again in
        // the evening.
        assert_eq!(due(&every, night, last, at(102, 8)), Some(101));
        let last = turn(&every, night, last, at(102, 8));
        assert_eq!(last, 101);
        assert_eq!(due(&every, night, last, at(102, 22)), Some(102));
        // Started by hand at noon: the evening's is still to come.
        assert_eq!(turn(&every, night, 101, at(102, 12)), 101);
    }

    #[test]
    fn whose_turn_it_is() {
        assert_eq!(Local::weekday(MONDAY), 0);
        assert_eq!(Local::weekday(-1), 2, "the last day of 1969, a Wednesday");
        let daily = plan("x", &[]);
        assert_eq!(daily.due(MONDAY - 1, at(MONDAY, 2, 29)), None);
        assert_eq!(daily.due(MONDAY - 1, at(MONDAY, 2, 30)), Some(MONDAY));
        assert_eq!(daily.due(MONDAY, at(MONDAY, 23, 0)), None, "once a day");
        // Off for days: once, for the last one missed.
        assert_eq!(daily.due(MONDAY - 5, at(MONDAY, 1, 0)), Some(MONDAY - 1));
        assert_eq!(daily.due(0, at(MONDAY, 1, 0)), Some(MONDAY - 1));
        assert_eq!(
            daily.due(MONDAY + 1, at(MONDAY, 3, 0)),
            None,
            "the clock went back"
        );
        // It was a year ahead: not a year without a turn, nor one too many.
        let ahead = turn(&daily.days, &daily.at, MONDAY, at(MONDAY + 365, 2, 30));
        assert_eq!(daily.due(ahead, at(MONDAY + 1, 1, 0)), None);
        assert_eq!(daily.next(ahead, at(MONDAY + 1, 1, 0)), Some(0));
        assert_eq!(daily.due(ahead, at(MONDAY + 1, 2, 30)), Some(MONDAY + 1));
        let by_hand = turn(&daily.days, &daily.at, ahead, at(MONDAY + 1, 1, 0));
        assert_eq!(daily.due(by_hand, at(MONDAY + 1, 2, 30)), Some(MONDAY + 1));
        let two = plan("x", &[0, 4]);
        assert_eq!(two.due(MONDAY, at(MONDAY + 3, 12, 0)), None);
        assert_eq!(two.due(MONDAY, at(MONDAY + 4, 2, 30)), Some(MONDAY + 4));
        assert_eq!(
            two.due(MONDAY, at(MONDAY + 6, 0, 0)),
            Some(MONDAY + 4),
            "missed"
        );
        // The next one.
        assert_eq!(two.next(MONDAY, at(MONDAY, 3, 0)), Some(4));
        assert_eq!(two.next(MONDAY - 1, at(MONDAY, 1, 0)), Some(0));
        assert_eq!(two.next(MONDAY + 4, at(MONDAY + 4, 5, 0)), Some(3));
        assert_eq!(plan("x", &[0]).next(MONDAY, at(MONDAY, 3, 0)), Some(7));
        assert_eq!(
            Plan {
                paused: true,
                ..daily
            }
            .next(0, at(MONDAY, 3, 0)),
            None
        );
        assert_eq!(two.when(), "every Monday and Friday at 02:30");
        assert_eq!(settings_file(MONDAY), "paritas-settings-monday.tar");
    }

    #[test]
    fn what_is_refused() {
        assert_eq!(plan("a", &[6, 0, 0]).check(), Ok(()));
        let with = |f: &dyn Fn(&mut Plan)| {
            let mut p = plan("a", &[]);
            f(&mut p);
            p.check()
        };
        assert!(with(&|p| p.name = " ".into()).is_err());
        assert!(with(&|p| p.days = vec![7]).is_err());
        assert!(with(&|p| p.at = "25:00".into()).is_err());
        assert!(
            with(&|p| p.transfer.remote_path = String::new()).is_err(),
            "no share"
        );
        assert!(with(&|p| (p.transfer.all, p.transfer.names) = (false, vec![])).is_err());
        let mut p = plan("a", &[]);
        p.transfer.remote.protocol = Protocol::Sftp;
        assert!(p.check().unwrap_err().contains("host key"));
        // The settings go one way only, whatever was said.
        let mut p = plan("a", &[0, 1, 2, 3, 4, 5, 6]);
        p.what = What::Settings;
        p.transfer.direction = Direction::Get;
        p.transfer.existing = Existing::Skip;
        p.check().unwrap();
        assert!(p.days.is_empty(), "every day");
        assert_eq!(p.transfer.direction, Direction::Put);
        assert_eq!(p.transfer.existing, Existing::Replace);
        assert_eq!(p.transfer.place, "");
    }

    #[test]
    fn kept_with_how_they_went() {
        let dir = std::env::temp_dir().join(format!("paritas-plans-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let open = || Plans::new(Some(dir.join("plans.json")), Some(dir.join("past.json")));
        let p = open();
        assert!(
            Plans::default()
                .save(plan("a", &[]), at(MONDAY, 3, 0))
                .is_err()
        );
        let said = p.save(plan("photos", &[]), at(MONDAY, 3, 0)).unwrap();
        assert_eq!(said, "photos is done every day at 02:30");
        assert!(
            p.due(at(MONDAY, 3, 0)).is_empty(),
            "today's time has passed"
        );
        let tuesday = at(MONDAY + 1, 2, 31);
        assert_eq!(p.due(tuesday).len(), 1);
        let shown = &p.list(tuesday)[0];
        assert!(shown.password_kept && shown.plan.transfer.password.is_none());

        // Changed without the password: it stays, for the same user there.
        let mut changed = plan("photos", &[]);
        changed.transfer.password = None;
        changed.at = "05:00".into();
        p.save(changed.clone(), at(MONDAY, 3, 0)).unwrap();
        assert_eq!(
            p.get("photos").unwrap().transfer.password.as_deref(),
            Some("secret")
        );
        assert_eq!(
            p.due(at(MONDAY, 5, 0)).len(),
            1,
            "its new time is still to come"
        );
        changed.transfer.remote.host = "other.example".into();
        p.save(changed, at(MONDAY, 6, 0)).unwrap();
        assert_eq!(p.get("photos").unwrap().transfer.password, None);

        // One run at a time; cut short, it is due again, and not told of.
        let run = |result, message: &str| Run {
            started: 1,
            ended: 2,
            result,
            message: message.into(),
            bytes: 3,
        };
        let now = at(MONDAY + 1, 5, 0);
        assert!(p.begin("photos") && !p.begin("photos"));
        assert!(p.due(now).is_empty() && p.list(now)[0].running);
        assert_eq!(p.end("photos", run(Ended::CutShort, "x"), now), None);
        assert_eq!(open().due(now).len(), 1, "over a restart too");
        assert!(p.begin("photos"));
        let (bad, subject, _) = p
            .end("photos", run(Ended::Failed, "no answer"), now)
            .unwrap();
        assert!(bad && subject == "The transfer photos failed");
        assert!(p.due(now).is_empty(), "not again before its next time");
        let (bad, subject, _) = p.end("photos", run(Ended::Done, "2 files"), now).unwrap();
        assert!(!bad && subject == "The transfer photos works again");
        assert_eq!(p.end("photos", run(Ended::Done, "1 file"), now), None);
        for _ in 0..30 {
            p.end("photos", run(Ended::Done, "x"), now);
        }
        assert_eq!(open().list(now)[0].runs.len(), RUNS);
        p.forget("photos").unwrap();
        assert!(p.forget("photos").is_err() && open().list(now).is_empty());
        assert_eq!(p.end("photos", run(Ended::Failed, "x"), now), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

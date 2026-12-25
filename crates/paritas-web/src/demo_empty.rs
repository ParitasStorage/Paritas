//! Emptying a disk in the demo: planned from made-up shares, and moved in
//! under half a minute.

use paritasd::empty::{EmptyStatus, Phase, Planner};
use paritasd::shares::{Allocation, ShareConfig};
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// How long the files take to move.
const TAKES: Duration = Duration::from_secs(20);
const FILES: u64 = 900;

/// The emptying shown, and when it was accepted.
#[derive(Debug, Default)]
pub struct DemoEmpty(Mutex<Option<(EmptyStatus, Instant)>>);

/// The demo's mounted data disks: slot, size, used bytes, and whether it is
/// there (files are not moved to a missing one).
pub type Disks = Vec<(usize, u64, u64, bool)>;

impl DemoEmpty {
    /// How it stands now.
    pub fn status(&self) -> Option<EmptyStatus> {
        let mut state = self.0.lock().unwrap();
        let (s, since) = state.as_mut()?;
        if s.phase == Phase::Moving {
            let part = since.elapsed().as_secs_f64() / TAKES.as_secs_f64();
            if part >= 1.0 {
                (s.files, s.bytes) = (s.plan.files, s.plan.bytes);
                s.current = None;
                s.phase = Phase::Empty;
                s.finished = Some(paritasd::notify::now());
            } else {
                s.files = (s.plan.files as f64 * part) as u64;
                s.bytes = (s.plan.bytes as f64 * part) as u64;
                s.current = Some(format!("media/films/film-{:03}.mkv", s.files + 1));
            }
        }
        Some(s.clone())
    }

    /// Plans, starts or ends it, as the server would.
    pub fn act(
        &self,
        uuid: &str,
        disks: &Disks,
        action: &str,
        disk: Option<&str>,
        to: &[String],
        order: Option<&str>,
    ) -> Result<String, String> {
        let slot_of = |name: &str| {
            let is = |slot: usize| name.replace(' ', "") == format!("disk{}", slot + 1);
            disks
                .iter()
                .map(|(slot, ..)| *slot)
                .find(|slot| is(*slot))
                .ok_or_else(|| format!("{name} is not a mounted data disk"))
        };
        let now = self.status();
        let mut state = self.0.lock().unwrap();
        match (action, now) {
            ("plan", Some(s)) if s.phase == Phase::Moving => {
                Err(format!("{} is being emptied: stop that first", s.disk))
            }
            ("plan", _) => {
                let slot = slot_of(disk.ok_or("name the disk to empty")?)?;
                let to = to
                    .iter()
                    .map(|t| slot_of(t))
                    .collect::<Result<Vec<_>, _>>()?;
                if to.contains(&slot) {
                    return Err("a disk cannot be emptied onto itself".into());
                }
                let order = order.map(Allocation::parse).transpose()?;
                let mut s = EmptyStatus::new(uuid.into(), slot, to, order);
                let slots: Vec<usize> = disks.iter().map(|(slot, ..)| *slot).collect();
                let targets = s.targets(&slots);
                let rooms: Vec<(usize, u64, u64)> = disks
                    .iter()
                    .filter(|(slot, .., here)| *here && targets.contains(slot))
                    .map(|&(slot, bytes, used, _)| (slot, bytes, bytes - used))
                    .collect();
                let used = disks
                    .iter()
                    .find(|(d, ..)| *d == slot)
                    .map_or(0, |(_, _, used, _)| *used);
                let mut planner = Planner::new(&rooms, order);
                for (name, tenths) in [("media", 8), ("backups", 2)] {
                    let share = ShareConfig {
                        name: name.into(),
                        ..ShareConfig::default()
                    };
                    planner.share(&share);
                    let files = if used == 0 { 0 } else { FILES * tenths / 10 };
                    for _ in 0..files {
                        planner.file(&share, Path::new(""), used / FILES, &|_| 0);
                    }
                }
                s.plan = planner.finish(Vec::new());
                s.phase = Phase::Planned;
                let said = format!("looking at the files on {}", s.disk);
                *state = Some((s, Instant::now()));
                Ok(said)
            }
            ("start", Some(s)) if !s.plan.problems.is_empty() => Err(format!(
                "{} cannot be emptied: {}",
                s.disk,
                s.plan.problems.join("; ")
            )),
            ("start", Some(mut s)) if s.phase == Phase::Planned => {
                s.phase = Phase::Moving;
                s.started = Some(paritasd::notify::now());
                let said = format!(
                    "{} is being emptied, in the background, and gets no new files",
                    s.disk
                );
                *state = Some((s, Instant::now()));
                Ok(said)
            }
            ("start", _) => Err("plan it first".into()),
            ("stop", None) => Err("no disk is being emptied".into()),
            ("stop", Some(s)) => {
                *state = None;
                Ok(match s.closed() {
                    true => format!("{} takes new files again", s.disk),
                    false => "the plan was dropped".into(),
                })
            }
            _ => Err(format!(
                "unknown action {action:?}: use plan, start or stop"
            )),
        }
    }
}

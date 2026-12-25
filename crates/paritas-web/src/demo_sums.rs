//! The demo's checksums: one damaged file, and a pass that takes a while.

use paritasd::sums::{Counts, Damaged, Ended, Running, SumsInfo, Wrong};
use std::sync::Mutex;
use std::time::Instant;

struct State {
    info: SumsInfo,
    began: Option<Instant>,
    /// Since when a file is made anew: a few seconds, in the demo.
    mending: Option<Instant>,
}

/// The demo's checksums.
pub struct DemoSums(Mutex<State>);

impl std::fmt::Debug for DemoSums {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DemoSums")
    }
}

const TOTAL: u64 = 6_400 << 30;
const DAY: u64 = 86_400;

impl Default for DemoSums {
    fn default() -> DemoSums {
        let now = paritasd::notify::now();
        DemoSums(Mutex::new(State {
            info: SumsInfo {
                every_days: 90,
                next_due: Some(now + 71 * DAY),
                last: Some(Ended {
                    at: now - 19 * DAY,
                    counts: Counts {
                        same: 183_204,
                        new: 1_377,
                        skipped: 3,
                        bytes: TOTAL,
                    },
                    damaged: 1,
                }),
                damaged: vec![Damaged {
                    path: "/mnt/disk2/photos/2019/lake.jpg".into(),
                    wrong: Wrong::Changed,
                    found: now - 19 * DAY,
                    mending: false,
                    not_mended: None,
                }],
                ..SumsInfo::default()
            },
            began: None,
            mending: None,
        }))
    }
}

impl DemoSums {
    pub fn info(&self) -> SumsInfo {
        let mut s = self.0.lock().unwrap();
        let at = s.began.map_or(0, |b| b.elapsed().as_secs());
        if s.mending.is_some_and(|m| m.elapsed().as_secs() >= 5) {
            s.mending = None;
            s.info.damaged.retain(|d| !d.mending);
        }
        if let Some(r) = s.info.running.as_mut().filter(|r| !r.paused) {
            r.bytes = (at * (900 << 20)).min(TOTAL);
        }
        s.info.clone()
    }

    pub fn act(
        &self,
        action: &str,
        every_days: Option<u32>,
        path: Option<String>,
    ) -> Result<String, String> {
        let none = "the files are not being checked";
        let mut s = self.0.lock().unwrap();
        Ok(match action {
            "start" if s.info.running.is_some() => {
                return Err("the files are being checked already".into());
            }
            "start" => {
                s.began = Some(Instant::now());
                s.info.running = Some(Running {
                    started: paritasd::notify::now(),
                    disk: Some(0),
                    total: TOTAL,
                    ..Running::default()
                });
                "the files are being checked, one disk at a time".into()
            }
            "pause" | "resume" => {
                let r = s.info.running.as_mut().ok_or(none)?;
                r.paused = action == "pause";
                if r.paused { "paused" } else { "it goes on" }.into()
            }
            "cancel" => {
                s.info.running.take().ok_or(none)?;
                "cancelled: it goes on from there the next time".into()
            }
            "schedule" => {
                let days = every_days.ok_or("give the days between")?;
                s.info.every_days = days;
                s.info.next_due =
                    (days > 0).then(|| paritasd::notify::now() + u64::from(days) * DAY);
                if days == 0 {
                    "the files are no longer checked on a schedule".into()
                } else {
                    format!("the files are checked every {days} days")
                }
            }
            "accept" => {
                let path = path.ok_or("name the file")?;
                let before = s.info.damaged.len();
                s.info.damaged.retain(|d| d.path != path);
                if s.info.damaged.len() == before {
                    return Err(format!("{path} is not among the damaged files"));
                }
                "it is taken as it is now, from the next check on".into()
            }
            "mend" => {
                let path = path.ok_or("name the file")?;
                let d = s.info.damaged.iter_mut().find(|d| d.path == path);
                d.ok_or_else(|| format!("{path} is not among the damaged files"))?
                    .mending = true;
                s.mending = Some(Instant::now());
                "it is being made anew from parity: only if that gives its old contents back, it \
                 is written"
                    .into()
            }
            other => return Err(format!("unknown action {other:?}")),
        })
    }
}

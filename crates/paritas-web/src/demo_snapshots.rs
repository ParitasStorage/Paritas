//! The demo's snapshots: of its share `media`, over the last days.

use paritasd::snapshots::{ShareSnapshots, SnapshotInfo, name_of};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const HOUR: u64 = 3600;

/// When those that are there at first were taken, newest first.
pub fn times() -> [u64; 9] {
    let now = paritasd::notify::now() / HOUR * HOUR;
    [0, 1, 2, 3, 20, 26, 50, 74, 170].map(|h| now - h * HOUR)
}

/// The demo's snapshots of `media`; the others have none.
#[derive(Debug)]
pub struct DemoSnapshots(Mutex<State>);

#[derive(Debug)]
struct State {
    /// Their times, newest first, and the names of those made by hand.
    all: Vec<(u64, Option<String>)>,
    /// The one asked for, which takes a moment.
    asked: Option<(Instant, String)>,
}

impl Default for DemoSnapshots {
    fn default() -> DemoSnapshots {
        let mut all: Vec<(u64, Option<String>)> = times().map(|t| (t, None)).into();
        all[4].1 = Some("Before sorting the photos".into());
        DemoSnapshots(Mutex::new(State { all, asked: None }))
    }
}

impl DemoSnapshots {
    pub fn info(&self, share: &str) -> ShareSnapshots {
        if share != "media" {
            return ShareSnapshots::default();
        }
        let mut s = self.0.lock().unwrap();
        if let Some((_, label)) = s
            .asked
            .take_if(|(since, _)| since.elapsed() > Duration::from_secs(2))
        {
            s.all.insert(0, (paritasd::notify::now(), Some(label)));
        }
        ShareSnapshots {
            snapshots: s
                .all
                .iter()
                .map(|(time, label)| SnapshotInfo {
                    time: *time,
                    label: label.clone(),
                    path: format!("/mnt/snapshots/media/{}", name_of(*time)).into(),
                })
                .collect(),
            taking: s.asked.is_some(),
            problem: None,
        }
    }

    pub fn act(
        &self,
        share: &str,
        action: &str,
        label: Option<String>,
        time: Option<u64>,
    ) -> Result<String, String> {
        if share != "media" {
            return Err("the demo has snapshots of its share media only".into());
        }
        let mut s = self.0.lock().unwrap();
        match action {
            "take" => {
                let label = label.filter(|l| !l.is_empty());
                let label = label.unwrap_or_else(|| "made by hand".into());
                s.asked = Some((Instant::now(), label));
                Ok("a snapshot of share media is being taken".into())
            }
            "remove" => {
                let before = s.all.len();
                s.all.retain(|(t, _)| Some(*t) != time);
                if s.all.len() == before {
                    return Err("there is no such snapshot".into());
                }
                Ok("the snapshot was removed".into())
            }
            other => Err(format!("unknown action {other:?}: use take or remove")),
        }
    }
}

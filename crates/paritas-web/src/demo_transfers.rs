//! The demo's other computer: one made-up NAS, whatever is typed, with a
//! few folders to look through. Nothing is copied, though it looks so.

use paritasd::files::{FileJobs, JobState, OpKind};
use paritasd::plans::{Ended, Plan, PlanInfo, Run};
use paritasd::transfers::{
    Connection, Direction, Existing, HostKeys, Protocol, Remote, RemoteEntry, Transfer,
    TransfersInfo,
};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Default)]
struct State {
    connections: Vec<Connection>,
    key: bool,
    plans: Vec<PlanInfo>,
}

/// The demo's connections.
pub struct DemoTransfers(Mutex<State>);

impl Default for DemoTransfers {
    /// With one transfer on a schedule, which has failed once.
    fn default() -> DemoTransfers {
        let now = crate::demo_hardware::unix_now();
        let run = |days: u64, result, message: &str, gib: u64| Run {
            started: now - days * 86_400,
            ended: now - days * 86_400 + 340,
            result,
            message: message.into(),
            bytes: gib << 30,
        };
        let plan = Plan {
            name: "Photos to the old NAS".into(),
            transfer: Transfer {
                remote: Remote {
                    protocol: Protocol::Sftp,
                    host: "old-nas.lan".into(),
                    user: "backup".into(),
                    host_keys: vec![HOST_KEY.into()],
                    ..Remote::default()
                },
                direction: Direction::Put,
                remote_path: "/volume1/backup/photos".into(),
                place: "share/media".into(),
                path: "photos".into(),
                all: true,
                existing: Existing::Newer,
                ..Transfer::default()
            },
            at: "02:30".into(),
            ..Plan::default()
        };
        let runs = vec![
            run(1, Ended::Done, "38 files copied", 2),
            run(2, Ended::Failed, "it does not answer", 0),
            run(3, Ended::Done, "112 files copied", 5),
        ];
        DemoTransfers(Mutex::new(State {
            plans: vec![PlanInfo {
                plan,
                password_kept: false,
                running: false,
                next_in_days: Some(1),
                runs,
            }],
            ..State::default()
        }))
    }
}

impl std::fmt::Debug for DemoTransfers {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DemoTransfers")
    }
}

const HOST_KEY: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIGg4cXk2bmV3a2V5Zm9ydGVzdGluZ3BhcmkK";

impl DemoTransfers {
    pub fn info(&self) -> TransfersInfo {
        let s = self.0.lock().unwrap();
        TransfersInfo {
            unavailable: None,
            connections: s.connections.clone(),
            key: s.key.then(|| format!("{HOST_KEY} paritas")),
            plans: s.plans.clone(),
        }
    }

    pub fn save_plan(&self, mut plan: Plan) -> Result<String, String> {
        plan.check()?;
        let mut s = self.0.lock().unwrap();
        let old = s.plans.iter().position(|p| p.plan.name == plan.name);
        let old = old.map(|i| s.plans.remove(i));
        let said = format!("{} is done {}", plan.name, plan.when());
        let given = plan.transfer.password.take().is_some();
        s.plans.push(PlanInfo {
            password_kept: given || old.as_ref().is_some_and(|o| o.password_kept),
            running: false,
            next_in_days: (!plan.paused).then_some(1),
            runs: old.map(|o| o.runs).unwrap_or_default(),
            plan,
        });
        s.plans.sort_by_key(|p| p.plan.name.to_lowercase());
        Ok(said)
    }

    pub fn forget_plan(&self, name: &str) -> Result<String, String> {
        self.0.lock().unwrap().plans.retain(|p| p.plan.name != name);
        Ok(format!("{name} is not done any more: what it copied stays"))
    }

    pub fn run_plan(&self, jobs: &Arc<FileJobs>, name: &str) -> Result<String, String> {
        let transfer = {
            let mut s = self.0.lock().unwrap();
            let p = s.plans.iter_mut().find(|p| p.plan.name == name);
            let p = p.ok_or_else(|| format!("there is no scheduled transfer {name}"))?;
            let now = crate::demo_hardware::unix_now();
            p.runs.insert(
                0,
                Run {
                    started: now,
                    ended: now + 3,
                    result: Ended::Done,
                    message: "12 files copied".into(),
                    bytes: 480 << 20,
                },
            );
            p.plan.transfer.clone()
        };
        self.start(jobs, transfer)?;
        Ok(format!("{name} started"))
    }

    pub fn save(&self, mut c: Connection) -> Result<String, String> {
        c.remote.check()?;
        let mut s = self.0.lock().unwrap();
        s.connections.retain(|o| o.name != c.name);
        let name = c.name.clone();
        s.connections.push(c);
        Ok(format!("the connection {name} is kept, without a password"))
    }

    pub fn forget(&self, name: &str) -> Result<String, String> {
        self.0
            .lock()
            .unwrap()
            .connections
            .retain(|c| c.name != name);
        Ok(format!("the connection {name} is forgotten"))
    }

    pub fn make_key(&self) -> Result<String, String> {
        self.0.lock().unwrap().key = true;
        Ok("this server has an SSH key: add its public half to the other computer".into())
    }

    pub fn identify(&self) -> Result<HostKeys, String> {
        Ok(HostKeys {
            keys: vec![HOST_KEY.into()],
            fingerprints: vec![
                "ED25519 SHA256:xQ0Demo7fingerprintNotReal0000000000000000000".into(),
            ],
        })
    }

    pub fn list(
        &self,
        mut remote: Remote,
        password: Option<&str>,
        path: &str,
    ) -> Result<Vec<RemoteEntry>, String> {
        remote.check()?;
        if password == Some("wrong") {
            return Err("the user or password was refused".into());
        }
        let folder = |name: &str| RemoteEntry {
            name: name.into(),
            folder: true,
            ..RemoteEntry::default()
        };
        let file = |name: &str, mib: u64| RemoteEntry {
            name: name.into(),
            folder: false,
            bytes: mib << 20,
            modified: "2026-11-02T10:00:00Z".into(),
        };
        Ok(match path.trim_matches('/').rsplit('/').next() {
            Some("") | None if remote.protocol == Protocol::Smb => {
                vec![folder("media"), folder("public")]
            }
            Some("") | None => vec![folder("documents"), folder("photos"), file("notes.txt", 1)],
            Some("photos") => vec![folder("2025"), folder("2026"), file("cover.jpg", 4)],
            Some("documents") => vec![file("manual.pdf", 12), file("taxes.ods", 2)],
            Some("media") => vec![folder("films"), folder("music")],
            _ => Vec::new(),
        })
    }

    pub fn start(&self, jobs: &Arc<FileJobs>, mut t: Transfer) -> Result<String, String> {
        t.check()?;
        let what = format!("Copying {} item(s), {}", t.names.len(), t.remote.host);
        let (id, stop) = jobs.start(OpKind::Transfer, what.clone());
        let jobs = Arc::clone(jobs);
        std::thread::spawn(move || {
            const ALL: u64 = 480 << 20;
            for step in 0..=12u64 {
                if stop.load(std::sync::atomic::Ordering::SeqCst) {
                    jobs.end(id, JobState::Cancelled, "cancelled after 3 files".into());
                    return;
                }
                jobs.update(id, |j| {
                    (j.bytes_done, j.bytes_total) = (ALL * step / 12, ALL);
                    (j.items_done, j.items_total) = (step, 12);
                });
                std::thread::sleep(Duration::from_millis(250));
            }
            jobs.end(id, JobState::Done, "12 files copied".into());
        });
        Ok(format!("{what} (job {id})"))
    }
}

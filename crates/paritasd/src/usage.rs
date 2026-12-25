//! What each Docker container and each virtual machine takes of the processor
//! and the memory, as it is now.
//!
//! Each runs in a control group of its own, whose files the kernel keeps
//! (cgroup v2): reading them is far cheaper than `docker stats`, and asks
//! nothing of Docker or of QEMU. It is done when someone asks only. How busy
//! one keeps the processor takes two readings: the last ones are kept for the
//! next question.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Whoever asks within this of the last gets the same answer: more than one
/// page may be asking.
const AGAIN: Duration = Duration::from_secs(1);

/// Readings older than this are not compared with: what it did all that time
/// is not what it does now.
const STALE: Duration = Duration::from_secs(20);

/// How far apart the first two are.
const APART: Duration = Duration::from_millis(500);

/// How deep groups are looked for (`a-b.slice` is in `a.slice`, and a
/// Compose file can name its own), and how many folders are looked in.
const DEPTH: usize = 6;
const MOST: usize = 2000;

/// What one takes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Use {
    /// Its share of the server's processor, all cores together, in tenths of
    /// a percent. Not known in the first moments after it starts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu: Option<u64>,
    /// Its memory in bytes, without the files the kernel only keeps in case
    /// they are read again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory: Option<u64>,
}

/// What each takes; one that is stopped is not among them.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageInfo {
    /// The containers, by ID, shortened to 12 characters.
    pub containers: BTreeMap<String, Use>,
    /// The virtual machines, by name.
    pub machines: BTreeMap<String, Use>,
}

/// Whose group it is.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Whose {
    Container(String),
    Machine(String),
}

/// Whose group `name` is, in the group `parent`: systemd names a container's
/// `docker-<ID>.scope`; without systemd it is `docker/<ID>`. A machine's is
/// that of its unit.
fn whose(parent: &str, name: &str) -> Option<Whose> {
    if let Some(m) = name.strip_prefix("paritas-vm-") {
        return Some(Whose::Machine(m.strip_suffix(".service")?.to_string()));
    }
    let id = match name.strip_prefix("docker-") {
        Some(rest) => rest.strip_suffix(".scope")?,
        None if parent == "docker" => name,
        None => return None,
    };
    (id.len() == 64 && id.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| Whose::Container(id[..12].to_string()))
}

/// The groups of containers and machines under `root` (`/sys/fs/cgroup`).
fn groups(root: &Path) -> Vec<(Whose, PathBuf)> {
    let mut found = Vec::new();
    let mut todo = vec![(root.to_path_buf(), String::new(), 0)];
    let mut looked = 0;
    while let Some((dir, parent, depth)) = todo.pop() {
        looked += 1;
        if looked > MOST {
            break;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for e in entries.flatten() {
            if !e.file_type().is_ok_and(|t| t.is_dir()) {
                continue;
            }
            let Ok(name) = e.file_name().into_string() else {
                continue;
            };
            if let Some(who) = whose(&parent, &name) {
                found.push((who, e.path()));
            } else if depth < DEPTH && (name == "docker" || name.ends_with(".slice")) {
                todo.push((e.path(), name, depth + 1));
            }
        }
    }
    found
}

/// The value of `key` in a group's file of `key value` lines.
fn field(text: &str, key: &str) -> Option<u64> {
    text.lines()
        .find_map(|l| l.strip_prefix(key)?.strip_prefix(' '))?
        .trim()
        .parse()
        .ok()
}

/// The memory a group takes, from its `memory.current` and `memory.stat`:
/// as `docker stats` counts it.
fn memory(current: &str, stat: &str) -> Option<u64> {
    let all: u64 = current.trim().parse().ok()?;
    Some(all.saturating_sub(field(stat, "inactive_file").unwrap_or(0)))
}

/// A group's processor time so far, in microseconds, and its memory.
type Reading = (Option<u64>, Option<u64>);

fn read_all(root: &Path) -> BTreeMap<Whose, Reading> {
    let text = |dir: &Path, name: &str| std::fs::read_to_string(dir.join(name)).unwrap_or_default();
    groups(root)
        .into_iter()
        .map(|(who, dir)| {
            let time = field(&text(&dir, "cpu.stat"), "usage_usec");
            let memory = memory(&text(&dir, "memory.current"), &text(&dir, "memory.stat"));
            (who, (time, memory))
        })
        .collect()
}

/// What each took between two readings `micros` apart, on `cores` cores.
fn compare(
    before: &BTreeMap<Whose, Reading>,
    now: &BTreeMap<Whose, Reading>,
    micros: u64,
    cores: u64,
) -> UsageInfo {
    let mut info = UsageInfo::default();
    let all = u128::from(micros.max(1)) * u128::from(cores.max(1));
    for (who, (time, memory)) in now {
        // One that began anew in between has less than before.
        let cpu = before.get(who).and_then(|(was, _)| {
            let took = (*time)?.checked_sub((*was)?)?;
            Some((u128::from(took) * 1000 / all).min(1000) as u64)
        });
        let takes = Use {
            cpu,
            memory: *memory,
        };
        match who {
            Whose::Container(id) => info.containers.insert(id.clone(), takes),
            Whose::Machine(name) => info.machines.insert(name.clone(), takes),
        };
    }
    info
}

#[derive(Debug)]
struct Last {
    at: Instant,
    readings: BTreeMap<Whose, Reading>,
    info: UsageInfo,
}

/// Reads what containers and machines take.
#[derive(Debug, Default)]
pub struct Meter(Mutex<Option<Last>>);

impl Meter {
    /// What each takes now.
    pub fn info(&self) -> UsageInfo {
        self.read(Path::new("/sys/fs/cgroup"))
    }

    fn read(&self, root: &Path) -> UsageInfo {
        // Whoever else asks waits here, for the same answer.
        let mut last = self.0.lock().unwrap();
        if let Some(l) = last.as_ref().filter(|l| l.at.elapsed() < AGAIN) {
            return l.info.clone();
        }
        let (then, before) = match last.take().filter(|l| l.at.elapsed() < STALE) {
            Some(l) => (l.at, l.readings),
            None => {
                let first = (Instant::now(), read_all(root));
                if !first.1.is_empty() {
                    std::thread::sleep(APART);
                }
                first
            }
        };
        let (at, readings) = (Instant::now(), read_all(root));
        let cores = std::thread::available_parallelism().map_or(1, |n| n.get() as u64);
        let micros = u64::try_from(at.duration_since(then).as_micros()).unwrap_or(u64::MAX);
        let info = compare(&before, &readings, micros, cores);
        *last = Some(Last {
            at,
            readings,
            info: info.clone(),
        });
        info
    }
}

/// Answers a request about this, or gives it back.
pub fn answer(
    meter: &Meter,
    req: crate::control::Request,
) -> Result<crate::control::Response, Box<crate::control::Request>> {
    use crate::control::{Request, Response};
    Ok(match req {
        Request::Usage => Response::Usage(meter.info()),
        other => return Err(Box::new(other)),
    })
}

/// Reads all that is parsed here from `text`, damaged as it may be (see
/// `hostile`).
#[cfg(test)]
pub(crate) fn read_anything(text: &str) {
    let name = text.lines().next().unwrap_or_default();
    let _ = whose("docker", name);
    let _ = whose("system.slice", name);
    let machine = |r: Reading| BTreeMap::from([(Whose::Machine("web".into()), r)]);
    let good = machine((Some(1000), Some(5)));
    let current = text.lines().last().unwrap_or_default();
    let odd = machine((field(text, "usage_usec"), memory(current, text)));
    for (a, b) in [(&good, &odd), (&odd, &good)] {
        for micros in [0, 500_000] {
            let info = compare(a, b, micros, 4);
            assert!(info.machines["web"].cpu.is_none_or(|c| c <= 1000));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "4a1b0c9d8e7f4a1b0c9d8e7f4a1b0c9d8e7f4a1b0c9d8e7f4a1b0c9d8e7f4a1b";

    #[test]
    fn whose_group_it_is() {
        let container = Some(Whose::Container("4a1b0c9d8e7f".into()));
        let scope = format!("docker-{ID}.scope");
        assert_eq!(whose("system.slice", &scope), container);
        assert_eq!(whose("docker", ID), container);
        assert_eq!(whose("system.slice", ID), None);
        assert_eq!(whose("docker", "buildkit"), None);
        assert_eq!(whose("system.slice", "docker.service"), None);
        let odd = format!("docker-{}.scope", "é".repeat(32));
        assert_eq!(whose("system.slice", &odd), None);
        assert_eq!(
            whose("system.slice", "paritas-vm-home-1.service"),
            Some(Whose::Machine("home-1".into()))
        );
        assert_eq!(whose("system.slice", "paritas.service"), None);
    }

    #[test]
    fn a_groups_files() {
        let stat = "usage_usec 55322575\nuser_usec 28480241\n";
        assert_eq!(field(stat, "usage_usec"), Some(55_322_575));
        assert_eq!(field(stat, "usage"), None);
        assert_eq!(field("usage_usec x\n", "usage_usec"), None);
        assert_eq!(memory("5000\n", "anon 1\ninactive_file 1200\n"), Some(3800));
        assert_eq!(memory("5000\n", ""), Some(5000));
        assert_eq!(memory("10\n", "inactive_file 1200\n"), Some(0));
        assert_eq!(memory("", "inactive_file 1200\n"), None);
    }

    #[test]
    fn groups_are_found_and_compared() {
        let root = std::env::temp_dir().join(format!("paritas-usage-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let put = |dir: &str, time: u64, memory: u64| {
            let dir = root.join(dir);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("cpu.stat"), format!("usage_usec {time}\n")).unwrap();
            std::fs::write(dir.join("memory.current"), format!("{memory}\n")).unwrap();
            std::fs::write(dir.join("memory.stat"), "inactive_file 100\n").unwrap();
        };
        let one = format!("system.slice/docker-{ID}.scope");
        let other = ID.replace('4', "5");
        let two = format!("media.slice/media-tv.slice/docker-{other}.scope");
        put(&one, 1000, 700);
        put(&two, 0, 200);
        put("system.slice/paritas-vm-web.service", 9000, 4000);
        put("system.slice/ssh.service", 5, 5);
        let before = read_all(&root);
        assert_eq!(before.len(), 3);
        put(&one, 501_000, 800);
        // A machine started again, and one that is new.
        put("system.slice/paritas-vm-web.service", 10, 4100);
        put("system.slice/paritas-vm-new.service", 10, 1100);
        std::fs::remove_dir_all(root.join("media.slice")).unwrap();
        let info = compare(&before, &read_all(&root), 1_000_000, 4);
        let takes = |cpu, memory| Use {
            cpu,
            memory: Some(memory),
        };
        assert_eq!(
            info.containers,
            BTreeMap::from([("4a1b0c9d8e7f".into(), takes(Some(125), 700))])
        );
        assert_eq!(
            info.machines,
            BTreeMap::from([
                ("new".into(), takes(None, 1000)),
                ("web".into(), takes(None, 4000)),
            ])
        );
        // The first question is answered in full, and one right after it the
        // same.
        let meter = Meter::default();
        let first = meter.read(&root);
        assert_eq!(first.machines["web"], takes(Some(0), 4000));
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(meter.read(&root), first);
    }
}

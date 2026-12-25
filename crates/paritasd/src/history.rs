//! What the server was doing of late, for the Dashboard's charts: how busy
//! its processor was, the memory in use, what went over the network, and what
//! the array's disks and the cache read and wrote.
//!
//! The kernel's counters are read every [`SAMPLE`], and kept in memory only,
//! in rings of a fixed size: the settings are on a USB stick, which writing
//! this would wear. So it begins anew when the server starts. The counters
//! are the kernel's own (`/proc`, `/sys`): reading them wakes no disk.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// How often the counters are read.
pub const SAMPLE: Duration = Duration::from_secs(5);

/// How many values a ring keeps of each measure.
const SLOTS: usize = 360;

/// How many samples are put together into a value of the last hour, and of
/// the last day.
const HOUR_EVERY: u32 = 2;
const DAY_EVERY: u32 = 48;

/// The size of the kernel's sectors in its counts, whatever the disk's is.
const SECTOR: u64 = 512;

/// How far back.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Range {
    /// The last hour, a value for every 10 seconds.
    Hour,
    /// The last day, a value for every 4 minutes.
    Day,
}

impl Range {
    /// The range called `name`: `hour` or `day`.
    pub fn parse(name: &str) -> Option<Range> {
        match name {
            "hour" => Some(Range::Hour),
            "day" => Some(Range::Day),
            _ => None,
        }
    }
}

/// Something for each of the things measured.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Measures<T> {
    /// How busy the processor was, all its cores together, in tenths of a
    /// percent.
    pub cpu: T,
    /// The memory in use, in bytes: what programs could not have.
    pub memory: T,
    /// Bytes a second that came in over the network's physical interfaces.
    pub received: T,
    /// Bytes a second that went out.
    pub sent: T,
    /// Bytes a second read from the array's disks and the cache's.
    pub read: T,
    /// Bytes a second written to them, parity too.
    pub written: T,
}

/// The values of one time; `None` for what is not known, or was not there.
type Values = [Option<u64>; 6];

impl Measures<Option<u64>> {
    fn of(v: &Values) -> Self {
        let [cpu, memory, received, sent, read, written] = *v;
        Measures {
            cpu,
            memory,
            received,
            sent,
            read,
            written,
        }
    }
}

/// What the server was doing of late.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryInfo {
    /// The seconds between two values.
    pub step: u64,
    /// The most values there can be: the range is this many steps long.
    pub slots: u64,
    /// How many seconds ago the last value ended. Not the time it did: the
    /// clock may have been wrong, and set since.
    pub age: u64,
    /// The memory there is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_total: Option<u64>,
    /// As it is now.
    pub now: Measures<Option<u64>>,
    /// As it was: averages over a step each, oldest first, as many of each.
    pub values: Measures<Vec<Option<u64>>>,
}

/// The counters at one time.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Counters {
    /// The processor's time not idle, and all of it.
    cpu: Option<(u64, u64)>,
    /// The memory in use, and all of it.
    memory: Option<(u64, u64)>,
    /// Bytes received and sent, by physical interface.
    nets: BTreeMap<String, (u64, u64)>,
    /// Bytes read and written, by disk.
    disks: BTreeMap<String, (u64, u64)>,
}

/// The processor's time not idle, and all of it, from `/proc/stat`.
fn parse_stat(text: &str) -> Option<(u64, u64)> {
    let line = text.lines().find_map(|l| l.strip_prefix("cpu "))?;
    // user nice system idle iowait irq softirq steal; the guests' time,
    // which follows, is in the first two already.
    let t: Vec<u64> = line
        .split_whitespace()
        .take(8)
        .map(|v| v.parse().ok())
        .collect::<Option<_>>()?;
    if t.len() < 4 {
        return None;
    }
    let all = t.iter().fold(0u64, |a, b| a.saturating_add(*b));
    // Waiting for a disk is idle: the processor could do something else.
    let idle = t[3].saturating_add(t.get(4).copied().unwrap_or(0));
    Some((all.saturating_sub(idle), all))
}

/// The memory in use and all of it, in bytes, from `/proc/meminfo`. What the
/// kernel would give back when asked, as its cache of files, is not in use.
fn parse_meminfo(text: &str) -> Option<(u64, u64)> {
    let field = |name: &str| -> Option<u64> {
        let line = text
            .lines()
            .find_map(|l| l.strip_prefix(name)?.strip_prefix(':'))?;
        let kib: u64 = line.trim().strip_suffix("kB")?.trim().parse().ok()?;
        kib.checked_mul(1024)
    };
    let total = field("MemTotal")?;
    Some((total.checked_sub(field("MemAvailable")?)?, total))
}

/// The bytes a disk has read and written, from its `stat` in
/// `/sys/class/block`.
fn parse_disk_stat(text: &str) -> Option<(u64, u64)> {
    let mut f = text.split_whitespace();
    let read: u64 = f.nth(2)?.parse().ok()?;
    let written: u64 = f.nth(3)?.parse().ok()?;
    Some((read.checked_mul(SECTOR)?, written.checked_mul(SECTOR)?))
}

fn number(path: &Path) -> Option<u64> {
    std::fs::read_to_string(path).ok()?.trim().parse().ok()
}

/// The bytes each physical network interface has received and sent. Bridges,
/// VLANs, bonds and those of containers and virtual machines have no device
/// of their own: what goes through them goes through a physical one too, and
/// would count twice. So would a part of a network card given to a machine
/// (a virtual function).
fn read_nets(root: &Path) -> BTreeMap<String, (u64, u64)> {
    let Ok(entries) = std::fs::read_dir(root.join("sys/class/net")) else {
        return BTreeMap::new();
    };
    entries
        .filter_map(|e| {
            let e = e.ok()?;
            let at = e.path();
            let device = at.join("device");
            if !device.exists() || device.join("physfn").exists() {
                return None;
            }
            let received = number(&at.join("statistics/rx_bytes"))?;
            let sent = number(&at.join("statistics/tx_bytes"))?;
            Some((e.file_name().into_string().ok()?, (received, sent)))
        })
        .collect()
}

/// Reads the counters of the system at `root`, and of `disks` in it.
fn read_counters(root: &Path, disks: &BTreeSet<String>) -> Counters {
    let text = |path: &str| std::fs::read_to_string(root.join(path)).unwrap_or_default();
    Counters {
        cpu: parse_stat(&text("proc/stat")),
        memory: parse_meminfo(&text("proc/meminfo")),
        nets: read_nets(root),
        disks: disks
            .iter()
            .filter_map(|d| {
                let stat = parse_disk_stat(&text(&format!("sys/class/block/{d}/stat")))?;
                Some((d.clone(), stat))
            })
            .collect(),
    }
}

fn per_second(count: u64, millis: u64) -> u64 {
    let rate = u128::from(count) * 1000 / u128::from(millis.max(1));
    u64::try_from(rate).unwrap_or(u64::MAX)
}

/// How much was counted a second, over all that were there before and are
/// now. One whose count went back (it was taken out and put in again) is left
/// out this once.
fn rates(
    before: &BTreeMap<String, (u64, u64)>,
    now: &BTreeMap<String, (u64, u64)>,
    millis: u64,
) -> (Option<u64>, Option<u64>) {
    let grown: Vec<(u64, u64)> = now
        .iter()
        .filter_map(|(name, (a, b))| {
            let (was_a, was_b) = before.get(name)?;
            Some((a.checked_sub(*was_a)?, b.checked_sub(*was_b)?))
        })
        .collect();
    if grown.is_empty() {
        return (None, None);
    }
    let sum = |part: fn(&(u64, u64)) -> u64| {
        let all = grown.iter().map(part).fold(0u64, u64::saturating_add);
        Some(per_second(all, millis))
    };
    (sum(|g| g.0), sum(|g| g.1))
}

/// What happened between two readings `millis` apart.
fn values(before: &Counters, now: &Counters, millis: u64) -> Values {
    let cpu = before.cpu.zip(now.cpu).and_then(|(was, is)| {
        let all = is.1.checked_sub(was.1).filter(|all| *all > 0)?;
        // The time spent waiting may go back a little.
        let busy = is.0.saturating_sub(was.0).min(all);
        Some((u128::from(busy) * 1000 / u128::from(all)) as u64)
    });
    let (received, sent) = rates(&before.nets, &now.nets, millis);
    let (read, written) = rates(&before.disks, &now.disks, millis);
    let memory = now.memory.map(|(used, _)| used);
    [cpu, memory, received, sent, read, written]
}

/// The last [`SLOTS`] averages of `every` samples each.
#[derive(Debug)]
struct Ring {
    every: u32,
    slots: VecDeque<Values>,
    /// What the samples since the last average add up to, and how many of
    /// them had a value.
    sums: [(u128, u32); 6],
    seen: u32,
}

impl Ring {
    fn new(every: u32) -> Ring {
        Ring {
            every,
            slots: VecDeque::with_capacity(SLOTS),
            sums: [(0, 0); 6],
            seen: 0,
        }
    }

    fn push(&mut self, sample: &Values) {
        for (sum, v) in self.sums.iter_mut().zip(sample) {
            if let Some(v) = v {
                sum.0 += u128::from(*v);
                sum.1 += 1;
            }
        }
        self.seen += 1;
        if self.seen < self.every {
            return;
        }
        if self.slots.len() == SLOTS {
            self.slots.pop_front();
        }
        self.slots.push_back(
            self.sums
                .map(|(sum, n)| (n > 0).then(|| (sum / u128::from(n)) as u64)),
        );
        self.sums = [(0, 0); 6];
        self.seen = 0;
    }
}

#[derive(Debug)]
struct Kept {
    hour: Ring,
    day: Ring,
    now: Values,
    memory_total: Option<u64>,
    last: Option<(Instant, Counters)>,
}

/// Keeps what the server was doing.
#[derive(Debug)]
pub struct History {
    kept: Mutex<Kept>,
    /// The array's disks and the cache's, by the kernel's names (`sdb`).
    disks: Mutex<BTreeSet<String>>,
}

impl Default for History {
    fn default() -> History {
        History {
            kept: Mutex::new(Kept {
                hour: Ring::new(HOUR_EVERY),
                day: Ring::new(DAY_EVERY),
                now: Values::default(),
                memory_total: None,
                last: None,
            }),
            disks: Mutex::default(),
        }
    }
}

impl History {
    /// Whose reading and writing is counted from now on: the disks of the
    /// array and its cache, or none while it is stopped.
    pub fn count_disks(&self, disks: impl IntoIterator<Item = PathBuf>) {
        *self.disks.lock().unwrap() = disks
            .into_iter()
            .filter_map(|d| {
                let device = std::fs::canonicalize(d).ok()?;
                Some(device.file_name()?.to_str()?.to_string())
            })
            .collect();
    }

    /// Keeps the counters `now`, read `at`.
    fn take(&self, at: Instant, now: Counters) {
        let mut kept = self.kept.lock().unwrap();
        let mut sample = Values::default();
        sample[1] = now.memory.map(|(used, _)| used);
        if let Some((then, before)) = &kept.last {
            let millis = at.saturating_duration_since(*then).as_millis();
            let millis = u64::try_from(millis).unwrap_or(u64::MAX);
            sample = values(before, &now, millis);
            // Samples that were not taken, as the system was held up: their
            // places stay empty, so that the others keep their times.
            let step = SAMPLE.as_millis() as u64;
            let missed = (millis.saturating_add(step / 2) / step).saturating_sub(1);
            for _ in 0..missed.min(u64::from(DAY_EVERY) * (SLOTS as u64 + 1)) {
                kept.hour.push(&Values::default());
                kept.day.push(&Values::default());
            }
        }
        kept.hour.push(&sample);
        kept.day.push(&sample);
        kept.now = sample;
        kept.memory_total = now.memory.map(|(_, total)| total);
        kept.last = Some((at, now));
    }

    /// Reads the counters every [`SAMPLE`], for as long as the program runs.
    pub fn watch(&self) {
        let mut next = Instant::now();
        loop {
            let disks = self.disks.lock().unwrap().clone();
            self.take(Instant::now(), read_counters(Path::new("/"), &disks));
            next += SAMPLE;
            match next.checked_duration_since(Instant::now()) {
                Some(rest) => std::thread::sleep(rest),
                None => next = Instant::now(),
            }
        }
    }

    /// The last hour, or day.
    pub fn info(&self, range: Range) -> HistoryInfo {
        self.info_at(range, Instant::now())
    }

    fn info_at(&self, range: Range, at: Instant) -> HistoryInfo {
        let kept = self.kept.lock().unwrap();
        let ring = match range {
            Range::Hour => &kept.hour,
            Range::Day => &kept.day,
        };
        let since = kept
            .last
            .as_ref()
            .map_or(0, |(then, _)| at.saturating_duration_since(*then).as_secs());
        let column = |i: usize| ring.slots.iter().map(|s| s[i]).collect();
        HistoryInfo {
            step: SAMPLE.as_secs() * u64::from(ring.every),
            slots: SLOTS as u64,
            age: since + u64::from(ring.seen) * SAMPLE.as_secs(),
            memory_total: kept.memory_total,
            now: Measures::of(&kept.now),
            values: Measures {
                cpu: column(0),
                memory: column(1),
                received: column(2),
                sent: column(3),
                read: column(4),
                written: column(5),
            },
        }
    }
}

/// Answers a request about this, or gives it back.
pub fn answer(
    history: &History,
    req: crate::control::Request,
) -> Result<crate::control::Response, Box<crate::control::Request>> {
    use crate::control::{Request, Response};
    Ok(match req {
        Request::History { range } => Response::History(Box::new(history.info(range))),
        other => return Err(Box::new(other)),
    })
}

/// Reads all that is parsed here from `text`, damaged as it may be (see
/// `hostile`).
#[cfg(test)]
pub(crate) fn read_anything(text: &str) {
    let odd = Counters {
        cpu: parse_stat(text),
        memory: parse_meminfo(text),
        nets: BTreeMap::new(),
        disks: parse_disk_stat(text)
            .map(|d| ("sdb".to_string(), d))
            .into_iter()
            .collect(),
    };
    if let Some((used, total)) = odd.memory {
        assert!(used <= total);
    }
    let good = Counters {
        cpu: Some((40, 100)),
        disks: BTreeMap::from([("sdb".to_string(), (512, 1024))]),
        ..Counters::default()
    };
    for (a, b) in [(&good, &odd), (&odd, &good)] {
        for millis in [0, 5000] {
            assert!(values(a, b, millis)[0].is_none_or(|cpu| cpu <= 1000));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const STAT: &str = "cpu  100 20 80 700 60 10 30 0 50 5\ncpu0 1 2 3 4\nintr 5\n";
    const MEMINFO: &str =
        "MemTotal:        8000000 kB\nMemFree:          100000 kB\nMemAvailable:    6000000 kB\n";

    #[test]
    fn the_kernels_counters() {
        assert_eq!(parse_stat(STAT), Some((240, 1000)));
        assert_eq!(parse_stat("cpu  1 2\n"), None);
        assert_eq!(parse_stat("cpu  1 2 x 4 5\n"), None);
        assert_eq!(parse_stat(""), None);
        assert_eq!(
            parse_meminfo(MEMINFO),
            Some((2_000_000 * 1024, 8_000_000 * 1024))
        );
        assert_eq!(parse_meminfo("MemTotal: 5 kB\nMemAvailable: 9 kB\n"), None);
        assert_eq!(parse_meminfo("MemTotal: 5\n"), None);
        let stat = "  189403 27419 2059 1899014 510618 480168 2691 162563466 0 3356160 170552667";
        assert_eq!(parse_disk_stat(stat), Some((2059 * 512, 2691 * 512)));
        assert_eq!(parse_disk_stat("1 2 3"), None);
    }

    /// Only what has a device of its own counts, and only the disks named.
    #[test]
    fn a_system_is_read() {
        let root = std::env::temp_dir().join(format!("paritas-history-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let put = |path: String, text: String| {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        put("proc/stat".into(), STAT.into());
        put("proc/meminfo".into(), MEMINFO.into());
        for (name, received, sent) in [
            ("enp2s0", 1000, 200),
            ("enp3s0", 10, 2),
            ("enp2s0v1", 500, 500),
            ("br0", 1000, 200),
            ("enp2s0.20", 700, 100),
            ("veth12", 5, 5),
            ("lo", 9, 9),
        ] {
            let of = format!("sys/class/net/{name}/statistics");
            put(format!("{of}/rx_bytes"), format!("{received}\n"));
            put(format!("{of}/tx_bytes"), format!("{sent}\n"));
        }
        for device in ["enp2s0/device", "enp3s0/device", "enp2s0v1/device/physfn"] {
            std::fs::create_dir_all(root.join("sys/class/net").join(device)).unwrap();
        }
        put(
            "sys/class/block/sdb/stat".into(),
            "1 0 8 0 1 0 16 0 0 0 0".into(),
        );
        put(
            "sys/class/block/sdc/stat".into(),
            "1 0 80 0 1 0 160 0 0 0 0".into(),
        );
        let disks = ["sdb", "gone"].map(String::from).into();
        let c = read_counters(&root, &disks);
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(c.cpu, Some((240, 1000)));
        assert_eq!(c.memory, Some((2_048_000_000, 8_192_000_000)));
        let nets = [("enp2s0".into(), (1000, 200)), ("enp3s0".into(), (10, 2))];
        assert_eq!(c.nets, BTreeMap::from(nets));
        assert_eq!(c.disks, BTreeMap::from([("sdb".into(), (4096, 8192))]));
    }

    fn counters(cpu: (u64, u64), net: u64, disk: u64) -> Counters {
        Counters {
            cpu: Some(cpu),
            memory: Some((3000, 8000)),
            nets: BTreeMap::from([("enp2s0".into(), (net, net * 2))]),
            disks: BTreeMap::from([("sdb".into(), (disk, 0))]),
        }
    }

    #[test]
    fn what_happened_in_between() {
        let before = counters((100, 1000), 1000, 5000);
        let v = values(&before, &counters((150, 1200), 6000, 5000), 5000);
        assert_eq!(v, [250, 3000, 1000, 2000, 0, 0].map(Some));
        // One put in since, or whose count began anew, is counted from then.
        let mut now = counters((150, 1200), 10, 6000);
        now.nets.insert("enp3s0".into(), (1 << 40, 1 << 40));
        let v = values(&before, &now, 1000);
        assert_eq!(v[2..], [None, None, Some(1000), Some(0)]);
        // Nothing is known of a processor whose time stands still, nor of
        // the disks once the array is stopped.
        now = before.clone();
        now.disks.clear();
        let v = values(&before, &now, 5000);
        assert_eq!((v[0], v[4], v[5]), (None, None, None));
    }

    #[test]
    fn averages_are_kept_and_the_oldest_forgotten() {
        let h = History::default();
        let start = Instant::now();
        let at = |n: u32| start + SAMPLE * n;
        let take = |n: u32, net: u64| {
            let n64 = u64::from(n);
            h.take(at(n), counters((n64 * 10, n64 * 100), net, 0));
        };
        // 1000 bytes a second; the first reading tells of no rate yet.
        for n in 0..4 {
            take(n, u64::from(n) * 5000);
        }
        let i = h.info_at(Range::Hour, at(3) + Duration::from_secs(2));
        assert_eq!((i.step, i.slots, i.age), (10, 360, 2));
        assert_eq!(i.values.received, [Some(1000), Some(1000)]);
        assert_eq!(i.values.cpu, [Some(100), Some(100)]);
        assert_eq!(i.now.sent, Some(2000));
        assert_eq!(i.memory_total, Some(8000));
        let day = h.info_at(Range::Day, at(3));
        assert_eq!((day.step, day.age), (240, 20));
        assert_eq!(day.values.cpu, []);
        // Held up for a minute: the places in between are empty.
        take(15, 75_000);
        let i = h.info_at(Range::Hour, at(15));
        assert_eq!(i.values.received.len(), 8);
        assert_eq!(i.values.received[2..7], [None; 5]);
        assert_eq!(i.values.received[7], Some(1000));
        // However long it runs, it takes no more.
        for n in 16..40_000 {
            take(n, u64::from(n) * 5000);
        }
        for range in [Range::Hour, Range::Day] {
            let i = h.info_at(range, at(40_000));
            assert_eq!(i.values.cpu, [Some(100); SLOTS]);
            assert_eq!(i.values.written.len(), SLOTS);
        }
        // Nor does it after a very long wait.
        h.take(at(40_000_000), Counters::default());
        let day = h.info_at(Range::Day, at(40_000_000));
        assert_eq!(day.values.cpu, [None; SLOTS]);
        assert_eq!(day.now, Measures::default());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn this_system_is_read() {
        let c = read_counters(Path::new("/"), &BTreeSet::new());
        assert!(c.cpu.is_some_and(|(busy, all)| 0 < busy && busy < all));
        assert!(c.memory.is_some_and(|(used, all)| 0 < used && used < all));
    }
}

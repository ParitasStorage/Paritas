//! Pools: several disks as one Btrfs filesystem, with each block on two or
//! three of them (RAID 1, in as many copies), beside the arrays (see ADR
//! 0009). A pool is a place that a share belongs to, as an array is.
//!
//! Btrfs does not say which disks have the newest files once one was away: it
//! would use the one that comes back as it is, and what it missed only comes to
//! light as each block is read. So that is kept here ([`Pool::stale`]), from
//! before the pool is used without a disk, and checked against the disks' own
//! counts (generations). A disk that was away is never used as it is: it is
//! filled again from the others, whole. The same rules as for a mirrored cache
//! (see [`crate::mirror`]), for any number of disks.
//!
//! A disk that takes another's place takes over its ID too. If the old one
//! comes back, two have the same: the one that is further is the pool's.

use crate::mirror::Part;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// The folder, under the mount root, where pools are mounted.
pub const POOLS_DIR: &str = "pools";

/// The name of the partition on each disk of a pool.
pub const PARTITION_NAME: &str = "paritas-pool";

/// How often a pool is checked, unless set otherwise, in days.
pub const CHECK_EVERY: u32 = 30;

/// A disk of a pool, as it is kept.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PoolDisk {
    /// Its Btrfs device ID (`UUID_SUB`).
    pub id: String,
    /// Its number in the filesystem.
    pub number: u32,
    /// The size of its part of the pool.
    pub bytes: u64,
    /// The UUID of its partition, if that is encrypted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part: Option<String>,
}

/// Work on a pool that goes on after a restart.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", tag = "job")]
pub enum Job {
    /// Fill a partition in the place of a disk, by its number: that one is
    /// gone, missed something, or is to be taken out.
    Fill {
        /// The partition's own UUID: it has no filesystem yet.
        part: String,
        /// Whose place it takes.
        number: u32,
    },
    /// Spread what there is over all disks, after one was added.
    Spread,
    /// Put what is on a disk on the others, and take it out. Also one that is
    /// gone.
    TakeOut {
        /// Its number.
        number: u32,
    },
}

/// How a check of a pool ended.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Checked {
    /// When, in seconds since 1970.
    pub at: u64,
    /// Blocks that were wrong, and were put right from another copy.
    pub corrected: u64,
    /// Blocks that are wrong in every copy.
    pub lost: u64,
}

/// A pool, as it is kept.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pool {
    /// The UUID of its filesystem.
    pub uuid: String,
    /// What it is called, and the folder it is mounted at.
    pub name: String,
    /// On how many disks everything is: 2 or 3.
    pub copies: u8,
    /// Whether its disks are encrypted (see [`crate::crypt`]).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub encrypted: bool,
    /// Its disks.
    pub disks: Vec<PoolDisk>,
    /// Those that missed what was written since, by their numbers.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stale: Vec<u32>,
    /// Whether some of it may be on fewer disks than it should be.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub uneven: bool,
    /// What is to be done, the first one first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub jobs: Vec<Job>,
    /// How often it is checked, in days; 0: only when asked.
    #[serde(default = "check_every")]
    pub check_every: u32,
    /// When it was made, or taken in.
    #[serde(default)]
    pub since: u64,
    /// The last check.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checked: Option<Checked>,
}

fn check_every() -> u32 {
    CHECK_EVERY
}

/// The pools file, `pools.json` beside `shares.json`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PoolsFile {
    /// Every pool there is.
    #[serde(default)]
    pub pools: Vec<Pool>,
}

/// Where `pools.json` is, given where `shares.json` is.
pub fn file_beside(shares_file: &Path) -> PathBuf {
    shares_file.with_file_name("pools.json")
}

impl PoolsFile {
    /// Reads the file at `path`; an empty one if it does not exist.
    pub fn load(path: &Path) -> Result<PoolsFile, String> {
        match std::fs::read_to_string(path) {
            Ok(text) => serde_json::from_str(&text).or_else(|e| {
                crate::record::load(path).ok_or_else(|| format!("{}: {e}", path.display()))
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(PoolsFile::default()),
            Err(e) => Err(format!("{}: {e}", path.display())),
        }
    }

    /// Writes it to `path`, with a copy beside it.
    pub fn save(&self, path: &Path) -> Result<(), String> {
        let text = serde_json::to_vec_pretty(self).expect("serialises");
        crate::record::save(path, &text).map_err(|e| format!("{}: {e}", path.display()))
    }

    /// The pool called `name`, or with that UUID.
    pub fn get(&self, name: &str) -> Option<&Pool> {
        let is = |p: &&Pool| p.uuid == name || p.name.eq_ignore_ascii_case(name);
        self.pools.iter().find(is)
    }
}

/// How a pool is written where a place for Docker's data or the machines' disks
/// is given, before its name.
pub const WORD: &str = "pool:";

/// The pool that `words` name, as in `pool:Fast`, if they name one: looked up in
/// the pools file beside `beside`.
pub fn named(words: &str, beside: &Path) -> Option<Result<Pool, String>> {
    let name = words.trim().strip_prefix(WORD)?.trim();
    Some(PoolsFile::load(&file_beside(beside)).and_then(|file| {
        let pool = file.get(name).cloned();
        pool.ok_or_else(|| format!("there is no pool {name}"))
    }))
}

/// The same for a UUID that is kept: the pool's name, and where it is mounted
/// under `root`.
pub fn kept(uuid: &str, beside: &Path, root: &Path) -> Result<(String, PathBuf), String> {
    let file = PoolsFile::load(&file_beside(beside))?;
    let pool = file
        .get(uuid)
        .ok_or("the pool it is on is not known here")?;
    Ok((pool.name.clone(), mount_point(root, &pool.name)))
}

/// Checks the name of a pool: it is a folder's name, and is shown beside those
/// of arrays.
pub fn check_name(name: &str) -> Result<(), String> {
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, ' ' | '-' | '_');
    if name.is_empty() || name.len() > 32 || !name.chars().all(plain) {
        return Err("a pool's name has 1 to 32 letters, digits, spaces, '-' or '_'".into());
    }
    if name.starts_with([' ', '-']) || name.ends_with(' ') {
        return Err("a pool's name does not begin with a space or '-', or end with a space".into());
    }
    Ok(())
}

/// Where the pool called `name` is mounted under `root`.
pub fn mount_point(root: &Path, name: &str) -> PathBuf {
    root.join(POOLS_DIR).join(name)
}

/// How much fits on disks of these sizes with everything on `copies` of them.
pub fn usable(sizes: &[u64], copies: u8) -> u64 {
    let copies = u128::from(copies.max(1));
    // A disk can have each block once: with `t` in the pool, it takes `t` at
    // most.
    let fits = |t: u64| {
        let room: u128 = sizes.iter().map(|s| u128::from(*s.min(&t))).sum();
        room >= copies * u128::from(t)
    };
    let (mut low, mut high) = (
        0,
        sizes.iter().fold(0, |all: u64, s| all.saturating_add(*s)),
    );
    while low < high {
        let middle = low + (high - low).div_ceil(2);
        match fits(middle) {
            true => low = middle,
            false => high = middle - 1,
        }
    }
    low
}

/// How a pool is mounted.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct How {
    /// The disks to mount it with.
    pub with: Vec<PathBuf>,
    /// Whether one is missing.
    pub degraded: bool,
    /// Those that missed something, and whose place each has: erased first, so
    /// that they are never used as they are, and then filled again.
    pub refill: Vec<(PathBuf, u32)>,
    /// An old disk of it that another took the place of.
    pub left_out: Vec<PathBuf>,
}

impl Pool {
    /// How many disks may be missing with everything still there.
    pub fn spare(&self) -> usize {
        match self.uneven {
            true => 0,
            false => usize::from(self.copies.max(1)) - 1,
        }
    }

    /// The number in it of the disk with this ID.
    pub fn number_of(&self, id: &str) -> Option<u32> {
        self.disks.iter().find(|d| d.id == id).map(|d| d.number)
    }

    /// Whether it is time for a check.
    pub fn check_due(&self, now: u64) -> bool {
        let last = self.checked.as_ref().map_or(self.since, |c| c.at);
        self.check_every > 0 && now >= last + u64::from(self.check_every) * 86_400
    }

    /// Decides how it is mounted from the parts that are there, and what is to
    /// be kept of it before it is; or why it is not.
    pub fn how(&self, parts: &[Part]) -> Result<(How, Pool), String> {
        let mut how = How::default();
        // Two with the same ID: the one further on is its.
        let mut its: Vec<(u32, &Part)> = Vec::new();
        for part in parts {
            // One that is not known was being filled when that was cut short:
            // that begins anew.
            let Some(number) = self.number_of(&part.id) else {
                continue;
            };
            match its.iter_mut().find(|(n, _)| *n == number) {
                None => its.push((number, part)),
                Some((_, known)) => {
                    let older = match known.generation < part.generation {
                        true => std::mem::replace(known, part),
                        false => part,
                    };
                    how.left_out.push(older.path.clone());
                }
            }
        }
        let newest = its.iter().map(|(_, p)| p.generation).max();
        let newest = newest.ok_or("none of its disks is found: put them back in")?;
        let mut new = self.clone();
        // One commit apart is what a power cut leaves, and Btrfs settles it.
        let behind: Vec<(u32, &Path)> = its
            .iter()
            .filter(|(n, p)| !self.stale.contains(n) && p.generation + 1 < newest)
            .map(|(n, p)| (*n, p.path.as_path()))
            .collect();
        if !behind.is_empty() {
            // Where most go on together, what the few missed is known. Else it
            // is not for this to say whose files are wanted.
            let few = behind.len() <= self.spare() && behind.len() * 2 < self.disks.len();
            if !few {
                let names: Vec<_> = behind.iter().map(|b| b.1.display().to_string()).collect();
                let (has, them) = match names.len() {
                    1 => ("has", "that one"),
                    _ => ("have", "those"),
                };
                return Err(format!(
                    "its disks were used apart, and {} {has} older files: take {them} out and \
                     start the array, and the others are used",
                    crate::names::list(&names),
                ));
            }
            new.stale.extend(behind.iter().map(|(n, _)| *n));
        }
        let (stale, good): (Vec<_>, Vec<_>) =
            its.into_iter().partition(|(n, _)| new.stale.contains(n));
        let without = self.disks.len() - good.len();
        if without > self.spare() {
            return Err(if !stale.is_empty() {
                "the disks with its newest files are not all there; one that is there missed the \
                 last changes, and is not used as it is: put the others back in"
                    .into()
            } else if self.uneven {
                "one of its disks is missing, and some of its files were on that one only, as it \
                 was still being put in order: put it back in"
                    .into()
            } else {
                format!(
                    "{without} of its {} disks are missing, and everything is on {} of them: put \
                     one back in",
                    self.disks.len(),
                    self.copies
                )
            });
        }
        // Whatever comes back missed something from now on.
        for d in &self.disks {
            let there = good.iter().any(|(n, _)| *n == d.number);
            if !there && !new.stale.contains(&d.number) {
                new.stale.push(d.number);
            }
        }
        new.stale.sort_unstable();
        how.degraded = without > 0;
        how.with = good.iter().map(|(_, p)| p.path.clone()).collect();
        how.refill = stale.iter().map(|(n, p)| (p.path.clone(), *n)).collect();
        Ok((how, new))
    }

    /// The UUIDs of the encrypted partitions that are its, or are being filled.
    pub fn encrypted_parts(&self) -> Vec<String> {
        if !self.encrypted {
            return Vec::new();
        }
        let filled = self.jobs.iter().filter_map(|j| match j {
            Job::Fill { part, .. } => Some(part.clone()),
            _ => None,
        });
        let mut all: Vec<String> = self.disks.iter().filter_map(|d| d.part.clone()).collect();
        all.extend(filled);
        all.sort();
        all.dedup();
        all
    }

    /// Brings it in line with what Btrfs says its disks are: `there` are those
    /// with an ID, `gone` the numbers of those that are missing.
    pub fn settle(&mut self, there: &[PoolDisk], gone: &[u32]) {
        let mut disks: Vec<PoolDisk> = there.to_vec();
        for number in gone {
            // Its size is not known while it is gone, but was.
            let was = self.disks.iter().find(|d| d.number == *number).cloned();
            disks.push(was.unwrap_or(PoolDisk {
                number: *number,
                ..PoolDisk::default()
            }));
        }
        disks.sort_by_key(|d| d.number);
        // One that missed something does so until it is filled. That it is there
        // again says nothing: pulled out and put back while the pool is in use,
        // it has its old name, and its old files.
        self.stale.retain(|n| disks.iter().any(|d| d.number == *n));
        self.stale.extend(gone);
        self.stale.sort_unstable();
        self.stale.dedup();
        self.disks = disks;
        // What was to be done to one that is not its any more is done.
        let known = |n: &u32| self.disks.iter().any(|d| d.number == *n);
        self.jobs.retain(|j| match j {
            Job::Fill { number, .. } | Job::TakeOut { number } => known(number),
            Job::Spread => true,
        });
    }
}

/// Whether the folder `path`, a share's in a pool, is a volume of its own.
#[cfg(unix)]
pub fn is_volume(path: &Path) -> bool {
    // The top of each has this number, and no other folder of Btrfs. On another
    // filesystem it may be anybody's.
    let in_pool = || {
        let pools = path
            .parent()
            .and_then(Path::parent)
            .and_then(Path::file_name);
        pools == Some(std::ffi::OsStr::new(POOLS_DIR))
    };
    is_top(path) && in_pool()
}

/// Whether the folder `path`, on a Btrfs filesystem, is the top of a volume.
#[cfg(unix)]
pub fn is_top(path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let m = path.symlink_metadata();
    m.is_ok_and(|m| m.is_dir() && m.ino() == 256)
}

/// Whether the folder `path` is a volume of its own.
#[cfg(not(unix))]
pub fn is_volume(_: &Path) -> bool {
    false
}

/// Those of `parts` that are a pool's: of two with the same ID, the one that is
/// further. Another took the place of the other one, which is free.
pub fn newest(parts: Vec<Part>) -> Vec<Part> {
    let mut its: Vec<Part> = Vec::new();
    for part in parts {
        match its.iter_mut().find(|p| p.id == part.id) {
            None => its.push(part),
            Some(known) if known.generation < part.generation => *known = part,
            // As far as each other: not for this to say which is free.
            Some(known) if known.generation == part.generation => its.push(part),
            Some(_) => {}
        }
    }
    its
}

/// The RAID profile with so many copies.
pub fn profile(copies: u8) -> &'static str {
    match copies {
        3 => "raid1c3",
        _ => "raid1",
    }
}

/// The count of changes in what `btrfs subvolume show` says.
pub fn generation(text: &str) -> Option<u64> {
    let line = text
        .lines()
        .find_map(|l| l.trim().strip_prefix("Generation:"));
    line?.trim().parse().ok()
}

/// How far `btrfs balance status` says it is, in percent.
pub fn balanced(text: &str) -> Option<f64> {
    let before = text.split_once("% left")?.0;
    let left: f64 = before.split_whitespace().next_back()?.parse().ok()?;
    Some(100.0 - left)
}

/// What `btrfs scrub status --raw` says: how far it is, in percent, and how
/// many errors were corrected, and could not be.
pub fn scrubbed(text: &str) -> (Option<f64>, u64, u64) {
    let after = |key: &str| {
        let line = text.lines().find_map(|l| l.trim().strip_prefix(key));
        line.map(str::trim)
    };
    let count = |key| after(key).and_then(|n| n.parse().ok()).unwrap_or(0);
    let far = after("Bytes scrubbed:")
        .and_then(|l| l.split_once('('))
        .and_then(|(_, p)| p.split_once('%')?.0.parse().ok());
    (far, count("Corrected:"), count("Uncorrectable:"))
}

/// One disk, as shown.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiskStatus {
    /// Its number in the pool.
    pub number: u32,
    /// Its disk, if it is there.
    pub disk: Option<PathBuf>,
    /// The size of its part of the pool.
    pub bytes: u64,
    /// Whether it has everything that it should.
    pub whole: bool,
    /// Errors that Btrfs counted on it.
    #[serde(default)]
    pub errors: u64,
    /// Its health, as last read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub health: Option<crate::health::DiskHealth>,
}

/// A pool, as shown.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PoolStatus {
    /// What is kept of it.
    pub pool: Pool,
    /// Whether it is on connected disks, and not known here: it can be taken
    /// in.
    #[serde(default)]
    pub stranger: bool,
    /// Its disks.
    pub disks: Vec<DiskStatus>,
    /// Where it is mounted, if it is.
    pub mount_point: Option<PathBuf>,
    /// Its room, if it is mounted.
    pub space: Option<crate::fs::Space>,
    /// Why it is not mounted.
    pub error: Option<String>,
    /// How many of its disks may fail now without loss.
    pub may_fail: usize,
    /// What is being done: `copying to /dev/sdb: 40%`.
    pub working: Option<String>,
    /// Why the last work on it did not end well.
    pub problem: Option<String>,
    /// The shares that belong to it.
    #[serde(default)]
    pub shares: Vec<String>,
}

/// What is done to a pool.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", tag = "act")]
pub enum PoolAct {
    /// Make one of these disks, which are erased.
    Create {
        /// The disks.
        disks: Vec<PathBuf>,
        /// On how many of them everything is.
        copies: u8,
        /// Erase those that are not blank.
        #[serde(default)]
        erase: bool,
        /// Encrypt them.
        #[serde(default)]
        encrypt: bool,
    },
    /// Take in one whose disks are there, and that is not known here.
    Adopt,
    /// Add a disk.
    Add {
        /// The disk.
        disk: PathBuf,
        /// Erase it if it is not blank.
        #[serde(default)]
        erase: bool,
    },
    /// Put a disk in the place of another.
    Replace {
        /// Whose place it takes, by its number in the pool.
        number: u32,
        /// The new disk.
        disk: PathBuf,
        /// Erase it if it is not blank.
        #[serde(default)]
        erase: bool,
    },
    /// Take a disk out: what is on it goes to the others.
    TakeOut {
        /// Its number in the pool.
        number: u32,
    },
    /// Read everything, and put right what is wrong in one copy.
    Check,
    /// End the check, or the work that is under way.
    Stop,
    /// Call it something else.
    Rename {
        /// Its new name.
        to: String,
    },
    /// How often it is checked, in days; 0 for never.
    CheckEvery {
        /// The days.
        days: u32,
    },
    /// Delete it, with everything on it.
    Delete {
        /// Its name again.
        confirm: String,
    },
}

/// The ID of the pool that `btrfs filesystem show` is about.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn id_shown(text: &str) -> Option<&str> {
    text.lines()
        .find_map(|l| l.split_once(" uuid: "))?
        .1
        .split_whitespace()
        .next()
}

/// Whether what the kernel says it is at is going on. Spreading that was cut
/// short is not: it waits for someone to go on with it, or to give it up.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn works(what: &str) -> bool {
    !matches!(what.trim(), "" | "none" | "balance paused")
}

#[cfg(target_os = "linux")]
pub use sys::*;

#[cfg(target_os = "linux")]
mod sys {
    use super::*;
    use crate::mirror::btrfs;
    use std::ffi::OsStr;

    /// The disks of a mounted pool that are there, and the numbers of those
    /// that are missing.
    pub type Devices = (Vec<(PathBuf, PoolDisk)>, Vec<u32>);

    fn blkid(args: &[&str]) -> String {
        let out = std::process::Command::new("blkid")
            .args(args)
            .stdin(std::process::Stdio::null())
            .output();
        let out = out.map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string());
        out.unwrap_or_default()
    }

    /// The own UUID of a partition, also of the one that `part` was opened of.
    pub fn part_uuid(part: &Path) -> Option<String> {
        if let Some(uuid) = crate::crypt::part_of(part) {
            return Some(uuid);
        }
        let path = part.to_string_lossy();
        let id = blkid(&["-p", "-s", "PART_ENTRY_UUID", "-o", "value", &path]);
        (!id.is_empty()).then_some(id)
    }

    /// The partition with that UUID, if it is there; what was opened of it, if it
    /// is encrypted. Not one that is encrypted and closed: whoever wrote to that
    /// would destroy its keys, and write in the clear.
    pub fn part_called(uuid: &str) -> Option<PathBuf> {
        let tag = format!("PARTUUID={uuid}");
        let part = crate::scan::tagged(&tag).into_iter().next()?;
        let name = part.file_name()?.to_string_lossy().into_owned();
        match crate::fs::opened(&name) {
            Some((_, at)) => Some(at),
            None => (!crate::crypt::has_header(&part)).then_some(part),
        }
    }

    /// Makes the filesystem on `parts`, which are erased.
    pub fn make(name: &str, copies: u8, parts: &[PathBuf]) -> Result<(), String> {
        let profile = profile(copies);
        let args = ["-q", "-K", "-f", "-L", name, "-m", profile, "-d", profile];
        let args: Vec<&OsStr> = args
            .iter()
            .map(OsStr::new)
            .chain(parts.iter().map(|p| p.as_os_str()))
            .collect();
        crate::fs::host_run("mkfs.btrfs", &args)
    }

    /// Mounts it with exactly the parts in `how`. The kernel does not say if it
    /// did without one that was not ready: that is looked at.
    pub fn mount(how: &How, point: &Path) -> Result<(), String> {
        let first = how.with.first().ok_or("none of its disks is there")?;
        for part in &how.with {
            btrfs(&["device", "scan", &part.to_string_lossy()])?;
        }
        // What was being spread goes on when this server says so.
        let mut options = "noatime,skip_balance".to_string();
        if how.degraded {
            options += ",degraded";
        }
        crate::fs::mount_with(first, point, "btrfs", &options)?;
        let (there, _) = devices(point).inspect_err(|_| drop(crate::fs::unmount(point)))?;
        let has = |p: &PathBuf| there.iter().any(|(at, _)| at == p);
        if let Some(part) = how.with.iter().find(|p| !has(p)) {
            crate::fs::unmount(point)?;
            return Err(format!("{} was not ready", part.display()));
        }
        Ok(())
    }

    /// Whether what is mounted on `point` is a pool, but not `uuid`.
    pub fn is_another(point: &Path, uuid: &str) -> bool {
        let text = btrfs(&["filesystem", "show", "--raw", &point.to_string_lossy()]);
        text.is_ok_and(|t| super::id_shown(&t).is_some_and(|id| id != uuid))
    }

    /// The disks that the pool mounted on `point` has.
    pub fn devices(point: &Path) -> Result<Devices, String> {
        let text = btrfs(&["filesystem", "show", "--raw", &point.to_string_lossy()])?;
        let (mut there, mut gone) = (Vec::new(), Vec::new());
        // 0 is one that is being filled.
        for d in crate::mirror::shown(&text)
            .into_iter()
            .filter(|d| d.number > 0)
        {
            match d.path.as_deref().and_then(crate::mirror::id_of) {
                Some(id) => {
                    let path = d.path.unwrap_or_default();
                    let disk = PoolDisk {
                        id,
                        number: d.number,
                        bytes: d.bytes,
                        part: crate::crypt::part_of(&path),
                    };
                    there.push((path, disk));
                }
                None => gone.push(d.number),
            }
        }
        Ok((there, gone))
    }

    /// The whole disks of the pools that are set up beside `shares_file`, also
    /// of those not mounted: they are in no list of free disks.
    pub fn configured_disks(shares_file: &Path) -> Vec<PathBuf> {
        let file = PoolsFile::load(&file_beside(shares_file)).unwrap_or_default();
        let mut disks = Vec::new();
        for pool in &file.pools {
            let parts = newest(crate::mirror::parts(&pool.uuid));
            let parts = parts.into_iter().map(|p| p.path);
            let filled = pool.jobs.iter().filter_map(|j| match j {
                Job::Fill { part, .. } => part_called(part),
                _ => None,
            });
            // Nothing but these tells it of encrypted ones that are closed.
            let closed = pool.encrypted_parts();
            let closed = closed.iter().filter_map(|p| crate::crypt::partition(p));
            disks.extend(
                parts
                    .chain(filled)
                    .chain(closed)
                    .filter_map(|p| crate::cache::whole_disk(&p)),
            );
        }
        disks.sort();
        disks.dedup();
        disks
    }

    /// The pools on connected disks that are not in `known`, with their parts:
    /// made by this server before its settings were lost, or by another.
    pub fn strangers(known: &PoolsFile) -> Vec<(Pool, Vec<Part>)> {
        let tag = format!("PARTLABEL={PARTITION_NAME}");
        let mut found: Vec<(Pool, Vec<Part>)> = Vec::new();
        for dev in crate::scan::tagged(&tag) {
            let dev = dev.to_string_lossy();
            // Of an encrypted one, only its own server can tell.
            if crate::crypt::has_header(Path::new(dev.trim())) {
                continue;
            }
            let value = |tag| blkid(&["-p", "-s", tag, "-o", "value", dev.trim()]);
            let uuid = value("UUID");
            let seen =
                known.get(&uuid).is_some() || found.iter().any(|(pool, _)| pool.uuid == uuid);
            if uuid.is_empty() || seen {
                continue;
            }
            let pool = Pool {
                name: value("LABEL"),
                check_every: CHECK_EVERY,
                uuid: uuid.clone(),
                ..Pool::default()
            };
            found.push((pool, crate::mirror::parts(&uuid)));
        }
        found
    }

    /// Whether the kernel is at something that lets nothing else begin: spreading
    /// files, filling a disk or taking one out. It goes on with that when who
    /// asked for it has died.
    pub fn is_at_work(uuid: &str) -> bool {
        let file = Path::new("/sys/fs/btrfs")
            .join(uuid)
            .join("exclusive_operation");
        std::fs::read_to_string(file).is_ok_and(|what| super::works(&what))
    }

    /// On how many disks the pool on `point` puts its files.
    pub fn copies_on(point: &Path) -> Result<u8, String> {
        let text = btrfs(&["filesystem", "df", &point.to_string_lossy()])?;
        let data = text.lines().find(|l| l.starts_with("Data,"));
        match data {
            Some(l) if l.contains("RAID1C3:") => Ok(3),
            Some(l) if l.contains("RAID1:") => Ok(2),
            _ => Err("it does not keep everything on two or three disks".into()),
        }
    }

    /// Makes `to` a copy of the volume `from`, at one moment, that takes only
    /// the room of what is changed later.
    pub fn snapshot(from: &Path, to: &Path) -> Result<(), String> {
        let (from, to) = (from.to_string_lossy(), to.to_string_lossy());
        btrfs(&["subvolume", "snapshot", &from, &to]).map(drop)
    }

    /// Deletes a volume with all that is in it, at once.
    pub fn delete_volume(path: &Path) -> Result<(), String> {
        btrfs(&["subvolume", "delete", &path.to_string_lossy()]).map(drop)
    }

    /// Whether nothing was changed in the volume `of` since `snapshot` was
    /// taken of it: each has a count that goes up with its changes, and begins
    /// with the same.
    pub fn unchanged(of: &Path, snapshot: &Path) -> bool {
        let count = |path: &Path| {
            let said = btrfs(&["subvolume", "show", &path.to_string_lossy()]).ok()?;
            generation(&said)
        };
        // What is not written yet does not count.
        let synced = btrfs(&["filesystem", "sync", &of.to_string_lossy()]).is_ok();
        synced && count(of).is_some_and(|n| count(snapshot) == Some(n))
    }

    /// Whether some of it is on fewer disks than it should be.
    pub fn is_uneven(point: &Path, copies: u8) -> Result<bool, String> {
        let text = btrfs(&["filesystem", "df", &point.to_string_lossy()])?;
        let wanted = format!(", {}:", profile(copies).to_uppercase());
        let mut kinds = text.lines().filter(|l| !l.starts_with("GlobalReserve"));
        Ok(kinds.any(|l| l.contains(", ") && !l.contains(&wanted)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(id: &str, generation: u64) -> Part {
        Part {
            path: format!("/dev/{id}").into(),
            id: id.into(),
            generation,
        }
    }

    /// With the disks `a`, `b`, `c`… that have the numbers 1, 2, 3…
    fn pool(disks: usize, copies: u8, stale: &[u32]) -> Pool {
        let disk = |n: usize| PoolDisk {
            id: ((b'a' + n as u8) as char).to_string(),
            number: n as u32 + 1,
            bytes: 100,
            part: None,
        };
        Pool {
            name: "Tank".into(),
            copies,
            disks: (0..disks).map(disk).collect(),
            stale: stale.to_vec(),
            ..Pool::default()
        }
    }

    fn paths(names: &[&str]) -> Vec<PathBuf> {
        names.iter().map(|n| format!("/dev/{n}").into()).collect()
    }

    #[test]
    fn the_id_shown_is_read() {
        let text = "Label: 'Fast one'  uuid: e135a5bb-d6f2-4d6a-bd84-8383bf83bf5f\n\
                    \tTotal devices 2 FS bytes used 144.00KiB\n";
        assert_eq!(id_shown(text), Some("e135a5bb-d6f2-4d6a-bd84-8383bf83bf5f"));
        assert_eq!(id_shown("\tTotal devices 2\n"), None);
    }

    #[test]
    fn paused_work_is_not_waited_for() {
        for at in ["balance", "device replace", "device remove", "device add"] {
            assert!(works(&format!("{at}\n")), "{at}");
        }
        assert!(!works("none\n") && !works("balance paused\n") && !works(""));
    }

    #[test]
    fn how_much_fits() {
        assert_eq!(usable(&[10, 10], 2), 10);
        assert_eq!(usable(&[10, 10, 10], 2), 15);
        // The largest has nobody to share all of it with.
        assert_eq!(usable(&[20, 5, 5], 2), 10);
        assert_eq!(usable(&[10, 10, 10], 3), 10);
        assert_eq!(usable(&[10, 10, 10, 4], 3), 11);
        assert_eq!(usable(&[10], 2), 0);
        assert_eq!(usable(&[], 2), 0);
        let big = [u64::MAX / 2; 2];
        assert_eq!(usable(&big, 2), u64::MAX / 2);
    }

    #[test]
    fn all_there() {
        let p = pool(3, 2, &[]);
        // Also after a power cut between their commits.
        for c in [50, 49] {
            let parts = [part("a", 50), part("b", 50), part("c", c)];
            let (how, new) = p.how(&parts).unwrap();
            assert_eq!(how.with, paths(&["a", "b", "c"]));
            assert!(!how.degraded && how.refill.is_empty());
            assert_eq!(new, p);
        }
    }

    #[test]
    fn one_that_was_away_is_filled_again() {
        let p = pool(3, 2, &[]);
        let (how, without) = p.how(&[part("a", 50), part("c", 50)]).unwrap();
        assert!(how.degraded);
        assert_eq!(without.stale, [2]);
        // It is back.
        let parts = [part("a", 60), part("b", 50), part("c", 60)];
        let (how, _) = without.how(&parts).unwrap();
        assert_eq!(how.with, paths(&["a", "c"]));
        assert_eq!(how.refill, [(PathBuf::from("/dev/b"), 2)]);
        // It does not stand in for one that has everything.
        let e = without.how(&[part("a", 60), part("b", 60)]).unwrap_err();
        assert!(e.contains("missed the last changes"), "{e}");
        // Not noted, as the server died with it: the disks' counts say so.
        let (how, new) = p.how(&parts).unwrap();
        assert_eq!((new.stale, how.refill.len()), (vec![2], 1));
    }

    #[test]
    fn too_few_are_refused() {
        let two = pool(3, 2, &[]);
        let e = two.how(&[part("a", 50)]).unwrap_err();
        assert!(e.contains("2 of its 3 disks"), "{e}");
        assert!(two.how(&[]).is_err());
        assert!(pool(3, 3, &[]).how(&[part("a", 50)]).is_ok());
        let uneven = Pool {
            uneven: true,
            ..pool(3, 2, &[])
        };
        let e = uneven.how(&[part("a", 50), part("b", 50)]).unwrap_err();
        assert!(e.contains("on that one only"), "{e}");
    }

    /// Where no more than half agree, nobody can say which files are wanted.
    #[test]
    fn used_apart() {
        let two = pool(2, 2, &[]);
        let e = two.how(&[part("a", 50), part("b", 90)]).unwrap_err();
        assert!(e.contains("/dev/a has older files"), "{e}");
        let four = pool(4, 3, &[]);
        let parts = [part("a", 90), part("b", 90), part("c", 50), part("d", 50)];
        assert!(four.how(&parts).is_err());
    }

    /// The disk that another took the place of is put in again: both have the
    /// same ID.
    #[test]
    fn an_old_disk_comes_back() {
        let p = pool(2, 2, &[]);
        let old = Part {
            path: "/dev/old".into(),
            ..part("b", 20)
        };
        for parts in [
            [part("a", 50), part("b", 50), old.clone()],
            [old, part("a", 50), part("b", 50)],
        ] {
            let (how, new) = p.how(&parts).unwrap();
            assert_eq!(how.with.len(), 2);
            assert!(!how.with.contains(&"/dev/old".into()));
            assert_eq!(how.left_out, paths(&["old"]));
            // It may be used for something else.
            let its: Vec<_> = newest(parts.to_vec()).into_iter().map(|p| p.path).collect();
            assert!(its.len() == 2 && !its.contains(&"/dev/old".into()));
            assert!(new.stale.is_empty());
        }
    }

    #[test]
    fn settled_with_what_btrfs_says() {
        let mut p = pool(3, 2, &[2]);
        p.jobs = vec![Job::TakeOut { number: 2 }, Job::Spread];
        let disk = |n: usize| pool(4, 2, &[]).disks[n].clone();
        // The second is still gone, and a fourth was added.
        p.settle(&[disk(0), disk(2), disk(3)], &[2]);
        assert_eq!(p.disks.len(), 4);
        assert_eq!(p.disks[1].bytes, 100);
        assert_eq!((p.stale.as_slice(), p.jobs.len()), (&[2][..], 2));
        // It is there again by its name, and not filled yet.
        p.settle(&[disk(0), disk(1), disk(2), disk(3)], &[]);
        assert_eq!(p.stale, [2]);
        // It was taken out.
        p.settle(&[disk(0), disk(2), disk(3)], &[]);
        assert_eq!((p.disks.len(), p.stale.len()), (3, 0));
        assert_eq!(p.jobs, [Job::Spread]);
    }

    #[test]
    fn what_btrfs_says() {
        let text = "Balance on 'm' is running\n1 out of about 5 chunks balanced (2 considered),  \
                    80% left\n";
        assert_eq!(balanced(text), Some(20.0));
        assert_eq!(balanced("No balance found on 'm'"), None);
        let text = "Status:           running\nTotal to scrub:   840024064\n\
                    Bytes scrubbed:   210006016  (25.00%)\nError summary:    csum=3\n  \
                    Corrected:      2\n  Uncorrectable:  1\n  Unverified:     0\n";
        assert_eq!(scrubbed(text), (Some(25.0), 2, 1));
        let shown = "s\n\tName: \t\t\ts\n\tGen at creation: \t9\n\tGeneration: \t\t13\n";
        assert_eq!(generation(shown), Some(13));
        let none = "Error summary:    no errors found";
        assert_eq!(scrubbed(none), (None, 0, 0));
    }

    #[test]
    fn names_and_times() {
        assert!(check_name("Fast pool_2").is_ok());
        for bad in ["", " a", "a ", "-a", "a/b", "a.b", "..", &"a".repeat(33)] {
            assert!(check_name(bad).is_err(), "{bad:?}");
        }
        let mut p = pool(2, 2, &[]);
        (p.check_every, p.since) = (30, 1000);
        assert!(!p.check_due(30 * 86_400));
        assert!(p.check_due(1000 + 30 * 86_400));
        p.check_every = 0;
        assert!(!p.check_due(u64::MAX));
    }

    #[test]
    fn kept_and_read_again() {
        let dir = std::env::temp_dir().join(format!("paritas-pools-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = file_beside(&dir.join("shares.json"));
        assert_eq!(PoolsFile::load(&path), Ok(PoolsFile::default()));
        let mut p = pool(3, 2, &[2]);
        p.uuid = "u-1".into();
        p.jobs = vec![Job::Fill {
            part: "p-1".into(),
            number: 2,
        }];
        let file = PoolsFile { pools: vec![p] };
        file.save(&path).unwrap();
        let read = PoolsFile::load(&path).unwrap();
        assert_eq!(read, file);
        assert!(read.get("tank").is_some() && read.get("u-1").is_some());
        assert!(read.get("other").is_none());
        // As Docker's settings, which are beside it, name it.
        let docker = dir.join("docker.json");
        assert_eq!(named("pool: tank", &docker).unwrap().unwrap().uuid, "u-1");
        assert!(named("pool:other", &docker).unwrap().is_err());
        assert!(named("disk2", &docker).is_none());
        let (name, at) = kept("u-1", &docker, Path::new("/mnt")).unwrap();
        assert_eq!((name.as_str(), at), ("Tank", "/mnt/pools/Tank".into()));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

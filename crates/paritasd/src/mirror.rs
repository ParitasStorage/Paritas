//! A cache on two disks that mirror each other: Btrfs, with every file and
//! everything about it on both (RAID 1), so that a disk may fail without the
//! files that wait for the mover, or are kept on the cache.
//!
//! Btrfs copes with a disk that fails, but it does not say which of the two
//! has the newest files once one was away for a while: the other alone would
//! be used without a word, and yesterday's files with it. So it is kept here
//! ([`Mirror::stale`]) from before the cache is used without a disk, and
//! checked against the disks' own counts (generations). A disk that was away
//! is never used as it is: it is filled again from the other, whole.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// What is kept of a mirrored cache, with its settings.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mirror {
    /// The two halves, by their Btrfs device IDs (`UUID_SUB`).
    pub ids: Vec<String>,
    /// The half that missed what was written since, or never had it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stale: Option<String>,
    /// Whether some of it may be on one disk only, though both are there: it
    /// is still to be evened out.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub uneven: bool,
}

/// One half, as shown.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Half {
    /// Its disk, if it is there.
    pub disk: Option<PathBuf>,
    /// Whether it has everything the cache has.
    pub whole: bool,
    /// Errors that Btrfs counted on it.
    #[serde(default)]
    pub errors: u64,
}

/// The mirror, as shown.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MirrorStatus {
    /// Its halves.
    pub halves: Vec<Half>,
    /// What is being done, if something is: `copying to /dev/sdb: 40%`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub working: Option<String>,
    /// Why the last try to make it whole did not work.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
}

impl MirrorStatus {
    /// Whether a disk may fail without loss.
    pub fn whole(&self) -> bool {
        self.halves.len() == 2 && self.halves.iter().all(|h| h.whole) && self.working.is_none()
    }
}

/// A partition of the cache's filesystem that is there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Part {
    /// The partition.
    pub path: PathBuf,
    /// Its Btrfs device ID.
    pub id: String,
    /// How far its copy goes: Btrfs counts it up at each commit.
    pub generation: u64,
}

/// How to mount it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum How {
    /// With both halves.
    Both,
    /// With `good` only: what else there is of it (`erase`) is not to be
    /// used, and is erased first, so that it never is.
    One {
        /// The half with everything.
        good: PathBuf,
        /// The others.
        erase: Vec<PathBuf>,
    },
}

/// Decides how a mirror is mounted from the parts that are there, and what
/// is to be kept of it before it is; or why it is not.
pub fn how(mirror: &Mirror, parts: &[Part]) -> Result<(How, Mirror), String> {
    let mut new = mirror.clone();
    let newest = parts.iter().map(|p| p.generation).max();
    let Some(newest) = newest else {
        return Err("neither of its two disks is found: put one back in".into());
    };
    let behind = |p: &Part| {
        mirror.stale.as_ref() == Some(&p.id)
            || !(mirror.ids.is_empty() || mirror.ids.contains(&p.id))
    };
    let good: Vec<&Part> = parts.iter().filter(|p| !behind(p)).collect();
    // Far behind by its own count, and not known to be: not for this to say
    // which files are wanted. One commit apart is what a power cut between
    // the two leaves, and Btrfs settles that.
    if let Some(old) = good.iter().find(|p| p.generation + 1 < newest)
        && good.len() > 1
        && !mirror.uneven
    {
        return Err(format!(
            "its two disks were used apart, and {} has older files: take that one out and start \
             the array, and the other is used",
            old.path.display()
        ));
    }
    match good[..] {
        [] => Err(
            "the disk with its newest files is not found; the other one missed the last changes, \
             and is not used alone: put the newest one back in"
                .into(),
        ),
        [one] => {
            if new.uneven {
                return Err(
                    "one of its two disks is missing, and some of its files were on that one \
                     only, as the mirror was not finished: put it back in"
                        .into(),
                );
            }
            // Whatever comes back is behind from now on.
            let other = mirror.ids.iter().find(|id| **id != one.id).cloned();
            new.ids = vec![one.id.clone()];
            new.ids.extend(other.clone());
            new.stale = Some(other.unwrap_or_else(|| "none".into()));
            let erase = parts.iter().filter(|p| p.id != one.id);
            Ok((
                How::One {
                    good: one.path.clone(),
                    erase: erase.map(|p| p.path.clone()).collect(),
                },
                new,
            ))
        }
        _ => {
            new.ids = good.iter().map(|p| p.id.clone()).collect();
            Ok((How::Both, new))
        }
    }
}

/// A device as `btrfs filesystem show --raw` lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shown {
    /// Its number in the filesystem.
    pub number: u32,
    /// Its size in bytes, 0 for one that is missing.
    pub bytes: u64,
    /// Its path, if it has one.
    pub path: Option<PathBuf>,
}

/// The devices in what `btrfs filesystem show --raw` says.
pub fn shown(text: &str) -> Vec<Shown> {
    text.lines()
        .filter_map(|l| {
            let rest = l.trim().strip_prefix("devid")?;
            let words: Vec<&str> = rest.split_whitespace().collect();
            let size = words.iter().position(|w| *w == "size")?;
            let path = words.iter().position(|w| *w == "path")?;
            Some(Shown {
                number: words.first()?.parse().ok()?,
                bytes: words.get(size + 1)?.parse().ok()?,
                path: words
                    .get(path + 1)
                    .filter(|p| p.starts_with("/dev/") && words.last() != Some(&"MISSING"))
                    .map(|p| crate::crypt::named(Path::new(p))),
            })
        })
        .collect()
}

/// How much `btrfs filesystem show --raw` says is on its disk `number`.
pub fn used_of(text: &str, number: u32) -> Option<u64> {
    text.lines().find_map(|l| {
        let words: Vec<&str> = l.trim().strip_prefix("devid")?.split_whitespace().collect();
        let used = words.iter().position(|w| *w == "used")?;
        (words.first()?.parse() == Ok(number)).then(|| words.get(used + 1)?.parse().ok())?
    })
}

/// How far `btrfs replace status -1` says it is, in percent; `None` if none is
/// under way.
pub fn replaced(text: &str) -> Option<f64> {
    text.split_once("% done")?
        .0
        .split_whitespace()
        .next_back()?
        .parse()
        .ok()
}

/// The errors `btrfs device stats` counted, by device.
pub fn errors(text: &str) -> Vec<(PathBuf, u64)> {
    let mut out: Vec<(PathBuf, u64)> = Vec::new();
    for l in text.lines() {
        let Some((device, rest)) = l.trim().strip_prefix('[').and_then(|l| l.split_once("]."))
        else {
            continue;
        };
        let device = &crate::crypt::named(Path::new(device));
        let n: u64 = rest
            .split_whitespace()
            .last()
            .and_then(|n| n.parse().ok())
            .unwrap_or(0);
        match out.iter_mut().find(|(d, _)| d == device) {
            Some((_, sum)) => *sum += n,
            None => out.push((device.to_path_buf(), n)),
        }
    }
    out
}

#[cfg(target_os = "linux")]
pub use sys::*;

#[cfg(target_os = "linux")]
mod sys {
    use super::*;
    use std::ffi::OsStr;

    /// Runs `btrfs` where the cache is mounted: what it says.
    pub fn btrfs(args: &[&str]) -> Result<String, String> {
        let args: Vec<&OsStr> = args.iter().map(OsStr::new).collect();
        crate::fs::host_output("btrfs", &args)
    }

    fn blkid(args: &[&str]) -> String {
        std::process::Command::new("blkid")
            .args(args)
            .stdin(std::process::Stdio::null())
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .unwrap_or_default()
    }

    /// The Btrfs device ID of `part`.
    pub fn id_of(part: &Path) -> Option<String> {
        let id = blkid(&[
            "-p",
            "-s",
            "UUID_SUB",
            "-o",
            "value",
            &part.to_string_lossy(),
        ]);
        (!id.is_empty()).then_some(id)
    }

    /// The partitions of the filesystem `uuid` that are there.
    pub fn parts(uuid: &str) -> Vec<Part> {
        crate::scan::tagged(&format!("UUID={uuid}"))
            .into_iter()
            .filter_map(|dev| {
                let path = crate::crypt::named(&dev);
                let at = dev.to_string_lossy();
                let text = btrfs(&["inspect-internal", "dump-super", &at]).ok()?;
                let generation = text
                    .lines()
                    .find_map(|l| l.strip_prefix("generation")?.trim().parse().ok())?;
                Some(Part {
                    id: id_of(&path)?,
                    path,
                    generation,
                })
            })
            .collect()
    }

    /// Takes the filesystem off `part`, and has the kernel forget it, so that
    /// it is not taken for a part of the cache.
    pub fn erase(part: &Path) -> Result<(), String> {
        let dev = part.to_string_lossy().into_owned();
        // A disk that was just plugged in is held for a moment by whoever
        // looks at it.
        let mut tries = 0;
        loop {
            let _ = btrfs(&["device", "scan", "--forget"]);
            match crate::fs::host_run("wipefs", &["-a".as_ref(), dev.as_ref()]) {
                Err(_) if tries < 15 => tries += 1,
                done => return done,
            }
            std::thread::sleep(std::time::Duration::from_secs(1));
        }
    }

    /// Makes the filesystem on both partitions.
    pub fn make(parts: [&Path; 2]) -> Result<(), String> {
        let args = [
            "-q", "-K", "-f", "-L", "cache", "-m", "raid1", "-d", "raid1",
        ];
        let args: Vec<&OsStr> = args
            .iter()
            .map(OsStr::new)
            .chain(parts.iter().map(|p| p.as_os_str()))
            .collect();
        crate::fs::host_run("mkfs.btrfs", &args)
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

    fn mirror(stale: Option<&str>) -> Mirror {
        Mirror {
            ids: vec!["a".into(), "b".into()],
            stale: stale.map(Into::into),
            uneven: false,
        }
    }

    fn one(good: &str, erase: &[&str]) -> How {
        How::One {
            good: format!("/dev/{good}").into(),
            erase: erase.iter().map(|e| format!("/dev/{e}").into()).collect(),
        }
    }

    #[test]
    fn the_half_with_the_newest_files_is_used() {
        let whole = mirror(None);
        // Both, also after a power cut between their commits.
        for b in [50, 49] {
            let (h, new) = how(&whole, &[part("a", 50), part("b", b)]).unwrap();
            assert_eq!((h, new), (How::Both, whole.clone()));
        }
        // One: kept, before it is used, that the other is behind.
        let (h, behind) = how(&whole, &[part("a", 50)]).unwrap();
        assert_eq!((h, behind.stale.as_deref()), (one("a", &[]), Some("b")));
        // The other comes back: not used, and to be filled again.
        let (h, new) = how(&behind, &[part("b", 50), part("a", 51)]).unwrap();
        assert_eq!((h, &new), (one("a", &["b"]), &behind));
        // It alone is refused: its files are old.
        let e = how(&behind, &[part("b", 50)]).unwrap_err();
        assert!(e.contains("missed the last changes"), "{e}");
        assert!(how(&behind, &[]).is_err());
        // Not known here (settings restored from a backup), but their own
        // counts differ: said, and nothing is erased.
        let e = how(&whole, &[part("a", 50), part("b", 90)]).unwrap_err();
        assert!(e.contains("/dev/a has older files"), "{e}");
        // A disk being filled when the power went is not one of the two.
        let (h, _) = how(&behind, &[part("a", 60), part("new", 60)]).unwrap();
        assert_eq!(h, one("a", &["new"]));
    }

    /// While a second disk is being added, files may be on either only: then
    /// neither is erased, or used alone.
    #[test]
    fn an_uneven_mirror_needs_both() {
        let uneven = Mirror {
            uneven: true,
            ..mirror(None)
        };
        let both = [part("a", 50), part("b", 42)];
        let (h, new) = how(&uneven, &both).unwrap();
        assert_eq!((h, new.uneven), (How::Both, true));
        let e = how(&uneven, &both[..1]).unwrap_err();
        assert!(e.contains("not finished"), "{e}");
    }

    /// What btrfs-progs 6.14 says.
    #[test]
    fn what_btrfs_says() {
        let text = "Label: 'cache'  uuid: e135a5bb-d6f2-4d6a-bd84-8383bf83bf5f\n\
                    \tTotal devices 2 FS bytes used 629932032\n\
                    \tdevid    1 size 2147483648 used 1145831424 path /dev/loop1\n\
                    \tdevid    2 size 0 used 0 path  MISSING\n\n";
        let s = shown(text);
        assert_eq!(s[0].path.as_deref(), Some(Path::new("/dev/loop1")));
        assert_eq!((s[0].number, s[0].bytes), (1, 2_147_483_648));
        assert_eq!((s[1].number, s[1].path.clone()), (2, None));
        assert_eq!(s.len(), 2);
        assert_eq!(used_of(text, 1), Some(1_145_831_424));
        assert_eq!((used_of(text, 2), used_of(text, 3)), (Some(0), None));
        let going = "12.9% done, 0 write errs, 0 uncorr. read errs";
        assert_eq!(replaced(going), Some(12.9));
        assert_eq!(
            replaced("Started on 24.Dec 04:32:04, finished on 24.Dec 04:32:04"),
            None
        );
        assert_eq!(replaced("Never started"), None);
        let stats = "[/dev/sdb1].write_io_errs    3\n[/dev/sdb1].read_io_errs     4\n\
                     [/dev/sdc1].write_io_errs    0\n";
        assert_eq!(
            errors(stats),
            [("/dev/sdb1".into(), 7), ("/dev/sdc1".into(), 0)]
        );
    }
}

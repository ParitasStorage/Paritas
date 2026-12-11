//! Finding member disks.
//!
//! A disk is a member if its GPT has a Paritas metadata partition. Members
//! are identified by the UUIDs in their superblocks, never by device name,
//! which can change between boots.

use crate::member::MemberDisk;
use crate::{Error, Result};
use paritas_core::format::superblock::{CopyStatus, Superblock};
use std::path::{Path, PathBuf};

/// What was found on one disk.
#[derive(Debug)]
pub enum Probe {
    /// Not a Paritas member: no GPT, or no metadata partition.
    NotMember,
    /// A member disk with a valid superblock.
    Member {
        /// The chosen superblock.
        superblock: Superblock,
        /// Whether a copy needs rewriting.
        copies: CopyStatus,
        /// Whether the primary GPT is damaged.
        gpt_needs_repair: bool,
    },
    /// Looks like a member but cannot be used.
    Unusable(Error),
}

/// Probes one disk, read-only.
pub fn probe(path: &Path) -> Probe {
    let disk = match MemberDisk::open(path, false) {
        Ok(d) => d,
        Err(Error::NotMember(_)) => return Probe::NotMember,
        Err(e) => return Probe::Unusable(e),
    };
    let checked = disk
        .read_superblock()
        .and_then(|(sb, copies)| disk.check_against(&sb).map(|_| (sb, copies)));
    match checked {
        Ok((superblock, copies)) => Probe::Member {
            superblock,
            copies,
            gpt_needs_repair: disk.gpt_needs_repair(),
        },
        Err(e) => Probe::Unusable(e),
    }
}

/// Probes each of `paths`.
pub fn probe_all(paths: &[PathBuf]) -> Vec<(PathBuf, Probe)> {
    paths.iter().map(|p| (p.clone(), probe(p))).collect()
}

/// Whole-disk block devices worth probing, as `/dev/<name>` paths. Skips
/// partitions, empty devices, optical drives, RAM disks and Paritas's own
/// array devices.
pub fn candidates() -> Result<Vec<PathBuf>> {
    sys::candidates()
}

#[cfg(target_os = "linux")]
mod sys {
    use crate::{Error, Result};
    use std::path::{Path, PathBuf};

    const SKIP_PREFIXES: &[&str] = &["ublk", "ram", "zram", "sr", "fd"];

    pub(super) fn candidates() -> Result<Vec<PathBuf>> {
        let class = Path::new("/sys/class/block");
        let mut out = Vec::new();
        for entry in std::fs::read_dir(class).map_err(Error::io(class, "list block devices"))? {
            let entry = entry.map_err(Error::io(class, "list block devices"))?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let sys = entry.path();
            if SKIP_PREFIXES.iter().any(|p| name.starts_with(p)) || sys.join("partition").exists() {
                continue;
            }
            let sectors: u64 = std::fs::read_to_string(sys.join("size"))
                .ok()
                .and_then(|s| s.trim().parse().ok())
                .unwrap_or(0);
            if sectors == 0 {
                continue;
            }
            out.push(Path::new("/dev").join(name));
        }
        out.sort();
        Ok(out)
    }
}

#[cfg(not(target_os = "linux"))]
mod sys {
    use crate::{Error, Result};
    use std::path::PathBuf;

    pub(super) fn candidates() -> Result<Vec<PathBuf>> {
        Err(Error::Invalid(
            "scanning for disks is only supported on Linux; name the devices instead".into(),
        ))
    }
}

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

/// The disks on this system other than `in_use` (the running array's
/// disks), with what is on them, for array `array_uuid`.
pub fn inventory(
    array_uuid: paritas_core::format::Uuid,
    in_use: &[PathBuf],
) -> Result<Vec<crate::control::DiskInfo>> {
    use crate::control::{DiskContents, DiskInfo};
    use crate::names::member_name;
    let canonical = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let in_use: Vec<PathBuf> = in_use.iter().map(|p| canonical(p)).collect();
    let mut out = Vec::new();
    for path in candidates()? {
        if in_use.contains(&canonical(&path)) {
            continue;
        }
        if let Some(why) = sys::busy(&path) {
            out.push(DiskInfo {
                model: sys::model(&path),
                bytes: crate::device::BlockDevice::open(&path, false).map_or(0, |d| d.size()),
                path,
                contents: DiskContents::InUse { why },
            });
            continue;
        }
        let bytes = match crate::device::BlockDevice::open(&path, false) {
            Ok(dev) => dev.size(),
            Err(e) => {
                out.push(DiskInfo {
                    model: sys::model(&path),
                    path,
                    bytes: 0,
                    contents: DiskContents::Unreadable { why: e.to_string() },
                });
                continue;
            }
        };
        let contents = match probe(&path) {
            Probe::Member { superblock, .. } => {
                let member = member_name(superblock.this_member().member);
                if superblock.array_uuid == array_uuid {
                    DiskContents::ThisArray { member }
                } else {
                    DiskContents::OtherArray {
                        array_uuid: superblock.array_uuid.to_string(),
                        member,
                    }
                }
            }
            Probe::Unusable(e) => DiskContents::Unreadable { why: e.to_string() },
            Probe::NotMember => match crate::array::is_blank(&path) {
                Ok(true) => DiskContents::Blank,
                Ok(false) => DiskContents::Data,
                Err(e) => DiskContents::Unreadable { why: e.to_string() },
            },
        };
        out.push(DiskInfo {
            model: sys::model(&path),
            path,
            bytes,
            contents,
        });
    }
    Ok(out)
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

    /// Why a disk is in use, if it is: the kernel refuses to open it
    /// exclusively while it or a partition is mounted or held by another
    /// device.
    pub(super) fn busy(path: &Path) -> Option<String> {
        use std::os::unix::fs::OpenOptionsExt;
        let open = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_EXCL | libc::O_CLOEXEC)
            .open(path);
        match open {
            Err(e) if e.raw_os_error() == Some(libc::EBUSY) => {}
            _ => return None,
        }
        let name = path.file_name()?.to_str()?;
        let holders: Vec<String> =
            std::fs::read_dir(Path::new("/sys/class/block").join(name).join("holders"))
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| {
                    let holder = e.file_name().to_string_lossy().into_owned();
                    model(&Path::new("/dev").join(&holder)).unwrap_or(holder)
                })
                .collect();
        Some(if holders.is_empty() {
            "it or a partition on it is mounted or in use".into()
        } else {
            format!("{} is built on it", holders.join(", "))
        })
    }

    /// A disk's model, or a device-mapper device's name.
    pub(super) fn model(path: &Path) -> Option<String> {
        let name = path.file_name()?.to_str()?;
        let sys = Path::new("/sys/class/block").join(name);
        [sys.join("device/model"), sys.join("dm/name")]
            .iter()
            .find_map(|p| std::fs::read_to_string(p).ok())
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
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

    pub(super) fn model(_path: &std::path::Path) -> Option<String> {
        None
    }

    pub(super) fn busy(_path: &std::path::Path) -> Option<String> {
        None
    }
}

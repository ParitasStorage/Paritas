//! A made-up array for trying the interface without one: two parity disks
//! and four data disks, disk 3 missing and emulated from parity, disk 4
//! with corrected read errors and no filesystem yet (formatting it works),
//! and a few spare disks. Disk 3's failed disk,
//! `/dev/sde`, is still attached: detaching it and then rescanning finds a
//! new disk, `/dev/sdk`, in its place, as hot-swapping would. Replacing disk
//! 3 starts a rebuild that finishes after [`REBUILD`]; stopping stops it for
//! good (restart `paritas web --demo` to start over). The password is
//! [`PASSWORD`].

use crate::backend::{Backend, StatusResult};
use paritasd::control::{ArrayStatus, DeviceStatus, DiskContents, DiskInfo, MemberStatus};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// The demo's password.
pub const PASSWORD: &str = "demo";

/// How long the demo rebuild takes.
pub const REBUILD: Duration = Duration::from_secs(90);

const TB: u64 = 1_000_000_000_000;

#[derive(Debug, Default)]
struct State {
    stopped: bool,
    /// The disk that replaced disk 3, and when.
    replaced: Option<(PathBuf, Instant)>,
    /// Disks detached.
    detached: Vec<PathBuf>,
    /// Whether a rescan after a detach found the new disk.
    inserted: bool,
    /// The filesystem made on disk 4, if any.
    formatted: Option<String>,
}

/// The demo array.
#[derive(Debug, Default)]
pub struct Demo {
    state: Mutex<State>,
}

impl Demo {
    /// A demo array with disk 3 missing.
    pub fn new() -> Demo {
        Demo::default()
    }

    fn spares(state: &State) -> Vec<DiskInfo> {
        let disk = |path: &str, tb: u64, model: &str, contents| DiskInfo {
            path: path.into(),
            bytes: tb * TB,
            model: Some(model.into()),
            contents,
        };
        let mut disks = vec![
            disk(
                "/dev/sde",
                4,
                "Demo HDD 4TB",
                DiskContents::Unreadable {
                    why: "/dev/sde: read: Input/output error (os error 5)".into(),
                },
            ),
            disk("/dev/sdg", 8, "Demo HDD 8TB", DiskContents::Blank),
            disk("/dev/sdh", 2, "Demo HDD 2TB", DiskContents::Blank),
            disk("/dev/sdi", 4, "Demo HDD 4TB", DiskContents::Data),
            disk(
                "/dev/nvme0n1",
                1,
                "Demo SSD 1TB",
                DiskContents::InUse {
                    why: "it or a partition on it is mounted or in use".into(),
                },
            ),
            disk(
                "/dev/sdj",
                4,
                "Demo HDD 4TB",
                DiskContents::OtherArray {
                    array_uuid: "9a0e4c2d-17b3-4f6a-8d5e-2c41b07f9e13".into(),
                    member: "disk 1".into(),
                },
            ),
        ];
        if state.inserted {
            disks.push(disk("/dev/sdk", 8, "Demo HDD 8TB", DiskContents::Blank));
        }
        let used = state.replaced.as_ref().map(|(p, _)| p);
        disks.retain(|d| !state.detached.contains(&d.path) && Some(&d.path) != used);
        disks
    }
}

impl Backend for Demo {
    fn status(&self) -> StatusResult {
        let state = self.state.lock().unwrap();
        if state.stopped {
            return Ok(None);
        }
        let member = |name: &str, disk: &str, tb: u64| MemberStatus {
            name: name.into(),
            state: "active".into(),
            disk: Some(disk.into()),
            bytes: tb * TB,
            checkpoint: None,
            read_errors: 0,
        };
        let (disk3, emulated, spare, rebuilding) = match &state.replaced {
            None => (
                MemberStatus {
                    state: "missing".into(),
                    disk: None,
                    ..member("disk 3", "", 4)
                },
                true,
                Some(1),
                vec![],
            ),
            Some((path, at)) if at.elapsed() < REBUILD => {
                let done = at.elapsed().as_secs_f64() / REBUILD.as_secs_f64();
                (
                    MemberStatus {
                        state: "rebuilding".into(),
                        checkpoint: Some((done * (4 * TB) as f64) as u64 / 4096 * 4096),
                        ..member("disk 3", &path.to_string_lossy(), 4)
                    },
                    false,
                    Some(1),
                    vec!["disk 3".into()],
                )
            }
            Some((path, _)) => (
                member("disk 3", &path.to_string_lossy(), 4),
                false,
                Some(2),
                vec![],
            ),
        };
        let members = vec![
            member("disk 1", "/dev/sdc", 8),
            member("disk 2", "/dev/sdd", 8),
            disk3,
            MemberStatus {
                read_errors: 3,
                ..member("disk 4", "/dev/sdf", 4)
            },
            member("parity P", "/dev/sda", 8),
            member("parity Q", "/dev/sdb", 8),
        ];
        let devices = [8, 8, 4, 4]
            .into_iter()
            .enumerate()
            .map(|(slot, tb)| {
                let filesystem = match slot {
                    3 => state.formatted.clone(),
                    1 => Some("btrfs".into()),
                    _ => Some("xfs".into()),
                };
                let bytes = tb * TB;
                // Used: 71%, 38%, 92% of disks 1 to 3; a new filesystem's own.
                let used = [71, 38, 92, 0][slot] * bytes / 100 + 7_000_000_000;
                DeviceStatus {
                    name: format!("disk {}", slot + 1),
                    path: format!("/dev/ublkb{slot}").into(),
                    bytes,
                    emulated: slot == 2 && emulated,
                    mount_point: filesystem
                        .as_ref()
                        .map(|_| format!("/mnt/disk{}", slot + 1).into()),
                    space: filesystem.as_ref().map(|_| paritasd::fs::Space {
                        bytes: bytes - bytes / 200,
                        used,
                        free: bytes - bytes / 200 - used,
                    }),
                    filesystem,
                    mount_error: None,
                }
            })
            .collect();
        Ok(Some(ArrayStatus {
            pid: std::process::id(),
            array_uuid: "3f6c2a1e-8b4d-4e7a-9c15-0d2b6e8f4a71".into(),
            generation: 214,
            region_size: 64 << 20,
            members,
            devices,
            spare_redundancy: spare,
            rebuilding,
            dirty_regions: 2,
        }))
    }

    fn disks(&self) -> Result<Vec<DiskInfo>, String> {
        let state = self.state.lock().unwrap();
        if state.stopped {
            return Err("the array is not running".into());
        }
        Ok(Demo::spares(&state))
    }

    fn replace(&self, member: &str, disk: &Path) -> Result<String, String> {
        let spares = self.disks()?;
        let mut state = self.state.lock().unwrap();
        let member = paritasd::names::parse_member(member)?;
        let name = paritasd::names::member_name(member);
        if name != "disk 3" || state.replaced.is_some() {
            return Err(format!(
                "{name} is not missing; only a missing member can be replaced"
            ));
        }
        let Some(spare) = spares.iter().find(|d| d.path == disk) else {
            return Err(format!("{}: no such disk", disk.display()));
        };
        if spare.contents != DiskContents::Blank {
            return Err(format!(
                "{} is not blank; pass --force to destroy its contents",
                disk.display()
            ));
        }
        if spare.bytes < 4 * TB {
            return Err(format!("{} is too small for disk 3", disk.display()));
        }
        state.replaced = Some((disk.to_path_buf(), Instant::now()));
        Ok(format!(
            "disk 3 replaced by {}; rebuilding in the background",
            disk.display()
        ))
    }

    fn stop(&self) -> Result<String, String> {
        let mut state = self.state.lock().unwrap();
        if state.stopped {
            return Err("the array is not running".into());
        }
        state.stopped = true;
        Ok("stopping: the array devices are being removed (demo: restart paritas web --demo to start over)".into())
    }

    fn detach(&self, disk: &Path) -> Result<String, String> {
        let mut state = self.state.lock().unwrap();
        if state.stopped {
            return Err("the array is not running".into());
        }
        let Some(found) = Demo::spares(&state).into_iter().find(|d| d.path == disk) else {
            return Err(format!(
                "{} is in use (mounted, part of the array, or under another device); \
                 it cannot be detached",
                disk.display()
            ));
        };
        if matches!(found.contents, DiskContents::InUse { .. }) {
            return Err(format!(
                "{} is in use; it cannot be detached",
                disk.display()
            ));
        }
        state.detached.push(disk.to_path_buf());
        Ok(format!(
            "{} is spun down and detached: it can be pulled out now",
            disk.display()
        ))
    }

    fn rescan(&self) -> Result<String, String> {
        let mut state = self.state.lock().unwrap();
        if !state.detached.is_empty() {
            state.inserted = true;
        }
        Ok("asked 2 disk controller(s) to look for new disks".into())
    }

    fn format(&self, member: &str, filesystem: &str) -> Result<String, String> {
        let mut state = self.state.lock().unwrap();
        if state.stopped {
            return Err("the array is not running".into());
        }
        if !paritasd::fs::FILESYSTEMS.contains(&filesystem) {
            return Err(format!(
                "cannot make a {filesystem} filesystem: use xfs, btrfs or ext4"
            ));
        }
        let name = paritasd::names::member_name(paritasd::names::parse_member(member)?);
        let held = match name.as_str() {
            "disk 4" => state.formatted.clone(),
            "disk 2" => Some("btrfs".into()),
            "disk 1" | "disk 3" => Some("xfs".into()),
            _ => return Err(format!("{name} is not served")),
        };
        if let Some(fs) = held {
            return Err(format!(
                "{name} already holds a {fs} filesystem; to format it anyway, erase it first"
            ));
        }
        state.formatted = Some(filesystem.into());
        Ok(format!(
            "{name} formatted ({filesystem}) and mounted on /mnt/disk4"
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format() {
        let demo = Demo::new();
        let disk4 = |d: &Demo| d.status().unwrap().unwrap().devices[3].clone();
        assert_eq!(disk4(&demo).filesystem, None);
        assert!(
            demo.format("disk1", "xfs")
                .unwrap_err()
                .contains("already holds")
        );
        assert!(demo.format("disk4", "ntfs").is_err());
        assert!(demo.format("disk4", "ext4").unwrap().contains("/mnt/disk4"));
        let d = disk4(&demo);
        assert_eq!(d.filesystem.as_deref(), Some("ext4"));
        assert!(d.space.unwrap().free > 0);
        assert!(demo.format("disk4", "xfs").is_err(), "only once");
    }

    #[test]
    fn replace_and_stop() {
        let demo = Demo::new();
        let s = demo.status().unwrap().unwrap();
        assert_eq!(s.members[2].state, "missing");
        assert!(s.devices[2].emulated);
        assert!(
            demo.replace("disk3", Path::new("/dev/sdi")).is_err(),
            "not blank"
        );
        assert!(
            demo.replace("disk3", Path::new("/dev/sdh")).is_err(),
            "too small"
        );
        assert!(
            demo.replace("disk1", Path::new("/dev/sdg")).is_err(),
            "not missing"
        );
        demo.replace("disk3", Path::new("/dev/sdg")).unwrap();
        let s = demo.status().unwrap().unwrap();
        assert_eq!(s.members[2].state, "rebuilding");
        assert_eq!(s.rebuilding, ["disk 3"]);
        assert!(
            !demo
                .disks()
                .unwrap()
                .iter()
                .any(|d| d.path == Path::new("/dev/sdg"))
        );
        assert!(
            demo.replace("disk3", Path::new("/dev/sdg")).is_err(),
            "only once"
        );
        demo.stop().unwrap();
        assert_eq!(demo.status().unwrap(), None);
        assert!(demo.stop().is_err());
    }

    #[test]
    fn hot_swap() {
        let demo = Demo::new();
        let paths =
            |d: &Demo| -> Vec<PathBuf> { d.disks().unwrap().into_iter().map(|d| d.path).collect() };
        assert!(paths(&demo).contains(&PathBuf::from("/dev/sde")));
        assert!(demo.detach(Path::new("/dev/sdc")).is_err(), "an array disk");
        assert!(demo.detach(Path::new("/dev/nvme0n1")).is_err(), "in use");
        demo.rescan().unwrap();
        assert!(
            !paths(&demo).contains(&PathBuf::from("/dev/sdk")),
            "nothing new yet"
        );
        demo.detach(Path::new("/dev/sde")).unwrap();
        assert!(!paths(&demo).contains(&PathBuf::from("/dev/sde")));
        demo.rescan().unwrap();
        assert!(paths(&demo).contains(&PathBuf::from("/dev/sdk")));
        demo.replace("disk3", Path::new("/dev/sdk")).unwrap();
        assert!(!paths(&demo).contains(&PathBuf::from("/dev/sdk")));
    }
}

//! Filesystems on the array devices: finding what is on a device, making a
//! filesystem, and mounting each device at `/mnt/disk<N>`.
//!
//! `paritas serve` runs in its own mount namespace (so that mounts do not
//! pin the devices in it), so it mounts and unmounts through child
//! processes that enter the system's mount namespace (that of process 1)
//! first. Filesystems are made with the usual tools (`mkfs.xfs`,
//! `mkfs.btrfs`, `mkfs.ext4`) and found with `blkid`.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Where devices are mounted by default: `/mnt/disk1`, `/mnt/disk2`, …
pub const DEFAULT_MOUNT_ROOT: &str = "/mnt";

/// Filesystems that can be made, and are mounted.
pub const FILESYSTEMS: [&str; 3] = ["xfs", "btrfs", "ext4"];

/// The filesystem made when none is named.
pub const DEFAULT_FILESYSTEM: &str = "xfs";

/// Where data slot `slot` is mounted under `root`.
pub fn mount_point(root: &Path, slot: usize) -> PathBuf {
    root.join(format!("disk{}", slot + 1))
}

/// What is on a device.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Contents {
    /// No filesystem or partition table was found.
    Nothing,
    /// A filesystem of this type (as `blkid` names it).
    Filesystem(String),
    /// A partition table of this type.
    Partitioned(String),
}

/// Space on a mounted filesystem, in bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Space {
    /// Its size.
    pub bytes: u64,
    /// What is used.
    pub used: u64,
    /// What can still be written (by root: the reserve is counted).
    pub free: u64,
}

/// Turns `\040`-style escapes in `/proc/*/mountinfo` back into characters.
pub(crate) fn unescape(field: &str) -> String {
    let bytes = field.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let octal = bytes
            .get(i + 1..i + 4)
            .filter(|d| d.iter().all(|b| (b'0'..=b'7').contains(b)));
        if let (b'\\', Some(d)) = (bytes[i], octal) {
            out.push(d.iter().fold(0u8, |n, b| n.wrapping_mul(8) + (b - b'0')));
            i += 4;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The mount points of the device `source` (such as `/dev/ublkb0`),
/// numbered `dev` ("major:minor"), in a `mountinfo` listing. Either can
/// match: btrfs, for one, shows an anonymous device number instead.
pub fn mount_points_in(mountinfo: &str, dev: &str, source: &Path) -> Vec<PathBuf> {
    mountinfo
        .lines()
        .filter_map(|line| {
            let (before, after) = line.split_once(" - ")?;
            let fields: Vec<&str> = before.split(' ').collect();
            let mounted_from = after.split(' ').nth(1).map(unescape);
            let matches = fields.get(2) == Some(&dev)
                || mounted_from.is_some_and(|s| Path::new(&s) == source);
            if matches {
                fields.get(4).map(|p| unescape(p).into())
            } else {
                None
            }
        })
        .collect()
}

/// Whether `path` is `point` or inside it.
#[cfg(any(target_os = "linux", test))]
fn within(path: &Path, point: &Path) -> bool {
    path.starts_with(point)
}

#[cfg(target_os = "linux")]
pub use sys::*;

#[cfg(target_os = "linux")]
mod sys {
    use super::*;
    use std::os::unix::process::CommandExt;
    use std::process::Command;

    /// A command run in the system's mount namespace.
    fn host_command(program: &str) -> Result<Command, String> {
        use std::os::fd::{AsRawFd, OwnedFd};
        let ns: OwnedFd = std::fs::File::open("/proc/1/ns/mnt")
            .map_err(|e| format!("/proc/1/ns/mnt: {e}"))?
            .into();
        let mut cmd = Command::new(program);
        // SAFETY: setns is async-signal-safe; the descriptor stays open in
        // the child until exec (it is close-on-exec).
        unsafe {
            cmd.pre_exec(move || {
                if libc::setns(ns.as_raw_fd(), libc::CLONE_NEWNS) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        Ok(cmd)
    }

    /// Runs `cmd`, returning its standard output, or its error output if it
    /// fails.
    fn run(cmd: &mut Command, what: &str) -> Result<String, String> {
        let out = cmd
            .stdin(std::process::Stdio::null())
            .output()
            .map_err(|e| format!("cannot run {what}: {e}"))?;
        if out.status.success() {
            return Ok(String::from_utf8_lossy(&out.stdout).into_owned());
        }
        let err = String::from_utf8_lossy(&out.stderr);
        let err = err.trim();
        Err(if err.is_empty() {
            format!("{what} failed ({})", out.status)
        } else {
            err.lines().last().unwrap_or(err).to_owned()
        })
    }

    /// Runs `program` with `args` in the system's mount namespace.
    pub fn host_run(program: &str, args: &[&std::ffi::OsStr]) -> Result<(), String> {
        let mut cmd = host_command(program)?;
        cmd.args(args);
        run(&mut cmd, program).map(drop)
    }

    /// What is on `dev`, as `blkid` finds it (reading the device itself,
    /// not a cache).
    pub fn probe(dev: &Path) -> Result<Contents, String> {
        let out = Command::new("blkid")
            .args(["-p", "-o", "export"])
            .arg(dev)
            .stdin(std::process::Stdio::null())
            .output()
            .map_err(|e| format!("cannot run blkid: {e}"))?;
        match out.status.code() {
            // Nothing found.
            Some(2) => return Ok(Contents::Nothing),
            Some(0) => {}
            _ => {
                return Err(format!(
                    "blkid {}: {}",
                    dev.display(),
                    String::from_utf8_lossy(&out.stderr).trim()
                ));
            }
        }
        let text = String::from_utf8_lossy(&out.stdout);
        let value = |key: &str| {
            text.lines()
                .find_map(|l| l.strip_prefix(key)?.strip_prefix('='))
                .map(str::to_owned)
        };
        Ok(match (value("TYPE"), value("PTTYPE")) {
            (Some(t), _) => Contents::Filesystem(t),
            (None, Some(t)) => Contents::Partitioned(t),
            (None, None) => Contents::Nothing,
        })
    }

    /// Makes a filesystem of type `fs` (one of [`FILESYSTEMS`]) on `dev`,
    /// labelled `label`. Nothing is discarded: the array keeps parity over
    /// every block.
    pub fn make(dev: &Path, fs: &str, label: &str) -> Result<(), String> {
        let mut cmd = Command::new(format!("mkfs.{fs}"));
        match fs {
            "xfs" => cmd.args(["-q", "-K", "-L", label]),
            "btrfs" => cmd.args(["-q", "-K", "-L", label]),
            "ext4" => cmd.args(["-q", "-E", "nodiscard", "-L", label]),
            _ => {
                return Err(format!(
                    "cannot make a {fs} filesystem: use xfs, btrfs or ext4"
                ));
            }
        };
        run(cmd.arg(dev), &format!("mkfs.{fs}"))?;
        Ok(())
    }

    /// Mounts `dev`, holding a filesystem of type `fs`, on `point` in the
    /// system's mount namespace, making `point` if needed.
    pub fn mount(dev: &Path, point: &Path, fs: &str) -> Result<(), String> {
        let mut cmd = host_command("mount")?;
        cmd.args(["--mkdir=0755", "-t", fs, "-o", "noatime"])
            .arg(dev)
            .arg(point);
        run(&mut cmd, "mount").map(drop)
    }

    /// Unmounts `point` in the system's mount namespace.
    pub fn unmount(point: &Path) -> Result<(), String> {
        let mut cmd = host_command("umount")?;
        cmd.arg(point);
        run(&mut cmd, "umount").map(drop)
    }

    /// Where the device `/dev/<name>` is mounted in the system's mount
    /// namespace.
    pub fn mount_points(name: &str) -> Vec<PathBuf> {
        let Ok(dev) = std::fs::read_to_string(format!("/sys/block/{name}/dev")) else {
            return Vec::new();
        };
        let source = Path::new("/dev").join(name);
        std::fs::read_to_string("/proc/1/mountinfo")
            .map(|m| mount_points_in(&m, dev.trim(), &source))
            .unwrap_or_default()
    }

    /// Space on the filesystem mounted on `point` in the system's mount
    /// namespace.
    pub fn space(point: &Path) -> Option<Space> {
        use std::os::unix::ffi::OsStrExt;
        let path = Path::new("/proc/1/root").join(point.strip_prefix("/").unwrap_or(point));
        let c = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
        // SAFETY: statvfs fills the struct; the path is a valid C string.
        let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
        if unsafe { libc::statvfs(c.as_ptr(), &mut st) } != 0 {
            return None;
        }
        let unit = st.f_frsize as u64;
        let bytes = st.f_blocks as u64 * unit;
        let free = st.f_bfree as u64 * unit;
        Some(Space {
            bytes,
            used: bytes.saturating_sub(free),
            free,
        })
    }

    /// Processes with a file, directory or root inside `point`, as
    /// "name (pid N)", for saying why it cannot be unmounted.
    pub fn users_of(point: &Path) -> Vec<String> {
        let mut users = Vec::new();
        let Ok(procs) = std::fs::read_dir("/proc") else {
            return users;
        };
        for proc in procs.flatten() {
            let name = proc.file_name();
            let Some(pid) = name
                .to_str()
                .filter(|n| n.bytes().all(|b| b.is_ascii_digit()))
            else {
                continue;
            };
            let dir = proc.path();
            let mut links = vec![dir.join("cwd"), dir.join("root")];
            if let Ok(fds) = std::fs::read_dir(dir.join("fd")) {
                links.extend(fds.flatten().map(|f| f.path()));
            }
            let uses = links
                .iter()
                .filter_map(|l| std::fs::read_link(l).ok())
                .any(|target| within(&target, point));
            if uses && pid != std::process::id().to_string() {
                let comm = std::fs::read_to_string(dir.join("comm")).unwrap_or_default();
                users.push(format!("{} (pid {pid})", comm.trim()));
            }
        }
        users
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mountinfo() {
        let info = "\
22 1 8:1 / / rw,relatime shared:1 - ext4 /dev/sda1 rw
40 22 259:0 / /mnt/disk1 rw,noatime shared:20 - xfs /dev/ublkb0 rw
41 22 259:1 / /mnt/my\\040disk rw,noatime shared:21 - xfs /dev/ublkb1 rw
42 22 259:0 / /srv/again rw shared:22 - xfs /dev/ublkb0 rw
43 22 0:47 / /mnt/disk3 rw,noatime shared:160 - btrfs /dev/ublkb2 rw";
        let points = |dev, name: &str| mount_points_in(info, dev, &Path::new("/dev").join(name));
        assert_eq!(
            points("259:0", "ublkb0"),
            [PathBuf::from("/mnt/disk1"), PathBuf::from("/srv/again")]
        );
        assert_eq!(points("259:1", "ublkb1"), [PathBuf::from("/mnt/my disk")]);
        assert_eq!(
            points("259:2", "ublkb2"),
            [PathBuf::from("/mnt/disk3")],
            "btrfs"
        );
        assert!(points("259:3", "ublkb3").is_empty());
    }

    #[test]
    fn points() {
        assert_eq!(mount_point(Path::new("/mnt"), 0), Path::new("/mnt/disk1"));
        assert!(within(Path::new("/mnt/disk1/a/b"), Path::new("/mnt/disk1")));
        assert!(!within(Path::new("/mnt/disk10"), Path::new("/mnt/disk1")));
    }
}

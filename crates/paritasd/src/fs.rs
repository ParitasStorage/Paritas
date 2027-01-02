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

/// Whether a device of `device` bytes has room that its filesystem, of type
/// `fs` and `filesystem` bytes, does not use: more than the filesystem's own
/// tables. ext4 has the most, up to a fourteenth on a small device; XFS leaves
/// out its log, of at most 2 GiB, and Btrfs next to nothing.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn outgrown(device: u64, filesystem: u64, fs: &str) -> bool {
    let own = match fs {
        "ext4" => (device / 14).max(64 << 20),
        _ => (device / 200).max(100 << 20),
    };
    device.saturating_sub(filesystem) > own
}

/// What is on a device.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Contents {
    /// Nothing: its start and its end are zeros.
    Nothing,
    /// Data that is not known: neither a filesystem nor a partition table is
    /// recognised, but it is not empty. It may be a filesystem whose first
    /// blocks are damaged.
    Unknown,
    /// A filesystem of this type (as `blkid` names it).
    Filesystem(String),
    /// A partition table of this type.
    Partitioned(String),
    /// A disk of LUKS (see [`crate::crypt`]): what is on it is seen once it is
    /// opened.
    Encrypted,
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

/// The mounts below `folder` in a `mountinfo`, the innermost first.
pub fn mounted_below(mountinfo: &str, folder: &Path) -> Vec<PathBuf> {
    let points = mountinfo.lines().filter_map(|l| l.split(' ').nth(4));
    let mut below: Vec<PathBuf> = points
        .map(|p| PathBuf::from(unescape(p)))
        .filter(|p| p.starts_with(folder) && p != folder)
        .collect();
    below.reverse();
    below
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
                || mounted_from.is_some_and(|s| crate::crypt::named(Path::new(&s)) == source);
            if matches {
                fields.get(4).map(|p| unescape(p).into())
            } else {
                None
            }
        })
        .collect()
}

/// A mount an array server makes: a data slot's filesystem, or a share.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArrayMount {
    /// Where it is mounted.
    pub point: PathBuf,
    /// For a data slot's filesystem, the device's name (`ublkb0`); `None`
    /// for a share.
    pub device: Option<String>,
}

/// The mounts in a `mountinfo` listing that an array server makes: any
/// filesystem on a ublk device (`/dev/ublkbN`), or on what is opened of an
/// encrypted one, and the shares' mergerfs mounts (`share:<name>`). Deepest first, so they can be taken off in
/// order.
pub fn array_mounts_in(mountinfo: &str) -> Vec<ArrayMount> {
    let mut found: Vec<ArrayMount> = mountinfo
        .lines()
        .filter_map(|line| {
            let (before, after) = line.split_once(" - ")?;
            let point: PathBuf = unescape(before.split(' ').nth(4)?).into();
            let mut after = after.split(' ');
            let fstype = after.next()?;
            let source = unescape(after.next()?);
            let source = crate::crypt::named(Path::new(&source));
            let source = source.to_string_lossy();
            let device = source
                .strip_prefix("/dev/")
                .filter(|n| {
                    n.strip_prefix("ublkb")
                        .is_some_and(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()))
                })
                .map(str::to_owned)
                .or_else(|| {
                    let slot = crate::crypt::slot_of(source.strip_prefix("/dev/mapper/")?)?;
                    Some(format!("ublkb{slot}"))
                });
            let share = fstype == "fuse.mergerfs" && source.starts_with("share:");
            (device.is_some() || share).then_some(ArrayMount { point, device })
        })
        .collect();
    found.sort_by_key(|m| std::cmp::Reverse(m.point.components().count()));
    found
}

/// The mounts in a `mountinfo` listing of what is opened of encrypted partitions,
/// the cache's and the pools': as long as one is there, in whichever namespace,
/// they cannot be closed.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn opened_mounts_in(mountinfo: &str) -> Vec<PathBuf> {
    let its = mountinfo.lines().filter_map(|line| {
        let (before, after) = line.split_once(" - ")?;
        let source = unescape(after.split(' ').nth(1)?);
        crate::crypt::part_of(&crate::crypt::named(Path::new(&source)))?;
        Some(unescape(before.split(' ').nth(4)?).into())
    });
    let mut its: Vec<PathBuf> = its.collect();
    its.reverse();
    its
}

/// What a program that failed says of it: its last line, but not one that only
/// names its manual, as `mount.cifs` ends with.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn last_words(stderr: &str) -> &str {
    let lines = || stderr.lines().map(str::trim).filter(|l| !l.is_empty());
    let own = lines().rfind(|l| !l.starts_with("Refer to the "));
    own.or(lines().next_back()).unwrap_or_default()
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
    pub(crate) fn host_command(program: &str) -> Result<Command, String> {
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
        Err(match super::last_words(&err) {
            "" => format!("{what} failed ({})", out.status),
            words => words.to_owned(),
        })
    }

    /// Runs `program` with `args` in the system's mount namespace: its
    /// standard output, or its error output if it fails.
    pub fn host_output(program: &str, args: &[&std::ffi::OsStr]) -> Result<String, String> {
        let mut cmd = host_command(program)?;
        cmd.args(args);
        run(&mut cmd, program)
    }

    /// Runs `program` with `args` in the system's mount namespace, with
    /// `input` on its standard input: its output.
    pub fn host_feed(program: &str, args: &[&str], input: &str) -> Result<String, String> {
        use std::io::Write;
        let fail = |e: std::io::Error| format!("cannot run {program}: {e}");
        let mut child = host_command(program)?
            .args(args)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .map_err(fail)?;
        if let Some(mut to) = child.stdin.take() {
            to.write_all(input.as_bytes()).map_err(fail)?;
        }
        let out = child.wait_with_output().map_err(fail)?;
        if out.status.success() {
            Ok(String::from_utf8_lossy(&out.stdout).into_owned())
        } else {
            Err(format!(
                "{program}: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ))
        }
    }

    /// Runs `program` with `args` in the system's mount namespace, and has
    /// `hear` take each line it writes to standard error as it comes. If it
    /// fails, the last lines not taken say why.
    pub fn host_listen(
        program: &str,
        args: &[&str],
        hear: &mut dyn FnMut(&str) -> bool,
    ) -> Result<(), String> {
        use std::io::BufRead;
        let fail = |e: std::io::Error| format!("cannot run {program}: {e}");
        let mut child = host_command(program)?
            .args(args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .map_err(fail)?;
        let mut last = std::collections::VecDeque::new();
        if let Some(from) = child.stderr.take() {
            for line in std::io::BufReader::new(from).split(b'\n') {
                let Ok(line) = line else { break };
                let line = String::from_utf8_lossy(&line);
                let line = line.trim_end();
                if !hear(line) && !line.trim().is_empty() {
                    last.push_back(line.trim().to_string());
                    if last.len() > 5 {
                        last.pop_front();
                    }
                }
            }
        }
        if child.wait().map_err(fail)?.success() {
            Ok(())
        } else {
            let last: Vec<String> = last.into();
            Err(format!("{program}: {}", last.join("\n")))
        }
    }

    /// Runs `program` with `args` in the system's mount namespace.
    pub fn host_run(program: &str, args: &[&std::ffi::OsStr]) -> Result<(), String> {
        let mut cmd = host_command(program)?;
        cmd.args(args);
        run(&mut cmd, program).map(drop)
    }

    /// What is on `dev`, as `blkid` finds it (reading the device itself,
    /// not a cache). Where it finds nothing, the start and the end are
    /// looked at, to tell data that is not known from an empty device.
    pub fn probe(dev: &Path) -> Result<Contents, String> {
        match probe_with(dev, &[])? {
            Contents::Nothing => match crate::array::is_blank(dev) {
                Ok(true) => Ok(Contents::Nothing),
                // What cannot be read is not taken for nothing.
                Ok(false) | Err(_) => Ok(Contents::Unknown),
            },
            found => Ok(found),
        }
    }

    /// [`probe`], looking only for the filesystems Paritas mounts
    /// ([`super::FILESYSTEMS`]): blkid's other probes read elsewhere on the
    /// device, and a read there that fails makes it find nothing at all.
    pub fn probe_filesystems(dev: &Path) -> Result<Contents, String> {
        let known = format!("{},crypto_LUKS", super::FILESYSTEMS.join(","));
        probe_with(dev, &["-n", &known])
    }

    fn probe_with(dev: &Path, extra: &[&str]) -> Result<Contents, String> {
        let out = Command::new("blkid")
            .args(["-p", "-o", "export"])
            .args(extra)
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
            (Some(t), _) if t == "crypto_LUKS" => Contents::Encrypted,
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
        mount_with(dev, point, fs, "noatime")
    }

    /// Grows the filesystem of `dev`, mounted on `point`, to the device's
    /// size, if that is larger by more than a filesystem takes for itself.
    /// It goes on as it is if that does not work.
    pub fn grow(dev: &Path, point: &Path, fs: &str) {
        let device = crate::device::BlockDevice::open(dev, false).map_or(0, |d| d.size());
        let Some(space) = space(point) else {
            return;
        };
        if !super::outgrown(device, space.bytes, fs) {
            return;
        }
        let point = point.as_os_str();
        let grown = match fs {
            "xfs" => host_run("xfs_growfs", &[point]),
            "ext4" => host_run("resize2fs", &[dev.as_os_str()]),
            "btrfs" => host_run(
                "btrfs",
                &[
                    "filesystem".as_ref(),
                    "resize".as_ref(),
                    "max".as_ref(),
                    point,
                ],
            ),
            _ => return,
        };
        match grown {
            Ok(()) => eprintln!("paritasd: {}: its filesystem was grown", dev.display()),
            Err(e) => eprintln!(
                "paritasd: {}: its filesystem did not grow: {e}",
                dev.display()
            ),
        }
    }

    /// Mounts `dev` on `point` in the system's mount namespace with mount
    /// `options`, making `point` if needed.
    pub fn mount_with(dev: &Path, point: &Path, fs: &str, options: &str) -> Result<(), String> {
        let mut cmd = host_command("mount")?;
        cmd.args(["--mkdir=0755", "-t", fs, "-o", options])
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

    /// What is mounted in folders below `point` in the system's mount
    /// namespace, the innermost first: `point` cannot be unmounted before.
    pub fn mounts_inside(point: &Path) -> Vec<PathBuf> {
        let mounts = std::fs::read_to_string("/proc/1/mountinfo").unwrap_or_default();
        super::mounted_below(&mounts, point)
    }

    /// Unmounts `point` in the system's mount namespace at once, even if
    /// in use (`umount -l`): for a disk that is gone.
    pub fn unmount_lazy(point: &Path) -> Result<(), String> {
        let mut cmd = host_command("umount")?;
        cmd.arg("-l").arg(point);
        run(&mut cmd, "umount").map(drop)
    }

    /// Takes off, in this process's own mount namespace, every mount an
    /// array server makes (see [`array_mounts_in`]). A server's private
    /// namespace starts as a copy of the system's: if an earlier server
    /// died without stopping, the copy holds its filesystems, which pin its
    /// devices, and the kernel never finishes deleting them, so the new
    /// devices (with the same numbers) cannot be made. The server mounts
    /// nothing in its own namespace, so it needs none of them.
    pub fn detach_copied_mounts() {
        let Ok(info) = std::fs::read_to_string("/proc/self/mountinfo") else {
            return;
        };
        let its = array_mounts_in(&info).into_iter().map(|m| m.point);
        for point in its.chain(super::opened_mounts_in(&info)) {
            use std::os::unix::ffi::OsStrExt;
            if let Ok(c) = std::ffi::CString::new(point.as_os_str().as_bytes()) {
                // SAFETY: a valid C string; MNT_DETACH needs nothing else.
                unsafe { libc::umount2(c.as_ptr(), libc::MNT_DETACH) };
            }
        }
    }

    /// Takes off, in the system's mount namespace, the mounts left by an
    /// array server that ended without stopping (killed, or crashed): a
    /// filesystem whose ublk device is gone, and a share whose mergerfs
    /// process is gone ("transport endpoint is not connected"). Their
    /// files cannot be reached anyway, and they would stop the array being
    /// mounted there again. Returns what was taken off. Only call it
    /// before this server makes its own devices.
    pub fn detach_dead_mounts() -> Vec<PathBuf> {
        let Ok(info) = std::fs::read_to_string("/proc/1/mountinfo") else {
            return Vec::new();
        };
        let mut gone = Vec::new();
        for m in array_mounts_in(&info) {
            let dead = match &m.device {
                Some(name) => !Path::new("/sys/block").join(name).exists(),
                None => {
                    let path = Path::new("/proc/1/root")
                        .join(m.point.strip_prefix("/").unwrap_or(&m.point));
                    std::fs::metadata(&path)
                        .is_err_and(|e| e.raw_os_error() == Some(libc::ENOTCONN))
                }
            };
            if !dead {
                continue;
            }
            let detached = host_command("umount")
                .and_then(|mut cmd| run(cmd.arg("--lazy").arg(&m.point), "umount").map(drop));
            if detached.is_ok() {
                gone.push(m.point);
            }
        }
        crate::crypt::close_dead();
        gone
    }

    /// Takes off every share, in the system's mount namespace, whoever uses it:
    /// the devices under them are about to go, and a share left without them
    /// would take files into memory.
    pub fn detach_shares() {
        let info = std::fs::read_to_string("/proc/1/mountinfo").unwrap_or_default();
        for m in array_mounts_in(&info).iter().filter(|m| m.device.is_none()) {
            let detached = host_command("umount")
                .and_then(|mut cmd| run(cmd.arg("--lazy").arg(&m.point), "umount").map(drop));
            if let Err(e) = detached {
                eprintln!("paritasd: {}: {e}", m.point.display());
            }
        }
    }

    /// What is opened of the encrypted device `/dev/<name>`, if it is one and
    /// this server opened it: as the kernel calls it (`dm-0`), and where it is.
    pub fn opened(name: &str) -> Option<(String, PathBuf)> {
        let holders = std::fs::read_dir(format!("/sys/class/block/{name}/holders")).ok()?;
        holders.flatten().find_map(|holder| {
            let dm = holder.file_name().to_string_lossy().into_owned();
            let called = std::fs::read_to_string(format!("/sys/block/{dm}/dm/name")).ok()?;
            let called = called.trim();
            crate::crypt::is_ours(called).then(|| (dm, Path::new("/dev/mapper").join(called)))
        })
    }

    /// Where the device `/dev/<name>` is mounted in the system's mount
    /// namespace, or what is opened of it if it is encrypted.
    pub fn mount_points(name: &str) -> Vec<PathBuf> {
        let (name, source) = match opened(name) {
            Some((dm, at)) => (dm, at),
            None => (name.to_owned(), Path::new("/dev").join(name)),
        };
        let Ok(dev) = std::fs::read_to_string(format!("/sys/block/{name}/dev")) else {
            return Vec::new();
        };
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
        pids_of(point)
            .into_iter()
            .map(|pid| {
                let comm = std::fs::read_to_string(format!("/proc/{pid}/comm")).unwrap_or_default();
                format!("{} (pid {pid})", comm.trim())
            })
            .collect()
    }

    /// Ends the programs that use a file or folder on the filesystem mounted
    /// on `point`: asked to, or at once if `now`. For when the system goes
    /// down: who they are, in words.
    pub fn end_users_of(point: &Path, now: bool) -> Vec<String> {
        let users = users_of(point);
        for pid in pids_of(point) {
            // SAFETY: a plain system call; never this process, nor init.
            unsafe { libc::kill(pid, if now { libc::SIGKILL } else { libc::SIGTERM }) };
        }
        users
    }

    /// The processes that use a file or folder on the filesystem mounted on
    /// `point`, but for this one and init.
    fn pids_of(point: &Path) -> Vec<i32> {
        let mut users = Vec::new();
        let Ok(procs) = std::fs::read_dir("/proc") else {
            return users;
        };
        for proc in procs.flatten() {
            let name = proc.file_name();
            let Some(pid) = name.to_str().and_then(|n| n.parse::<i32>().ok()) else {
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
            if uses && pid > 1 && pid as u32 != std::process::id() {
                users.push(pid);
            }
        }
        users
    }
}

/// A count that moves whenever something is changed on the mounted filesystem
/// of the block device that the kernel calls `device` (`ublkb0`): not when it
/// is only read, nor while nothing happens. The disk is not asked for it. `None`
/// for a filesystem that has none.
pub fn changes(device: &str) -> Option<String> {
    let of_xfs = Path::new("/sys/fs/xfs").join(device).join("stats/stats");
    if let Ok(text) = std::fs::read_to_string(of_xfs) {
        return xfs_changes(&text);
    }
    std::fs::read_dir("/sys/fs/btrfs")
        .ok()?
        .flatten()
        .map(|fs| fs.path())
        .find(|fs| fs.join("devices").join(device).exists())
        .and_then(|fs| std::fs::read_to_string(fs.join("generation")).ok())
        .map(|generation| generation.trim().to_string())
}

/// What XFS counts of its changes, out of all that it counts.
fn xfs_changes(stats: &str) -> Option<String> {
    // The lines, and which of their numbers.
    const CHANGES: [(&str, &[usize]); 4] = [
        // Room given to files, and taken back.
        ("extent_alloc", &[0, 1, 2, 3]),
        // Names made and removed; not those looked for, nor folders read.
        ("dir", &[1, 2]),
        // Transactions; not those that wait for the disk, which are its own
        // when nothing happens.
        ("trans", &[1]),
        // Writes; not reads.
        ("rw", &[0]),
    ];
    let mut out = String::new();
    for (name, which) in CHANGES {
        let line = stats
            .lines()
            .find_map(|l| l.strip_prefix(name)?.strip_prefix(' '))?;
        let numbers: Vec<&str> = line.split_whitespace().collect();
        for n in which {
            out.push_str(numbers.get(*n)?);
            out.push(' ');
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_xfs_counts_of_its_changes() {
        let idle = "extent_alloc 2 256 1 370\nabt 0 0 0 0\ndir 24 3 2 3620\ntrans 4 19 0\n\
                    rw 1 2\nxpc 0 5 0\n";
        assert_eq!(xfs_changes(idle).unwrap(), "2 256 1 370 3 2 19 1 ");
        // Folders and files read, and its own transactions.
        let read = idle
            .replace("dir 24 3 2 3620", "dir 30 3 2 3990")
            .replace("trans 4", "trans 9")
            .replace("rw 1 2", "rw 1 77");
        assert_eq!(xfs_changes(&read), xfs_changes(idle));
        for (from, to) in [
            ("19", "20"),
            ("rw 1", "rw 2"),
            ("3 2", "3 3"),
            ("370", "371"),
        ] {
            assert_ne!(xfs_changes(&idle.replace(from, to)), xfs_changes(idle));
        }
        assert!(xfs_changes("dir 1").is_none() && changes("none-such").is_none());
    }

    #[test]
    fn what_is_mounted_below() {
        let info = "40 22 259:0 / /mnt/disk1 rw - xfs /dev/ublkb0 rw\n\
                    50 40 0:66 / /mnt/disk1/.paritas/docker/overlay2/a/merged rw - overlay overlay rw\n\
                    51 50 0:67 / /mnt/disk1/.paritas/docker/overlay2/a/merged/x\\040y rw - tmpfs tmpfs rw\n\
                    52 22 0:68 / /mnt/disk1/.paritas/dockers rw - tmpfs tmpfs rw\n";
        let below = mounted_below(info, Path::new("/mnt/disk1/.paritas/docker"));
        let merged = Path::new("/mnt/disk1/.paritas/docker/overlay2/a/merged");
        assert_eq!(below, [merged.join("x y"), merged.to_path_buf()]);
    }

    #[test]
    fn a_device_has_outgrown_its_filesystem() {
        let (gib, tb) = (1u64 << 30, 1_000_000_000_000u64);
        // As made on the whole of it, with their own tables taken off.
        for (device, filesystem, fs) in [
            (gib, gib - (64 << 20), "xfs"),
            (8 * tb, 8 * tb - 2 * gib, "xfs"),
            (4 * tb, 4 * tb, "btrfs"),
            (4 * tb, 4 * tb / 100 * 98, "ext4"),
            (4 * tb, 5 * tb, "xfs"),
        ] {
            assert!(!outgrown(device, filesystem, fs), "{device} {fs}");
        }
        // Grown by a twentieth, and by a third.
        assert!(outgrown(21 * tb, 20 * tb - 2 * gib, "xfs"));
        assert!(outgrown(4 * gib, 3 * gib - (64 << 20), "xfs"));
        assert!(outgrown(8 * tb, 6 * tb, "ext4"));
    }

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
    fn array_mounts() {
        let info = "\
22 1 8:1 / / rw,relatime shared:1 - ext4 /dev/sda1 rw
40 22 259:0 / /mnt/disk1 rw,noatime shared:20 - xfs /dev/ublkb0 rw
41 22 259:1 / /mnt/disk2 rw,noatime shared:21 - xfs /dev/ublkb12 rw
44 22 0:50 / /mnt/user/my\\040films rw shared:30 - fuse.mergerfs share:My__Films rw
45 22 0:51 / /mnt/other rw shared:31 - fuse.mergerfs pool rw
46 22 8:17 / /mnt/usb rw shared:32 - xfs /dev/sdb1 rw
47 22 259:9 / /mnt/x rw shared:33 - xfs /dev/ublkbx rw
48 22 253:0 / /mnt/disk4/deep/er rw shared:34 - xfs /dev/mapper/paritas-disk4 rw
49 22 253:1 / /mnt/other rw shared:35 - xfs /dev/mapper/vg-root rw";
        let found = array_mounts_in(info);
        let points: Vec<&Path> = found.iter().map(|m| m.point.as_path()).collect();
        assert_eq!(
            points,
            [
                Path::new("/mnt/disk4/deep/er"),
                Path::new("/mnt/user/my films"),
                Path::new("/mnt/disk1"),
                Path::new("/mnt/disk2")
            ],
            "deepest first; not other mergerfs pools, other disks or other names"
        );
        // What is opened of an encrypted disk: gone when that is.
        assert_eq!(found[0].device.as_deref(), Some("ublkb3"));
        assert_eq!(found[1].device, None);
        assert_eq!(found[3].device.as_deref(), Some("ublkb12"));
    }

    #[test]
    fn mounts_of_opened_partitions() {
        let info = "\
40 22 253:0 / /mnt/disk1 rw shared:20 - xfs /dev/mapper/paritas-disk1 rw
41 22 0:47 / /mnt/cache rw - btrfs /dev/mapper/paritas-fast-6a0c1f0e-1111-4222-8333-444455556666 rw
42 41 0:48 / /mnt/cache/in\\040it rw - btrfs /dev/mapper/paritas-fast-6a0c1f0e-1111-4222-8333-444455556666-2 rw
43 22 8:1 / /mnt/other rw - xfs /dev/sdb1 rw";
        assert_eq!(
            opened_mounts_in(info),
            [
                PathBuf::from("/mnt/cache/in it"),
                PathBuf::from("/mnt/cache")
            ]
        );
    }

    #[test]
    fn points() {
        assert_eq!(mount_point(Path::new("/mnt"), 0), Path::new("/mnt/disk1"));
        assert!(within(Path::new("/mnt/disk1/a/b"), Path::new("/mnt/disk1")));
        assert!(!within(Path::new("/mnt/disk10"), Path::new("/mnt/disk1")));
    }
}

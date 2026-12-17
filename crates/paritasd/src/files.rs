//! The file browser's work, for the web page's *Files*: the places files
//! are browsed (the shares, the array's disks, and unassigned disks once
//! mounted for it), listing a folder, making, renaming, copying, moving and
//! deleting, and opening a file for the web server to send or fill.
//!
//! Every path is resolved beneath its place's folder (`openat2` with
//! `RESOLVE_BENEATH`): a symbolic link inside a share never leads out of
//! it. Nothing is overwritten: a name taken is refused, skipped, or kept
//! beside under a new name ("movie (1).mp4"), as asked. Copies, moves and
//! deletions run in the background as jobs ([`FileJobs`]), which can be
//! cancelled; a move between filesystems copies, makes sure the copy is on
//! the disk and complete, and only then removes the original.
//!
//! New files and folders take their folder's owner and group, and its
//! permissions: in a share (owned by root and `users`, writable by the
//! group) they are writable by every user, as files written over SMB are;
//! in a user's own folder they stay theirs.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// The folder (under the mount root) where unassigned disks are mounted to
/// browse them: `/mnt/disks/<name>`.
pub const UNASSIGNED_DIR: &str = "disks";

/// The prefix of an upload's file until it is complete.
pub const UPLOAD_PREFIX: &str = ".paritas-upload-";

/// Filesystems an unassigned disk is mounted with, as `blkid` names them,
/// and the type `mount` is given.
pub const MOUNTABLE: [(&str, &str); 8] = [
    ("xfs", "xfs"),
    ("ext4", "ext4"),
    ("ext3", "ext3"),
    ("ext2", "ext2"),
    ("btrfs", "btrfs"),
    ("vfat", "vfat"),
    ("exfat", "exfat"),
    ("ntfs", "ntfs3"),
];

/// A place files are browsed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileRoot {
    /// How requests name it: `share/<name>`, `disk/<n>`, or
    /// `unassigned/<name>`.
    pub place: String,
    /// What it is called: the share's name, `Disk 2`, or the disk's label.
    pub label: String,
    /// Where it is mounted.
    pub path: PathBuf,
    /// The filesystem's type.
    pub fs: String,
    /// For an unassigned disk: its device (the partition).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<PathBuf>,
    /// For an unassigned disk: the whole disk the partition is on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disk: Option<PathBuf>,
    /// The filesystem's size, in bytes.
    pub bytes: u64,
    /// Its free space, in bytes.
    pub free: u64,
}

/// What a folder entry is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EntryKind {
    /// A folder.
    Dir,
    /// A file.
    File,
    /// A symbolic link (shown, never followed).
    Link,
    /// Anything else (a device, a socket, a pipe).
    Other,
}

/// One entry of a folder.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileEntry {
    /// Its name.
    pub name: String,
    /// What it is.
    pub kind: EntryKind,
    /// Its size in bytes (0 for a folder).
    pub bytes: u64,
    /// When it was last changed, in seconds since 1970.
    pub modified: i64,
}

/// What to do when a name is taken where something goes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Conflict {
    /// Nothing is done: the request fails, saying which names are taken.
    #[default]
    Refuse,
    /// The new one is kept beside, under a name with a number added.
    KeepBoth,
    /// What would replace something is left out.
    Skip,
}

/// What a job does.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OpKind {
    /// Copy the items to a folder.
    Copy,
    /// Move the items to a folder.
    Move,
    /// Delete the items.
    Delete,
}

/// A copy, move or deletion asked for.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileOp {
    /// What to do.
    pub kind: OpKind,
    /// Where the items are.
    pub place: String,
    /// The items, as paths in `place`.
    pub items: Vec<String>,
    /// For a copy or move: where to (default: `place`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_place: Option<String>,
    /// For a copy or move: the folder, as a path in `to_place`.
    #[serde(default)]
    pub to_path: String,
    /// What to do with names taken there.
    #[serde(default)]
    pub conflict: Conflict,
}

/// Where a job is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum JobState {
    /// Going.
    Running,
    /// Finished.
    Done,
    /// Stopped by an error.
    Failed,
    /// Cancelled.
    Cancelled,
}

/// A copy, move or deletion, going or finished.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileJob {
    /// Its number.
    pub id: u64,
    /// What it does.
    pub kind: OpKind,
    /// What it does, in words: "Copying 3 items to media/photos".
    pub what: String,
    /// Where it is.
    pub state: JobState,
    /// Items (files, folders, links) done, of `items_total`.
    pub items_done: u64,
    /// Items to do, once counted.
    pub items_total: u64,
    /// Bytes copied, of `bytes_total` (0 for a deletion, or a move within
    /// a filesystem, which copies nothing).
    pub bytes_done: u64,
    /// Bytes to copy.
    pub bytes_total: u64,
    /// Items left out (a name taken, with skipping asked for), or that
    /// could not be copied (not a file, folder or link).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped: Vec<String>,
    /// How it ended: what was done, or why it failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// When it started, in seconds since 1970.
    pub started: u64,
    /// When it ended.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended: Option<u64>,
}

/// The longest path accepted, in bytes.
const MAX_PATH: usize = 4096;

/// Checks a name for one file or folder: not empty, `.` or `..`, no `/`
/// or NUL, at most 255 bytes.
pub fn check_name(name: &str) -> Result<(), String> {
    if name.is_empty() || name == "." || name == ".." {
        return Err(format!("{name:?} is not a name a file can have"));
    }
    if name.contains('/') || name.contains('\0') {
        return Err(format!("{name:?}: a name cannot hold / or NUL"));
    }
    if name.len() > 255 {
        return Err("a name has at most 255 bytes".into());
    }
    if name.starts_with(UPLOAD_PREFIX) {
        return Err(format!(
            "names starting with {UPLOAD_PREFIX} are kept for uploads"
        ));
    }
    Ok(())
}

/// Checks a path within a place ("" for its top), each part a name as
/// [`check_name`] takes, and gives it as a relative path.
pub fn check_path(path: &str) -> Result<PathBuf, String> {
    if path.len() > MAX_PATH {
        return Err("the path is too long".into());
    }
    let mut out = PathBuf::new();
    for part in path.split('/').filter(|p| !p.is_empty()) {
        check_name(part).map_err(|e| format!("{path:?}: {e}"))?;
        out.push(part);
    }
    Ok(out)
}

/// The `n`th name kept beside `name` (from 1): `movie (1).mp4`,
/// `photos (2)`, `.profile (1)`.
pub fn keep_both_name(name: &str, n: u32) -> String {
    match name.rfind('.') {
        Some(dot) if dot > 0 && dot + 1 < name.len() => {
            format!("{} ({n}){}", &name[..dot], &name[dot..])
        }
        _ => format!("{name} ({n})"),
    }
}

/// The places in a `/proc/<pid>/mountinfo` listing, under `mount_root`
/// (such as `/mnt`): shares (`<root>/user/<name>`, mergerfs), the array's
/// disks (`<root>/disk<n>`) and unassigned disks (`<root>/disks/<name>`).
/// Sizes are 0: [`roots`] fills them in.
pub fn roots_in(mountinfo: &str, mount_root: &Path) -> Vec<FileRoot> {
    let mut out = Vec::new();
    for line in mountinfo.lines() {
        let Some((left, right)) = line.split_once(" - ") else {
            continue;
        };
        let Some(point) = left.split(' ').nth(4).map(unescape) else {
            continue;
        };
        let mut right = right.split(' ');
        let fs = right.next().unwrap_or("").to_string();
        let source = right.next().map(unescape).unwrap_or_default();
        let Ok(rel) = Path::new(&point).strip_prefix(mount_root) else {
            continue;
        };
        let parts: Vec<&str> = rel.iter().filter_map(|p| p.to_str()).collect();
        let root = |place: String, label: String, device: Option<PathBuf>| FileRoot {
            place,
            label,
            path: PathBuf::from(&point),
            fs: fs.clone(),
            device,
            disk: None,
            bytes: 0,
            free: 0,
        };
        match parts.as_slice() {
            [crate::shares::USER_DIR, name] if fs.starts_with("fuse") => {
                out.push(root(format!("share/{name}"), (*name).to_string(), None));
            }
            [disk] if disk.starts_with("disk") && disk[4..].parse::<usize>().is_ok() => {
                let n = &disk[4..];
                out.push(root(format!("disk/{n}"), format!("Disk {n}"), None));
            }
            [UNASSIGNED_DIR, name] => out.push(root(
                format!("unassigned/{name}"),
                (*name).to_string(),
                Some(PathBuf::from(&source)),
            )),
            _ => {}
        }
    }
    // The last mount on a point is the one seen.
    let mut seen = std::collections::BTreeSet::new();
    out.reverse();
    out.retain(|r| seen.insert(r.place.clone()));
    out.sort_by_key(sort_key);
    out
}

fn sort_key(r: &FileRoot) -> (u8, u64, String) {
    let (kind, rest) = r.place.split_once('/').unwrap_or(("", ""));
    let order = match kind {
        "share" => 0,
        "disk" => 1,
        _ => 2,
    };
    (order, rest.parse().unwrap_or(0), rest.to_lowercase())
}

/// Undoes mountinfo's octal escapes (`\040` for a space).
fn unescape(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 4 <= bytes.len() {
            let digits = &bytes[i + 1..i + 4];
            if digits.iter().all(|d| (b'0'..=b'7').contains(d)) {
                let v = digits.iter().fold(0u32, |v, d| v * 8 + u32::from(d - b'0'));
                if let Ok(v) = u8::try_from(v) {
                    out.push(v);
                    i += 4;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A name for an unassigned disk's mount point, from its label or its
/// device's name: letters, digits, `-`, `_` and `.` kept, others `_`.
pub fn mount_name(label: Option<&str>, device: &Path) -> String {
    let raw = label
        .filter(|l| !l.trim().is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| {
            device
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "disk".into())
        });
    let name: String = raw
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || "-_.".contains(c) {
                c
            } else {
                '_'
            }
        })
        .take(64)
        .collect();
    let name = name.trim_start_matches('.').to_string();
    if name.is_empty() { "disk".into() } else { name }
}

/// The copies, moves and deletions: those going, and the last finished.
#[derive(Debug, Default)]
pub struct FileJobs {
    next: AtomicU64,
    jobs: Mutex<Vec<(FileJob, Arc<AtomicBool>)>>,
}

/// How many finished jobs are kept to show.
const KEEP_FINISHED: usize = 20;

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

impl FileJobs {
    /// Every job, newest first.
    pub fn list(&self) -> Vec<FileJob> {
        let jobs = self.jobs.lock().unwrap();
        jobs.iter().rev().map(|(j, _)| j.clone()).collect()
    }

    /// Cancels job `id`: it stops at the next file (a file half copied is
    /// removed).
    pub fn cancel(&self, id: u64) -> Result<String, String> {
        let jobs = self.jobs.lock().unwrap();
        match jobs.iter().find(|(j, _)| j.id == id) {
            Some((j, _)) if j.state != JobState::Running => Err(format!("job {id} has ended")),
            Some((_, stop)) => {
                stop.store(true, Ordering::SeqCst);
                Ok(format!("job {id} is being cancelled"))
            }
            None => Err(format!("there is no job {id}")),
        }
    }

    /// Adds a job going: its number, and the flag that cancels it.
    pub fn start(&self, kind: OpKind, what: String) -> (u64, Arc<AtomicBool>) {
        let id = self.next.fetch_add(1, Ordering::SeqCst) + 1;
        let stop = Arc::new(AtomicBool::new(false));
        let mut jobs = self.jobs.lock().unwrap();
        jobs.push((
            FileJob {
                id,
                kind,
                what,
                state: JobState::Running,
                items_done: 0,
                items_total: 0,
                bytes_done: 0,
                bytes_total: 0,
                skipped: Vec::new(),
                message: None,
                started: now(),
                ended: None,
            },
            stop.clone(),
        ));
        // Finished ones beyond the last few go.
        let finished = jobs
            .iter()
            .filter(|(j, _)| j.state != JobState::Running)
            .count();
        let mut extra = finished.saturating_sub(KEEP_FINISHED);
        jobs.retain(|(j, _)| {
            if extra > 0 && j.state != JobState::Running {
                extra -= 1;
                return false;
            }
            true
        });
        (id, stop)
    }

    /// Changes job `id`.
    pub fn update(&self, id: u64, change: impl FnOnce(&mut FileJob)) {
        let mut jobs = self.jobs.lock().unwrap();
        if let Some((j, _)) = jobs.iter_mut().find(|(j, _)| j.id == id) {
            change(j);
        }
    }

    /// Ends job `id`.
    pub fn end(&self, id: u64, state: JobState, message: String) {
        self.update(id, |j| {
            j.state = state;
            j.message = Some(message);
            j.ended = Some(now());
        });
    }
}

#[cfg(target_os = "linux")]
pub use sys::*;

#[cfg(target_os = "linux")]
mod sys {
    use super::*;
    use std::ffi::{CStr, CString};
    use std::io::{self, Read, Write};
    use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd};
    use std::os::unix::ffi::OsStrExt;

    /// `openat2`'s `struct open_how`.
    #[repr(C)]
    struct OpenHow {
        flags: u64,
        mode: u64,
        resolve: u64,
    }
    const RESOLVE_NO_MAGICLINKS: u64 = 0x02;
    const RESOLVE_BENEATH: u64 = 0x08;
    const RENAME_NOREPLACE: libc::c_uint = 1;

    fn cstr(p: &Path) -> io::Result<CString> {
        CString::new(p.as_os_str().as_bytes()).map_err(|_| io::Error::other("a NUL in a name"))
    }

    fn check(r: libc::c_int) -> io::Result<libc::c_int> {
        if r < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(r)
        }
    }

    /// Opens `rel` beneath `dir`: no `..`, absolute path or symbolic link
    /// leads out of it.
    fn beneath(dir: BorrowedFd, rel: &Path, flags: i32, mode: u32) -> io::Result<OwnedFd> {
        let rel = if rel.as_os_str().is_empty() {
            Path::new(".")
        } else {
            rel
        };
        let c = cstr(rel)?;
        let how = OpenHow {
            flags: (flags | libc::O_CLOEXEC) as u64,
            mode: if flags & libc::O_CREAT != 0 {
                mode as u64
            } else {
                0
            },
            resolve: RESOLVE_BENEATH | RESOLVE_NO_MAGICLINKS,
        };
        // SAFETY: valid pointers for the call's duration; the size is the
        // struct's.
        let fd = unsafe {
            libc::syscall(
                libc::SYS_openat2,
                dir.as_raw_fd(),
                c.as_ptr(),
                &how as *const OpenHow,
                std::mem::size_of::<OpenHow>(),
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: a new descriptor, owned by nobody else.
        Ok(unsafe { OwnedFd::from_raw_fd(fd as i32) })
    }

    /// Opens entry `name` (one name) of `dir`, not following a link.
    fn open_in(dir: BorrowedFd, name: &CStr, flags: i32, mode: u32) -> io::Result<OwnedFd> {
        // SAFETY: a valid C string.
        let fd = check(unsafe {
            libc::openat(
                dir.as_raw_fd(),
                name.as_ptr(),
                flags | libc::O_CLOEXEC | libc::O_NOFOLLOW,
                mode,
            )
        })?;
        // SAFETY: a new descriptor.
        Ok(unsafe { OwnedFd::from_raw_fd(fd) })
    }

    fn stat_in(dir: BorrowedFd, name: &CStr) -> io::Result<libc::stat> {
        // SAFETY: zeroed stat is valid; the name is a C string.
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        check(unsafe {
            libc::fstatat(
                dir.as_raw_fd(),
                name.as_ptr(),
                &mut st,
                libc::AT_SYMLINK_NOFOLLOW,
            )
        })?;
        Ok(st)
    }

    fn fstat(fd: BorrowedFd) -> io::Result<libc::stat> {
        // SAFETY: as above.
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        check(unsafe { libc::fstat(fd.as_raw_fd(), &mut st) })?;
        Ok(st)
    }

    fn exists_in(dir: BorrowedFd, name: &CStr) -> io::Result<bool> {
        match stat_in(dir, name) {
            Ok(_) => Ok(true),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e),
        }
    }

    fn kind_of(mode: libc::mode_t) -> EntryKind {
        match mode & libc::S_IFMT {
            libc::S_IFDIR => EntryKind::Dir,
            libc::S_IFREG => EntryKind::File,
            libc::S_IFLNK => EntryKind::Link,
            _ => EntryKind::Other,
        }
    }

    /// The names in the folder open as `dir`.
    fn names(dir: BorrowedFd) -> io::Result<Vec<CString>> {
        let path = format!("/proc/self/fd/{}", dir.as_raw_fd());
        let mut out = Vec::new();
        for entry in std::fs::read_dir(path)? {
            let entry = entry?;
            out.push(
                CString::new(entry.file_name().as_bytes())
                    .map_err(|_| io::Error::other("a NUL in a name"))?,
            );
        }
        Ok(out)
    }

    /// Gives `name` in `dir` the owner and group of `dir`, and permissions
    /// fitting it: a file is read-write for those `dir` lets write
    /// (`0664` in a share's `2775` folder, `0600` in a `0700` one), a
    /// folder as `dir` itself.
    fn fit(dir: BorrowedFd, name: &CStr, is_dir: bool) -> io::Result<()> {
        let parent = fstat(dir)?;
        let p = parent.st_mode & 0o7777;
        let mode = if is_dir {
            (p & 0o2777) | 0o700
        } else {
            (p & 0o666) | 0o600
        };
        // SAFETY: C strings; the descriptors are open.
        check(unsafe {
            libc::fchownat(
                dir.as_raw_fd(),
                name.as_ptr(),
                parent.st_uid,
                parent.st_gid,
                libc::AT_SYMLINK_NOFOLLOW,
            )
        })?;
        check(unsafe { libc::fchmodat(dir.as_raw_fd(), name.as_ptr(), mode, 0) })?;
        Ok(())
    }

    fn rename_noreplace(
        from_dir: BorrowedFd,
        from: &CStr,
        to_dir: BorrowedFd,
        to: &CStr,
    ) -> io::Result<()> {
        // SAFETY: C strings, open descriptors.
        let r = unsafe {
            libc::syscall(
                libc::SYS_renameat2,
                from_dir.as_raw_fd(),
                from.as_ptr(),
                to_dir.as_raw_fd(),
                to.as_ptr(),
                RENAME_NOREPLACE,
            )
        };
        if r == 0 {
            return Ok(());
        }
        let e = io::Error::last_os_error();
        // A filesystem without the flag (some FUSE ones): checked first,
        // then renamed.
        if matches!(e.raw_os_error(), Some(libc::EINVAL) | Some(libc::ENOSYS)) {
            if exists_in(to_dir, to)? {
                return Err(io::Error::from_raw_os_error(libc::EEXIST));
            }
            // SAFETY: as above.
            check(unsafe {
                libc::renameat(
                    from_dir.as_raw_fd(),
                    from.as_ptr(),
                    to_dir.as_raw_fd(),
                    to.as_ptr(),
                )
            })?;
            return Ok(());
        }
        Err(e)
    }

    /// The places files can be browsed, with their sizes, under
    /// `mount_root`.
    pub fn roots(mount_root: &Path) -> Vec<FileRoot> {
        let info = std::fs::read_to_string("/proc/1/mountinfo").unwrap_or_default();
        let mut roots = roots_in(&info, mount_root);
        for r in &mut roots {
            if let Some((free, bytes)) = crate::update::space(&crate::shares::host_path(&r.path)) {
                r.free = free;
                r.bytes = bytes;
            }
            r.disk = r.device.as_deref().and_then(whole_disk);
        }
        roots
    }

    /// The whole disk a partition such as `/dev/sdb1` is on.
    pub fn whole_disk(device: &Path) -> Option<PathBuf> {
        let name = device.file_name()?.to_str()?;
        let sys = std::fs::canonicalize(format!("/sys/class/block/{name}")).ok()?;
        if sys.join("partition").exists() {
            let parent = sys.parent()?.file_name()?.to_str()?.to_string();
            Some(PathBuf::from(format!("/dev/{parent}")))
        } else {
            Some(device.to_path_buf())
        }
    }

    /// An open place.
    struct Place {
        root: FileRoot,
        fd: OwnedFd,
    }

    fn open_place(mount_root: &Path, place: &str) -> Result<Place, String> {
        let root = roots_in(
            &std::fs::read_to_string("/proc/1/mountinfo").unwrap_or_default(),
            mount_root,
        )
        .into_iter()
        .find(|r| r.place == place)
        .ok_or_else(|| format!("{place} is not mounted"))?;
        let host = crate::shares::host_path(&root.path);
        let c = cstr(&host).map_err(|e| e.to_string())?;
        // SAFETY: a C string.
        let fd = unsafe {
            libc::open(
                c.as_ptr(),
                libc::O_DIRECTORY | libc::O_RDONLY | libc::O_CLOEXEC,
            )
        };
        if fd < 0 {
            return Err(format!(
                "{}: {}",
                root.path.display(),
                io::Error::last_os_error()
            ));
        }
        Ok(Place {
            root,
            // SAFETY: a new descriptor.
            fd: unsafe { OwnedFd::from_raw_fd(fd) },
        })
    }

    impl Place {
        fn err(&self, rel: &Path, e: io::Error) -> String {
            let at = if rel.as_os_str().is_empty() {
                self.root.label.clone()
            } else {
                format!("{}/{}", self.root.label, rel.display())
            };
            match e.kind() {
                io::ErrorKind::NotFound => format!("{at}: not found (moved or removed?)"),
                io::ErrorKind::AlreadyExists => format!("{at}: something has that name already"),
                io::ErrorKind::PermissionDenied => format!("{at}: not allowed"),
                _ if e.raw_os_error() == Some(libc::EXDEV) => {
                    format!("{at}: a link leads outside {}", self.root.label)
                }
                _ => format!("{at}: {e}"),
            }
        }

        fn dir(&self, rel: &Path) -> Result<OwnedFd, String> {
            beneath(self.fd.as_fd(), rel, libc::O_DIRECTORY | libc::O_RDONLY, 0)
                .map_err(|e| self.err(rel, e))
        }

        /// The folder holding `rel` and its name.
        fn parent(&self, rel: &Path) -> Result<(OwnedFd, CString), String> {
            let name = rel
                .file_name()
                .ok_or_else(|| format!("{}: not something in a folder", self.root.label))?;
            let dir = self.dir(rel.parent().unwrap_or(Path::new("")))?;
            Ok((dir, cstr(Path::new(name)).map_err(|e| e.to_string())?))
        }

        /// Refuses changing what must stay: a share's own folder on an
        /// array disk (removed with the share), and mergerfs' control file.
        fn changeable(&self, rel: &Path) -> Result<(), String> {
            if rel.as_os_str().is_empty() {
                return Err(format!("{} itself cannot be changed here", self.root.label));
            }
            let top = rel.components().count() == 1;
            if top && self.root.place.starts_with("disk/") {
                return Err(format!(
                    "{}/{}: a share's folder on the disk: change the share on the Shares page",
                    self.root.label,
                    rel.display()
                ));
            }
            if top && rel == Path::new(".mergerfs") {
                return Err("the share's control file cannot be changed".into());
            }
            Ok(())
        }
    }

    /// The entries of folder `path` in `place`, folders first, by name.
    pub fn list(mount_root: &Path, place: &str, path: &str) -> Result<Vec<FileEntry>, String> {
        let rel = check_path(path)?;
        let p = open_place(mount_root, place)?;
        let dir = p.dir(&rel)?;
        let mut out = Vec::new();
        for name in names(dir.as_fd()).map_err(|e| p.err(&rel, e))? {
            let text = name.to_string_lossy().into_owned();
            if rel.as_os_str().is_empty() && place.starts_with("share/") && text == ".mergerfs" {
                continue;
            }
            if text.starts_with(UPLOAD_PREFIX) {
                continue;
            }
            let Ok(st) = stat_in(dir.as_fd(), &name) else {
                continue;
            };
            let kind = kind_of(st.st_mode);
            out.push(FileEntry {
                name: text,
                kind,
                bytes: if kind == EntryKind::Dir {
                    0
                } else {
                    st.st_size as u64
                },
                modified: st.st_mtime,
            });
        }
        out.sort_by(|a, b| {
            (b.kind == EntryKind::Dir)
                .cmp(&(a.kind == EntryKind::Dir))
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        Ok(out)
    }

    /// Makes folder `name` in folder `path`.
    pub fn make_folder(
        mount_root: &Path,
        place: &str,
        path: &str,
        name: &str,
    ) -> Result<String, String> {
        check_name(name)?;
        let rel = check_path(path)?;
        let p = open_place(mount_root, place)?;
        let dir = p.dir(&rel)?;
        let c = cstr(Path::new(name)).map_err(|e| e.to_string())?;
        let target = rel.join(name);
        // SAFETY: a C string, an open descriptor.
        check(unsafe { libc::mkdirat(dir.as_raw_fd(), c.as_ptr(), 0o700) })
            .map_err(|e| p.err(&target, e))?;
        fit(dir.as_fd(), &c, true).map_err(|e| p.err(&target, e))?;
        Ok(format!("folder {name} made"))
    }

    /// Renames `path` to `name`, in the same folder.
    pub fn rename(
        mount_root: &Path,
        place: &str,
        path: &str,
        name: &str,
    ) -> Result<String, String> {
        check_name(name)?;
        let rel = check_path(path)?;
        let p = open_place(mount_root, place)?;
        p.changeable(&rel)?;
        let (dir, old) = p.parent(&rel)?;
        let new = cstr(Path::new(name)).map_err(|e| e.to_string())?;
        if old == new {
            return Ok("the name is unchanged".into());
        }
        rename_noreplace(dir.as_fd(), &old, dir.as_fd(), &new)
            .map_err(|e| p.err(&rel.with_file_name(name), e))?;
        Ok(format!(
            "{} renamed to {name}",
            rel.file_name().unwrap_or_default().to_string_lossy()
        ))
    }

    /// Opens file `path` to read it: the file, its name and its size.
    pub fn open_file(
        mount_root: &Path,
        place: &str,
        path: &str,
    ) -> Result<(OwnedFd, String, u64), String> {
        let rel = check_path(path)?;
        let p = open_place(mount_root, place)?;
        let fd = beneath(p.fd.as_fd(), &rel, libc::O_RDONLY, 0).map_err(|e| p.err(&rel, e))?;
        let st = fstat(fd.as_fd()).map_err(|e| p.err(&rel, e))?;
        if st.st_mode & libc::S_IFMT != libc::S_IFREG {
            return Err(format!("{}: not a file", rel.display()));
        }
        let name = rel
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        Ok((fd, name, st.st_size as u64))
    }

    /// Makes the folders of `rel` that are missing, beneath `p`, as
    /// [`fit`] has them. Returns the deepest.
    fn make_dirs(p: &Place, rel: &Path) -> Result<OwnedFd, String> {
        let mut dir = p.dir(Path::new(""))?;
        let mut done = PathBuf::new();
        for part in rel.iter() {
            done.push(part);
            let c = cstr(Path::new(part)).map_err(|e| e.to_string())?;
            // SAFETY: as for mkdirat above.
            match check(unsafe { libc::mkdirat(dir.as_raw_fd(), c.as_ptr(), 0o700) }) {
                Ok(_) => fit(dir.as_fd(), &c, true).map_err(|e| p.err(&done, e))?,
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(p.err(&done, e)),
            }
            dir = open_in(dir.as_fd(), &c, libc::O_DIRECTORY | libc::O_RDONLY, 0)
                .map_err(|e| p.err(&done, e))?;
        }
        Ok(dir)
    }

    /// Starts an upload of `name` (which may hold folders, made as needed)
    /// into folder `path`, of `bytes` bytes: an empty file to fill, kept
    /// hidden until [`finish_upload`], and its path in the place.
    pub fn start_upload(
        mount_root: &Path,
        place: &str,
        path: &str,
        name: &str,
        bytes: u64,
    ) -> Result<(OwnedFd, String), String> {
        let rel = check_path(path)?;
        let target = check_path(name)?;
        if target.as_os_str().is_empty() {
            return Err("give the file's name".into());
        }
        let p = open_place(mount_root, place)?;
        if bytes + (16 << 20) > p_free(&p) {
            return Err(format!(
                "{} has {} MiB free; the file needs {} MiB",
                p.root.label,
                p_free(&p) >> 20,
                bytes >> 20
            ));
        }
        let folder = rel.join(target.parent().unwrap_or(Path::new("")));
        let dir = make_dirs(&p, &folder)?;
        let mut random = [0u8; 8];
        getrandom::fill(&mut random).map_err(|e| e.to_string())?;
        let temp: String = format!(
            "{UPLOAD_PREFIX}{}",
            random
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        );
        let c = cstr(Path::new(&temp)).map_err(|e| e.to_string())?;
        let fd = open_in(
            dir.as_fd(),
            &c,
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL,
            0o600,
        )
        .map_err(|e| p.err(&folder.join(&temp), e))?;
        Ok((fd, folder.join(&temp).to_string_lossy().into_owned()))
    }

    fn p_free(p: &Place) -> u64 {
        crate::update::space(&crate::shares::host_path(&p.root.path)).map_or(u64::MAX, |(f, _)| f)
    }

    /// Gives an upload (`temp`, from [`start_upload`]) its name: the last
    /// part of `name`, in the same folder. Returns the name it got.
    pub fn finish_upload(
        mount_root: &Path,
        place: &str,
        temp: &str,
        name: &str,
        conflict: Conflict,
    ) -> Result<String, String> {
        let temp_rel = check_upload(temp)?;
        let want = check_path(name)?;
        let want = want
            .file_name()
            .ok_or("give the file's name")?
            .to_string_lossy()
            .into_owned();
        let p = open_place(mount_root, place)?;
        let (dir, temp_c) = p.parent(&temp_rel)?;
        let folder = temp_rel.parent().unwrap_or(Path::new("")).to_path_buf();
        fit(dir.as_fd(), &temp_c, false).map_err(|e| p.err(&temp_rel, e))?;
        let mut n = 0;
        loop {
            let candidate = if n == 0 {
                want.clone()
            } else {
                keep_both_name(&want, n)
            };
            let c = cstr(Path::new(&candidate)).map_err(|e| e.to_string())?;
            match rename_noreplace(dir.as_fd(), &temp_c, dir.as_fd(), &c) {
                Ok(()) => return Ok(candidate),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => match conflict {
                    Conflict::KeepBoth if n < 10_000 => n += 1,
                    Conflict::Skip => {
                        // SAFETY: a C string, an open descriptor.
                        unsafe { libc::unlinkat(dir.as_raw_fd(), temp_c.as_ptr(), 0) };
                        return Err(format!("{want}: skipped, the name is taken"));
                    }
                    _ => {
                        // SAFETY: as above.
                        unsafe { libc::unlinkat(dir.as_raw_fd(), temp_c.as_ptr(), 0) };
                        return Err(p.err(&folder.join(&want), e));
                    }
                },
                Err(e) => return Err(p.err(&folder.join(&candidate), e)),
            }
        }
    }

    fn check_upload(temp: &str) -> Result<PathBuf, String> {
        let parts: Vec<&str> = temp.split('/').filter(|p| !p.is_empty()).collect();
        let Some((last, folders)) = parts.split_last() else {
            return Err("not an upload".into());
        };
        if !last.starts_with(UPLOAD_PREFIX) || last.len() != UPLOAD_PREFIX.len() + 16 {
            return Err("not an upload".into());
        }
        let mut rel = check_path(&folders.join("/"))?;
        rel.push(last);
        Ok(rel)
    }

    /// Removes an upload that did not finish.
    pub fn abort_upload(mount_root: &Path, place: &str, temp: &str) -> Result<String, String> {
        let rel = check_upload(temp)?;
        let p = open_place(mount_root, place)?;
        let (dir, c) = p.parent(&rel)?;
        // SAFETY: a C string, an open descriptor.
        check(unsafe { libc::unlinkat(dir.as_raw_fd(), c.as_ptr(), 0) })
            .map_err(|e| p.err(&rel, e))?;
        Ok("upload removed".into())
    }

    /// A job's view of its progress, and whether to stop.
    struct Ctl<'a> {
        jobs: &'a FileJobs,
        id: u64,
        stop: &'a AtomicBool,
        /// Write each copied file to the disk before going on (a move's
        /// copy, whose original is removed after).
        durable: bool,
    }

    impl Ctl<'_> {
        fn stopped(&self) -> io::Result<()> {
            if self.stop.load(Ordering::SeqCst) {
                return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
            }
            Ok(())
        }
        fn item(&self) {
            self.jobs.update(self.id, |j| j.items_done += 1);
        }
        fn bytes(&self, n: u64) {
            self.jobs.update(self.id, |j| j.bytes_done += n);
        }
        fn skipped(&self, what: String) {
            self.jobs.update(self.id, |j| j.skipped.push(what));
        }
    }

    /// The items and bytes under `name` in `dir`.
    fn count(dir: BorrowedFd, name: &CStr) -> io::Result<(u64, u64)> {
        let st = stat_in(dir, name)?;
        match kind_of(st.st_mode) {
            EntryKind::Dir => {
                let sub = open_in(dir, name, libc::O_DIRECTORY | libc::O_RDONLY, 0)?;
                let mut total = (1, 0);
                for n in names(sub.as_fd())? {
                    let (i, b) = count(sub.as_fd(), &n)?;
                    total.0 += i;
                    total.1 += b;
                }
                Ok(total)
            }
            EntryKind::File => Ok((1, st.st_size as u64)),
            _ => Ok((1, 0)),
        }
    }

    /// Copies `from` in `from_dir` to `to` in `to_dir` (which must not
    /// exist), folders whole; `shown` names it in messages.
    fn copy_item(
        ctl: &Ctl,
        from_dir: BorrowedFd,
        from: &CStr,
        to_dir: BorrowedFd,
        to: &CStr,
        shown: &Path,
    ) -> io::Result<()> {
        ctl.stopped()?;
        let st = stat_in(from_dir, from)?;
        match kind_of(st.st_mode) {
            EntryKind::Dir => {
                // SAFETY: C strings, open descriptors.
                check(unsafe { libc::mkdirat(to_dir.as_raw_fd(), to.as_ptr(), 0o700) })?;
                fit(to_dir, to, true)?;
                let src = open_in(from_dir, from, libc::O_DIRECTORY | libc::O_RDONLY, 0)?;
                let dst = open_in(to_dir, to, libc::O_DIRECTORY | libc::O_RDONLY, 0)?;
                ctl.item();
                for n in names(src.as_fd())? {
                    let shown = shown.join(n.to_string_lossy().as_ref());
                    copy_item(ctl, src.as_fd(), &n, dst.as_fd(), &n, &shown)?;
                }
                set_times(dst.as_fd(), &st);
                Ok(())
            }
            EntryKind::File => {
                let src = open_in(from_dir, from, libc::O_RDONLY, 0)?;
                let dst = open_in(
                    to_dir,
                    to,
                    libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL,
                    0o600,
                )?;
                let result = copy_data(ctl, &src, &dst, st.st_size as u64);
                if let Err(e) = result {
                    // SAFETY: C string, open descriptor.
                    unsafe { libc::unlinkat(to_dir.as_raw_fd(), to.as_ptr(), 0) };
                    return Err(e);
                }
                fit(to_dir, to, false)?;
                set_times(dst.as_fd(), &st);
                if ctl.durable {
                    // SAFETY: an open descriptor.
                    check(unsafe { libc::fsync(dst.as_raw_fd()) })?;
                }
                ctl.item();
                Ok(())
            }
            EntryKind::Link => {
                let mut buf = vec![0u8; 4096];
                // SAFETY: the buffer is as long as said.
                let n = unsafe {
                    libc::readlinkat(
                        from_dir.as_raw_fd(),
                        from.as_ptr(),
                        buf.as_mut_ptr().cast(),
                        buf.len(),
                    )
                };
                if n < 0 {
                    return Err(io::Error::last_os_error());
                }
                buf.truncate(n as usize);
                let target = CString::new(buf).map_err(|_| io::Error::other("a NUL in a link"))?;
                // SAFETY: C strings, open descriptor.
                check(unsafe {
                    libc::symlinkat(target.as_ptr(), to_dir.as_raw_fd(), to.as_ptr())
                })?;
                let parent = fstat(to_dir)?;
                // SAFETY: as above.
                unsafe {
                    libc::fchownat(
                        to_dir.as_raw_fd(),
                        to.as_ptr(),
                        parent.st_uid,
                        parent.st_gid,
                        libc::AT_SYMLINK_NOFOLLOW,
                    )
                };
                ctl.item();
                Ok(())
            }
            EntryKind::Other => {
                ctl.skipped(format!("{} (not a file, folder or link)", shown.display()));
                ctl.item();
                Ok(())
            }
        }
    }

    fn copy_data(ctl: &Ctl, src: &OwnedFd, dst: &OwnedFd, size: u64) -> io::Result<()> {
        let mut from = std::fs::File::from(src.try_clone()?);
        let mut to = std::fs::File::from(dst.try_clone()?);
        let mut buf = vec![0u8; 1 << 20];
        let mut done = 0u64;
        loop {
            ctl.stopped()?;
            let n = from.read(&mut buf)?;
            if n == 0 {
                break;
            }
            to.write_all(&buf[..n])?;
            done += n as u64;
            ctl.bytes(n as u64);
        }
        if done != size {
            return Err(io::Error::other(format!(
                "the copy has {done} bytes, the original {size}: it changed while copied"
            )));
        }
        Ok(())
    }

    fn set_times(fd: BorrowedFd, st: &libc::stat) {
        let times = [
            libc::timespec {
                tv_sec: st.st_atime,
                tv_nsec: st.st_atime_nsec,
            },
            libc::timespec {
                tv_sec: st.st_mtime,
                tv_nsec: st.st_mtime_nsec,
            },
        ];
        // SAFETY: an open descriptor, two timespecs.
        unsafe { libc::futimens(fd.as_raw_fd(), times.as_ptr()) };
    }

    /// Deletes `name` in `dir`, folders whole.
    fn delete_item(ctl: &Ctl, dir: BorrowedFd, name: &CStr) -> io::Result<()> {
        ctl.stopped()?;
        let st = stat_in(dir, name)?;
        if kind_of(st.st_mode) == EntryKind::Dir {
            let sub = open_in(dir, name, libc::O_DIRECTORY | libc::O_RDONLY, 0)?;
            for n in names(sub.as_fd())? {
                delete_item(ctl, sub.as_fd(), &n)?;
            }
            // SAFETY: C string, open descriptor.
            check(unsafe { libc::unlinkat(dir.as_raw_fd(), name.as_ptr(), libc::AT_REMOVEDIR) })?;
        } else {
            // SAFETY: as above.
            check(unsafe { libc::unlinkat(dir.as_raw_fd(), name.as_ptr(), 0) })?;
        }
        ctl.item();
        Ok(())
    }

    /// Starts a copy, move or deletion in the background, after checking
    /// it: every item is there, and (unless asked otherwise) no name is
    /// taken where they go. Returns what was started.
    pub fn start_job(
        mount_root: &Path,
        jobs: &Arc<FileJobs>,
        op: FileOp,
    ) -> Result<String, String> {
        if op.items.is_empty() {
            return Err("choose something first".into());
        }
        let src = open_place(mount_root, &op.place)?;
        let mut items = Vec::new();
        for item in &op.items {
            let rel = check_path(item)?;
            src.changeable(&rel)?;
            let (dir, name) = src.parent(&rel)?;
            stat_in(dir.as_fd(), &name).map_err(|e| src.err(&rel, e))?;
            items.push(rel);
        }
        let count_word = |n: usize| {
            if n == 1 {
                "1 item".to_string()
            } else {
                format!("{n} items")
            }
        };
        let (what, dest) = match op.kind {
            OpKind::Delete => (format!("Deleting {}", short_list(&items)), None),
            OpKind::Copy | OpKind::Move => {
                let to_place = op.to_place.clone().unwrap_or_else(|| op.place.clone());
                let to_rel = check_path(&op.to_path)?;
                let dst = open_place(mount_root, &to_place)?;
                let to_dir = dst.dir(&to_rel)?;
                for rel in &items {
                    if to_place == op.place {
                        if to_rel.starts_with(rel) {
                            return Err(format!("{}: cannot go inside itself", rel.display()));
                        }
                        if op.kind == OpKind::Move
                            && rel.parent().unwrap_or(Path::new("")) == to_rel
                        {
                            return Err(format!("{}: already there", rel.display()));
                        }
                    }
                }
                if op.conflict == Conflict::Refuse {
                    let taken: Vec<String> = items
                        .iter()
                        .filter_map(|rel| {
                            let name = rel.file_name()?;
                            let n = cstr(Path::new(name)).ok()?;
                            exists_in(to_dir.as_fd(), &n)
                                .ok()?
                                .then(|| name.to_string_lossy().into_owned())
                        })
                        .collect();
                    if !taken.is_empty() {
                        return Err(format!("taken where they go: {}", taken.join(", ")));
                    }
                }
                let where_to = if to_rel.as_os_str().is_empty() {
                    dst.root.label.clone()
                } else {
                    format!("{}/{}", dst.root.label, to_rel.display())
                };
                let verb = if op.kind == OpKind::Copy {
                    "Copying"
                } else {
                    "Moving"
                };
                (
                    format!("{verb} {} to {where_to}", count_word(items.len())),
                    Some((dst, to_rel)),
                )
            }
        };
        let (id, stop) = jobs.start(op.kind, what.clone());
        let jobs2 = jobs.clone();
        let conflict = op.conflict;
        let kind = op.kind;
        std::thread::Builder::new()
            .name("paritas-files".into())
            .spawn(move || {
                let ctl = Ctl {
                    jobs: &jobs2,
                    id,
                    stop: &stop,
                    durable: false,
                };
                let result = run_job(&ctl, kind, &src, &items, dest.as_ref(), conflict);
                let (state, message) = match result {
                    Ok(m) => (JobState::Done, m),
                    Err(e) if e.0 == io::ErrorKind::Interrupted => (JobState::Cancelled, e.1),
                    Err(e) => (JobState::Failed, e.1),
                };
                jobs2.end(id, state, message);
            })
            .map_err(|e| format!("cannot start the job: {e}"))?;
        Ok(format!("{what} (job {id})"))
    }

    fn short_list(items: &[PathBuf]) -> String {
        match items {
            [one] => one
                .file_name()
                .map_or_else(String::new, |n| n.to_string_lossy().into_owned()),
            many => format!("{} items", many.len()),
        }
    }

    type JobError = (io::ErrorKind, String);

    fn run_job(
        ctl: &Ctl,
        kind: OpKind,
        src: &Place,
        items: &[PathBuf],
        dest: Option<&(Place, PathBuf)>,
        conflict: Conflict,
    ) -> Result<String, JobError> {
        let fail = |rel: &Path, e: io::Error| (e.kind(), src.err(rel, e));
        // Counted first, for the progress shown.
        let mut total = (0, 0);
        for rel in items {
            let (dir, name) = src.parent(rel).map_err(|e| (io::ErrorKind::Other, e))?;
            let (i, b) = count(dir.as_fd(), &name).map_err(|e| fail(rel, e))?;
            total.0 += i;
            total.1 += b;
        }
        ctl.jobs.update(ctl.id, |j| {
            j.items_total = total.0;
            j.bytes_total = if kind == OpKind::Delete { 0 } else { total.1 };
        });
        let mut done = 0;
        for rel in items {
            let (dir, name) = src.parent(rel).map_err(|e| (io::ErrorKind::Other, e))?;
            match (kind, dest) {
                (OpKind::Delete, _) => {
                    delete_item(ctl, dir.as_fd(), &name).map_err(|e| fail(rel, e))?;
                }
                (_, Some((dst, to_rel))) => {
                    let to_dir = dst.dir(to_rel).map_err(|e| (io::ErrorKind::Other, e))?;
                    let base = rel
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned();
                    // The name it takes there.
                    let mut target = base.clone();
                    let mut n = 0;
                    loop {
                        let c = cstr(Path::new(&target)).map_err(|e| fail(rel, e))?;
                        if !exists_in(to_dir.as_fd(), &c).map_err(|e| fail(rel, e))? {
                            break;
                        }
                        match conflict {
                            Conflict::KeepBoth if n < 10_000 => {
                                n += 1;
                                target = keep_both_name(&base, n);
                            }
                            Conflict::Skip => {
                                ctl.skipped(format!("{base} (the name is taken there)"));
                                target.clear();
                                break;
                            }
                            _ => {
                                return Err((
                                    io::ErrorKind::AlreadyExists,
                                    format!(
                                        "{base}: the name is taken there; nothing more was done"
                                    ),
                                ));
                            }
                        }
                    }
                    if target.is_empty() {
                        continue;
                    }
                    let to_c = cstr(Path::new(&target)).map_err(|e| fail(rel, e))?;
                    if kind == OpKind::Move {
                        match rename_noreplace(dir.as_fd(), &name, to_dir.as_fd(), &to_c) {
                            Ok(()) => {
                                let (i, b) = count(to_dir.as_fd(), &to_c).unwrap_or((1, 0));
                                ctl.jobs.update(ctl.id, |j| {
                                    j.items_done += i;
                                    j.bytes_total = j.bytes_total.saturating_sub(b);
                                });
                                done += 1;
                                continue;
                            }
                            Err(e) if e.raw_os_error() == Some(libc::EXDEV) => {}
                            Err(e) => return Err(fail(rel, e)),
                        }
                        // Another filesystem: copied (to the disk), checked,
                        // then the original removed.
                        let durable = Ctl {
                            durable: true,
                            ..*ctl
                        };
                        let shown = Path::new(&target);
                        if let Err(e) =
                            copy_item(&durable, dir.as_fd(), &name, to_dir.as_fd(), &to_c, shown)
                        {
                            let _ = delete_item(
                                &Ctl {
                                    stop: &AtomicBool::new(false),
                                    ..*ctl
                                },
                                to_dir.as_fd(),
                                &to_c,
                            );
                            return Err(fail(rel, e));
                        }
                        let (_, copied) = count(to_dir.as_fd(), &to_c).map_err(|e| fail(rel, e))?;
                        let (_, original) = count(dir.as_fd(), &name).map_err(|e| fail(rel, e))?;
                        if copied != original {
                            return Err((
                                io::ErrorKind::Other,
                                format!(
                                    "{base}: the copy holds {copied} bytes, the original {original}: \
                                     the original was kept"
                                ),
                            ));
                        }
                        // Removing the original is not cancelled half way.
                        let keep_going = Ctl {
                            stop: &AtomicBool::new(false),
                            ..*ctl
                        };
                        let before = ctl
                            .jobs
                            .list()
                            .into_iter()
                            .find(|j| j.id == ctl.id)
                            .map_or(0, |j| j.items_done);
                        delete_item(&keep_going, dir.as_fd(), &name).map_err(|e| fail(rel, e))?;
                        // Deleting counted items again: put the count back.
                        ctl.jobs.update(ctl.id, |j| j.items_done = before);
                    } else {
                        copy_item(
                            ctl,
                            dir.as_fd(),
                            &name,
                            to_dir.as_fd(),
                            &to_c,
                            Path::new(&target),
                        )
                        .map_err(|e| fail(rel, e))?;
                    }
                }
                _ => unreachable!("a copy or move has a destination"),
            }
            done += 1;
        }
        let verb = match kind {
            OpKind::Copy => "copied",
            OpKind::Move => "moved",
            OpKind::Delete => "deleted",
        };
        Ok(format!(
            "{} {verb}",
            if done == 1 {
                "1 item".to_string()
            } else {
                format!("{done} items")
            }
        ))
    }

    /// Partitions (or whole disks) on `disk` holding a filesystem that can
    /// be mounted: (device, type for mount, label).
    pub fn mountable(disk: &Path) -> Vec<(PathBuf, String, Option<String>)> {
        let Some(name) = disk.file_name().and_then(|n| n.to_str()) else {
            return Vec::new();
        };
        let sys = PathBuf::from(format!("/sys/class/block/{name}"));
        let mut devices = vec![disk.to_path_buf()];
        if let Ok(entries) = std::fs::read_dir(&sys) {
            let mut parts: Vec<PathBuf> = entries
                .flatten()
                .filter(|e| e.path().join("partition").exists())
                .map(|e| PathBuf::from("/dev").join(e.file_name()))
                .collect();
            parts.sort();
            devices.extend(parts);
        }
        devices
            .into_iter()
            .filter_map(|dev| {
                let out = std::process::Command::new("blkid")
                    .args(["-o", "export"])
                    .arg(&dev)
                    .output()
                    .ok()?;
                let text = String::from_utf8_lossy(&out.stdout);
                let get = |k: &str| {
                    text.lines()
                        .find_map(|l| l.strip_prefix(&format!("{k}=")))
                        .map(str::to_string)
                };
                let fs = get("TYPE")?;
                let mount = MOUNTABLE.iter().find(|(b, _)| *b == fs)?.1;
                Some((dev, mount.to_string(), get("LABEL")))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_paths() {
        for bad in ["", ".", "..", "a/b", "a\0b", ".paritas-upload-1234"] {
            assert!(check_name(bad).is_err(), "{bad:?}");
        }
        check_name("photo 1.jpg").unwrap();
        check_name(".hidden").unwrap();
        assert!(check_name(&"x".repeat(256)).is_err());
        assert_eq!(check_path("").unwrap(), PathBuf::new());
        assert_eq!(check_path("/a//b/").unwrap(), PathBuf::from("a/b"));
        for bad in ["../etc", "a/../../b", "a/./b"] {
            assert!(check_path(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn kept_beside() {
        assert_eq!(keep_both_name("movie.mp4", 1), "movie (1).mp4");
        assert_eq!(keep_both_name("photos", 2), "photos (2)");
        assert_eq!(keep_both_name(".profile", 1), ".profile (1)");
        assert_eq!(keep_both_name("archive.tar.gz", 1), "archive.tar (1).gz");
        assert_eq!(keep_both_name("trailing.", 1), "trailing. (1)");
    }

    #[test]
    fn places_from_mountinfo() {
        let info = "\
22 1 0:21 / / rw - overlay overlay rw
40 22 252:1 / /mnt/disk1 rw,noatime - xfs /dev/ublkb0 rw
41 22 252:2 / /mnt/disk10 rw,noatime - xfs /dev/ublkb9 rw
42 22 0:50 / /mnt/user rw - tmpfs paritas-user rw
43 42 0:51 / /mnt/user/media rw - fuse.mergerfs media rw
44 42 0:52 / /mnt/user/My\\040Docs rw - fuse.mergerfs docs rw
45 22 8:17 / /mnt/disks/BACKUP rw - ext4 /dev/sdb1 rw
46 22 8:1 / /boot rw - vfat /dev/sda1 rw
47 22 8:33 / /mnt/diskX rw - ext4 /dev/sdc1 rw
";
        let roots = roots_in(info, Path::new("/mnt"));
        let places: Vec<&str> = roots.iter().map(|r| r.place.as_str()).collect();
        assert_eq!(
            places,
            [
                "share/media",
                "share/My Docs",
                "disk/1",
                "disk/10",
                "unassigned/BACKUP"
            ]
        );
        assert_eq!(roots[1].path, PathBuf::from("/mnt/user/My Docs"));
        assert_eq!(roots[2].label, "Disk 1");
        assert_eq!(roots[4].device.as_deref(), Some(Path::new("/dev/sdb1")));
        assert_eq!(roots[4].fs, "ext4");
    }

    #[test]
    fn mount_names() {
        assert_eq!(
            mount_name(Some("My Backup"), Path::new("/dev/sdb1")),
            "My_Backup"
        );
        assert_eq!(mount_name(None, Path::new("/dev/sdb1")), "sdb1");
        assert_eq!(mount_name(Some("  "), Path::new("/dev/sdc")), "sdc");
        assert_eq!(mount_name(Some("../x"), Path::new("/dev/sdc")), "_x");
    }

    #[test]
    fn jobs_are_kept_and_cancelled() {
        let jobs = FileJobs::default();
        let (id, stop) = jobs.start(OpKind::Copy, "Copying".into());
        assert_eq!(jobs.list()[0].state, JobState::Running);
        jobs.cancel(id).unwrap();
        assert!(stop.load(Ordering::SeqCst));
        jobs.end(id, JobState::Cancelled, "cancelled".into());
        assert!(jobs.cancel(id).is_err());
        for _ in 0..30 {
            let (id, _) = jobs.start(OpKind::Delete, "Deleting".into());
            jobs.end(id, JobState::Done, "done".into());
        }
        assert!(jobs.list().len() <= KEEP_FINISHED + 1);
        assert!(jobs.cancel(999).is_err());
    }
}

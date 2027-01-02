//! The cache: one fast disk outside the parity array, as Unraid's cache
//! pool, that shares can write to first.
//!
//! The cache disk gets a partition table of its own (one partition, named
//! [`PARTITION_NAME`]) and a filesystem, and is mounted at `/mnt/cache`
//! once the array's disks are (see `paritas serve`). A share's folder on it
//! (`/mnt/cache/media`) is one more branch of the share's mergerfs mount,
//! ahead of the data disks, so a file there is seen in the share like any
//! other. What a share does with it is its [`CacheMode`].
//!
//! Files on the cache are **not protected by parity**: the mover
//! ([`Mover`]) moves them to the array, by default every night, and moves
//! the files of shares that prefer the cache the other way. It moves one
//! file at a time, holding a write lease on it (`F_SETLEASE`): taken only
//! while nothing else has the file open, and broken (the move abandoned)
//! as soon as something opens it, so a file in use is never moved under
//! its user. A file is copied beside its new place, flushed, renamed in,
//! and only then removed from where it was.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// The folder, under the mount root, where the cache is mounted.
pub const CACHE_DIR: &str = "cache";

/// The name of the cache disk's partition.
pub const PARTITION_NAME: &str = "paritas-cache";

/// When the mover runs, unless set otherwise: every night.
pub const DEFAULT_MOVER_AT: &str = "03:40";

/// The folder, at the top of each disk's filesystem, a file is copied into
/// before it is renamed into place: outside every share (hidden, never a
/// share's name), and removed at the start and end of each run, so a copy
/// cut short by a crash or a power cut is not left in a share.
pub const TEMP_DIR: &str = ".paritas-mover";

/// Removes the mover's folder on the filesystem mounted on `root`, with
/// anything in it: at the start and end of a run, when no copy is under
/// way.
pub fn clear_temp(root: &Path) -> std::io::Result<()> {
    let clear = |at: &Path| match std::fs::remove_dir_all(at.join(TEMP_DIR)) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        done => done,
    };
    // In a pool each share has one of its own.
    for share in std::fs::read_dir(root).into_iter().flatten().flatten() {
        if crate::pools::is_volume(&share.path()) {
            clear(&share.path())?;
        }
    }
    clear(root)
}

/// What a share does with the cache.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CacheMode {
    /// New files go to the data disks. Files left on the cache (written
    /// while the share used it) are still seen, and the mover moves them
    /// to the array.
    #[default]
    No,
    /// New files go to the cache, while it has more than its minimum free
    /// space (then to the data disks); the mover moves them to the array.
    Yes,
    /// New files go to the cache only, and stay there: when it is full,
    /// writes fail. Files already on the data disks are still seen.
    Only,
    /// New files go to the cache, and stay there; the mover brings the
    /// share's files on the data disks over to it while it has room.
    Prefer,
}

impl CacheMode {
    /// Every mode, by name.
    pub const NAMES: [&str; 4] = ["no", "yes", "only", "prefer"];

    /// The mode named `name` (one of [`CacheMode::NAMES`]).
    pub fn parse(name: &str) -> Result<CacheMode, String> {
        match name {
            "no" => Ok(CacheMode::No),
            "yes" => Ok(CacheMode::Yes),
            "only" => Ok(CacheMode::Only),
            "prefer" => Ok(CacheMode::Prefer),
            _ => Err(format!(
                "unknown cache mode {name:?}: use no, yes, only or prefer"
            )),
        }
    }

    /// Its name.
    pub fn name(self) -> &'static str {
        match self {
            CacheMode::No => "no",
            CacheMode::Yes => "yes",
            CacheMode::Only => "only",
            CacheMode::Prefer => "prefer",
        }
    }

    /// Whether new files go to the cache first.
    pub fn writes_to_cache(self) -> bool {
        self != CacheMode::No
    }

    /// Whether the data disks may get new files.
    pub fn writes_to_disks(self) -> bool {
        self != CacheMode::Only
    }

    /// Which way the mover moves the share's files: off the cache, onto
    /// it, or neither.
    pub fn moves(self) -> Option<Direction> {
        match self {
            CacheMode::No | CacheMode::Yes => Some(Direction::ToArray),
            CacheMode::Prefer => Some(Direction::ToCache),
            CacheMode::Only => None,
        }
    }
}

/// Which way the mover moves a share's files.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    /// From the cache to the data disks.
    ToArray,
    /// From the data disks to the cache.
    ToCache,
}

/// The cache's settings, in the shares file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CacheConfig {
    /// Its filesystem's UUID, by which the disk is found.
    pub uuid: String,
    /// Its filesystem's type: `xfs`, `btrfs` or `ext4`.
    pub filesystem: String,
    /// Bytes to keep free on it: below that, new files of shares that use
    /// it go to the data disks (or, for `only`, fail), and the mover brings
    /// no more over.
    #[serde(default = "default_min_free")]
    pub min_free: u64,
    /// When the mover runs each day, `HH:MM` in local time; `None`: only
    /// when asked.
    #[serde(default = "default_mover_at")]
    pub mover_at: Option<String>,
    /// Its two halves, if it is on two disks that mirror each other.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mirror: Option<crate::mirror::Mirror>,
    /// The UUIDs of its partitions, if they are encrypted (see
    /// [`crate::crypt`]): until they are opened, nothing else tells that they
    /// are its.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub encrypted: Vec<String>,
}

fn default_min_free() -> u64 {
    2 << 30
}

fn default_mover_at() -> Option<String> {
    Some(DEFAULT_MOVER_AT.into())
}

impl CacheConfig {
    /// A new cache's settings, for a filesystem of `bytes`: 2 GiB kept
    /// free, or a tenth of a cache smaller than 20 GiB.
    pub fn new(uuid: String, filesystem: String, bytes: u64) -> CacheConfig {
        CacheConfig {
            uuid,
            filesystem,
            min_free: default_min_free().min(bytes / 10),
            mover_at: default_mover_at(),
            mirror: None,
            encrypted: Vec::new(),
        }
    }
}

/// Checks a time of day, `HH:MM` (24-hour), giving back its hour and minute.
pub fn parse_time(text: &str) -> Result<(u8, u8), String> {
    let bad = || format!("{text:?} is not a time of day: use HH:MM, such as 03:40");
    let (h, m) = text.split_once(':').ok_or_else(bad)?;
    if h.is_empty() || h.len() > 2 || m.len() != 2 {
        return Err(bad());
    }
    let h: u8 = h.parse().map_err(|_| bad())?;
    let m: u8 = m.parse().map_err(|_| bad())?;
    if h > 23 || m > 59 {
        return Err(bad());
    }
    Ok((h, m))
}

/// Why the cache cannot be removed: `holding` are the shares with files
/// on it, `kept` those of them whose files the mover keeps there.
pub fn holding_files(holding: &[String], kept: &[String]) -> String {
    let shares = |names: &[String]| {
        if names.len() == 1 {
            format!("share {}", names[0])
        } else {
            format!("shares {}", names.join(", "))
        }
    };
    let first = if kept.is_empty() {
        String::new()
    } else {
        format!(", after setting {} to `--cache yes`", shares(kept))
    };
    format!(
        "the cache holds files of {}: run the mover (paritas cache mover start) to move them \
         to the array first{first}, or remove the cache anyway (--force): the files stay on its \
         disk, but the shares no longer show them",
        shares(holding)
    )
}

/// Where the cache is mounted under the mount root.
pub fn mount_point(root: &Path) -> PathBuf {
    root.join(CACHE_DIR)
}

/// The cache's state, as status reports it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CacheStatus {
    /// Its settings.
    pub config: Option<CacheConfig>,
    /// Its partition, if found.
    pub device: Option<PathBuf>,
    /// The whole disk it is on, if found.
    pub disk: Option<PathBuf>,
    /// Where it is mounted, if it is.
    pub mount_point: Option<PathBuf>,
    /// Its space, if mounted.
    pub space: Option<crate::fs::Space>,
    /// Why it is not mounted, if it is not.
    pub error: Option<String>,
    /// Its disk's last health reading.
    pub health: Option<crate::health::DiskHealth>,
    /// Bytes on it in the folders of shares whose files the mover moves to
    /// the array: not protected by parity yet.
    pub unprotected_bytes: u64,
    /// The mover.
    pub mover: MoverStatus,
    /// When the disk was last told which space is unused (TRIM); `None` if it
    /// does not take that, or was not yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trimmed: Option<Trimmed>,
    /// Its two disks, if they mirror each other.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mirror: Option<crate::mirror::MirrorStatus>,
}

/// The last time the cache's disk was told which of its space is unused.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Trimmed {
    /// The cache's filesystem.
    pub uuid: String,
    /// When, in seconds since 1970.
    pub at: u64,
    /// How much was told of, in bytes.
    pub bytes: u64,
    /// Why it did not work, if it did not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// How often the cache's disk is told which space is unused.
pub const TRIM_EVERY: u64 = 7 * 86_400;

/// Tells the cache's disk once a week which of its space is unused (TRIM):
/// an SSD that does not know writes slower as time goes by, and wears out
/// sooner. Array disks are not told: parity covers their unused space too.
#[derive(Debug, Default)]
pub struct Trims {
    file: Option<PathBuf>,
    last: std::sync::Mutex<Option<Trimmed>>,
}

impl Trims {
    /// The last time is kept in `file` (nowhere if `None`).
    pub fn new(file: Option<PathBuf>) -> Trims {
        let last = file.as_deref().and_then(crate::record::load);
        Trims {
            file,
            last: std::sync::Mutex::new(last),
        }
    }

    /// The last time for the cache `uuid`.
    pub fn last(&self, uuid: &str) -> Option<Trimmed> {
        let last = self.last.lock().unwrap().clone();
        last.filter(|t| t.uuid == uuid)
    }

    /// Whether it is time again for the cache `uuid`, at `now`. A clock that
    /// was ahead does not put it off.
    pub fn due(&self, uuid: &str, now: u64) -> bool {
        self.last(uuid).is_none_or(|t| {
            // One that did not work may work tomorrow.
            let every = if t.error.is_some() {
                86_400
            } else {
                TRIM_EVERY
            };
            now.abs_diff(t.at) >= every
        })
    }

    /// Keeps what came of it.
    pub fn done(&self, new: Trimmed) {
        if let Some(file) = &self.file {
            let text = serde_json::to_vec_pretty(&new).expect("serialises");
            if let Err(e) = crate::record::save(file, &text) {
                eprintln!("paritasd: {}: {e}", file.display());
            }
        }
        *self.last.lock().unwrap() = Some(new);
    }
}

/// The bytes in `fstrim -v`'s answer: `/mnt/cache: 1 GiB (1073741824 bytes)
/// trimmed`.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn trimmed_bytes(said: &str) -> Option<u64> {
    let (before, _) = said.rsplit_once(" bytes)")?;
    before.rsplit_once('(')?.1.parse().ok()
}

/// A data disk the mover could move a file to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    /// Its slot (0 for disk 1).
    pub slot: usize,
    /// Its size, in bytes.
    pub bytes: u64,
    /// Its free space, in bytes.
    pub free: u64,
    /// How many of the file's folders, from the share's own down, it
    /// already has.
    pub depth: usize,
}

/// The data disk a file of `size` bytes moves to, as the share would place
/// it: among the disks with more than `min_free` bytes left after it, by
/// the share's allocation method; when folders are kept together, only
/// among the disks holding the most of the file's folders. `None` if no
/// disk has room.
pub fn choose_disk(
    candidates: &[Candidate],
    allocation: crate::shares::Allocation,
    keep_together: bool,
    min_free: u64,
    size: u64,
) -> Option<usize> {
    use crate::shares::Allocation;
    let room: Vec<&Candidate> = candidates
        .iter()
        .filter(|c| c.free >= size.saturating_add(min_free))
        .collect();
    let deepest = room.iter().map(|c| c.depth).max()?;
    let room: Vec<&Candidate> = room
        .into_iter()
        .filter(|c| !keep_together || c.depth == deepest)
        .collect();
    let chosen = match allocation {
        Allocation::MostFree => room
            .iter()
            .max_by_key(|c| (c.free, std::cmp::Reverse(c.slot))),
        Allocation::FillUp => room.iter().min_by_key(|c| c.slot),
        Allocation::LeastUsed => room.iter().min_by(|a, b| {
            let used =
                |c: &Candidate| (c.bytes - c.free.min(c.bytes)) as f64 / c.bytes.max(1) as f64;
            used(a)
                .partial_cmp(&used(b))
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(a.slot.cmp(&b.slot))
        }),
    };
    chosen.map(|c| c.slot)
}

/// The mover's state.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MoverStatus {
    /// The run going on, if one is.
    pub running: Option<MoverRun>,
    /// The last run that ended.
    pub last: Option<MoverRun>,
}

/// One run of the mover.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MoverRun {
    /// When it started (Unix time).
    pub started: u64,
    /// When it ended, if it has.
    pub finished: Option<u64>,
    /// Why it ran: `schedule` or `asked`.
    pub why: String,
    /// Files moved.
    pub files: u64,
    /// Bytes moved.
    pub bytes: u64,
    /// Files left where they were, and why (the first [`MAX_LISTED`]).
    pub skipped: Vec<String>,
    /// How many were left, in all.
    pub skipped_count: u64,
    /// The file being moved.
    pub current: Option<String>,
    /// Whether it was stopped before the end.
    pub cancelled: bool,
}

/// How many skipped files a run lists.
pub const MAX_LISTED: usize = 20;

impl MoverRun {
    /// Notes a file left where it was.
    pub fn skip(&mut self, what: String) {
        self.skipped_count += 1;
        if self.skipped.len() < MAX_LISTED {
            self.skipped.push(what);
        }
    }

    /// What it did, in a sentence.
    pub fn summary(&self) -> String {
        let mut s = format!(
            "{} file(s) moved ({})",
            self.files,
            crate::notify::human_bytes(self.bytes)
        );
        if self.skipped_count > 0 {
            s += &format!(", {} left where they were", self.skipped_count);
        }
        if self.cancelled {
            s += ", stopped before the end";
        }
        s
    }
}

/// The mover: one run at a time, stopped on request.
#[derive(Debug, Default)]
pub struct Mover {
    state: std::sync::Mutex<MoverStatus>,
    cancel: std::sync::atomic::AtomicBool,
}

impl Mover {
    /// Its state.
    pub fn status(&self) -> MoverStatus {
        self.state.lock().unwrap().clone()
    }

    /// Marks a run started; `false` if one already runs.
    pub fn begin(&self, why: &str, now: u64) -> bool {
        let mut state = self.state.lock().unwrap();
        if state.running.is_some() {
            return false;
        }
        self.cancel
            .store(false, std::sync::atomic::Ordering::SeqCst);
        state.running = Some(MoverRun {
            started: now,
            why: why.into(),
            ..MoverRun::default()
        });
        true
    }

    /// Changes the run going on.
    pub fn update(&self, f: impl FnOnce(&mut MoverRun)) {
        if let Some(run) = self.state.lock().unwrap().running.as_mut() {
            f(run);
        }
    }

    /// Ends the run going on, giving it back.
    pub fn end(&self, now: u64) -> Option<MoverRun> {
        let mut state = self.state.lock().unwrap();
        let mut run = state.running.take()?;
        run.finished = Some(now);
        run.current = None;
        run.cancelled = self.cancelled();
        state.last = Some(run.clone());
        Some(run)
    }

    /// Asks the run going on to stop after the file it is moving (that
    /// file stays where it was). Whether one was running.
    pub fn stop(&self) -> bool {
        self.cancel.store(true, std::sync::atomic::Ordering::SeqCst);
        self.state.lock().unwrap().running.is_some()
    }

    /// Whether the run was asked to stop.
    pub fn cancelled(&self) -> bool {
        self.cancel.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Whether a run is going on.
    pub fn is_running(&self) -> bool {
        self.state.lock().unwrap().running.is_some()
    }
}

/// A file that was moved to another disk.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Went {
    /// How much was copied: nothing for a link, or another name of a file that
    /// went before.
    pub bytes: u64,
    /// When it had last been changed where it was, by its change time.
    pub changed: u64,
    /// Its inode where it is now, and its change time there.
    pub inode: u64,
    /// As above.
    pub now: (i64, i64),
}

/// What came of a file that is on two disks (see `end_double`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Double {
    /// Both have the same size and time.
    Same,
    /// They differ.
    Different,
    /// They were the same: the second one is removed, of so many bytes.
    Removed(u64),
    /// Not now, and why.
    Later(String),
}

/// What came of moving one file.
#[derive(Debug, PartialEq, Eq)]
pub enum Moved {
    /// Moved.
    Done(Went),
    /// Left where it was, and why.
    Skipped(String),
}

#[cfg(target_os = "linux")]
pub use sys::*;

#[cfg(target_os = "linux")]
mod sys {
    use super::*;
    use std::ffi::{CString, OsStr};
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::DirBuilderExt;
    use std::path::Component;

    fn c(path: &Path) -> std::io::Result<CString> {
        CString::new(path.as_os_str().as_bytes())
            .map_err(|_| std::io::Error::from(std::io::ErrorKind::InvalidInput))
    }

    fn check(r: libc::c_int) -> std::io::Result<libc::c_int> {
        if r < 0 {
            Err(std::io::Error::last_os_error())
        } else {
            Ok(r)
        }
    }

    fn lstat(path: &Path) -> std::io::Result<libc::stat> {
        let p = c(path)?;
        // SAFETY: a valid C string and a stat buffer.
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        check(unsafe { libc::lstat(p.as_ptr(), &mut st) })?;
        Ok(st)
    }

    fn fstat(fd: &OwnedFd) -> std::io::Result<libc::stat> {
        // SAFETY: an open descriptor and a stat buffer.
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        check(unsafe { libc::fstat(fd.as_raw_fd(), &mut st) })?;
        Ok(st)
    }

    pub(super) fn open(
        path: &Path,
        flags: libc::c_int,
        mode: libc::mode_t,
    ) -> std::io::Result<OwnedFd> {
        let p = c(path)?;
        // SAFETY: a valid C string; the descriptor is owned from here.
        let fd = check(unsafe { libc::open(p.as_ptr(), flags | libc::O_CLOEXEC, mode) })?;
        Ok(unsafe { OwnedFd::from_raw_fd(fd) })
    }

    type ListXattr =
        unsafe extern "C" fn(*const libc::c_char, *mut libc::c_char, libc::size_t) -> libc::ssize_t;
    type GetXattr = unsafe extern "C" fn(
        *const libc::c_char,
        *const libc::c_char,
        *mut libc::c_void,
        libc::size_t,
    ) -> libc::ssize_t;

    /// The lease's state on `fd`: whether it is still a write lease (no one
    /// has opened the file since it was taken).
    fn lease(fd: &OwnedFd) -> std::io::Result<()> {
        ignore_lease_signal();
        // SAFETY: fcntl on an open descriptor.
        match unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETLEASE, libc::F_WRLCK) } {
            0 => Ok(()),
            _ => Err(std::io::Error::last_os_error()),
        }
    }

    fn lease_held(fd: &OwnedFd) -> bool {
        // SAFETY: fcntl on an open descriptor.
        unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_GETLEASE) == libc::F_WRLCK }
    }

    /// The extended attributes of `path`: user data Samba keeps (DOS
    /// attributes), ACLs, capabilities. With `follow`, of what a link leads
    /// to, as for an open file's [`fd_path`].
    fn xattrs(path: &Path, follow: bool) -> std::io::Result<Vec<(CString, Vec<u8>)>> {
        let p = c(path)?;
        let (list, get) = if follow {
            (libc::listxattr as ListXattr, libc::getxattr as GetXattr)
        } else {
            (libc::llistxattr as ListXattr, libc::lgetxattr as GetXattr)
        };
        // SAFETY: valid C strings and buffers of the given sizes throughout.
        let len = unsafe { list(p.as_ptr(), std::ptr::null_mut(), 0) };
        if len < 0 {
            let e = std::io::Error::last_os_error();
            return if e.raw_os_error() == Some(libc::ENOTSUP) {
                Ok(Vec::new())
            } else {
                Err(e)
            };
        }
        let mut names = vec![0u8; len as usize];
        let len = check(unsafe {
            list(p.as_ptr(), names.as_mut_ptr().cast(), names.len()) as libc::c_int
        })?;
        names.truncate(len as usize);
        let mut out = Vec::new();
        for name in names.split(|b| *b == 0).filter(|n| !n.is_empty()) {
            let name = CString::new(name).expect("no NUL inside");
            let size = unsafe { get(p.as_ptr(), name.as_ptr(), std::ptr::null_mut(), 0) };
            if size < 0 {
                continue;
            }
            let mut value = vec![0u8; size as usize];
            let size = unsafe {
                get(
                    p.as_ptr(),
                    name.as_ptr(),
                    value.as_mut_ptr().cast(),
                    value.len(),
                )
            };
            if size < 0 {
                continue;
            }
            value.truncate(size as usize);
            out.push((name, value));
        }
        Ok(out)
    }

    fn set_xattrs(path: &Path, attrs: &[(CString, Vec<u8>)]) -> std::io::Result<()> {
        let p = c(path)?;
        for (name, value) in attrs {
            // SAFETY: valid C strings and a buffer of the given length.
            check(unsafe {
                libc::lsetxattr(
                    p.as_ptr(),
                    name.as_ptr(),
                    value.as_ptr().cast(),
                    value.len(),
                    0,
                )
            })?;
        }
        Ok(())
    }

    /// Gives `path` (not following a link) the owner, mode and times in `st`,
    /// and the extended attributes `attrs`.
    fn copy_metadata(
        attrs: &[(CString, Vec<u8>)],
        st: &libc::stat,
        path: &Path,
        link: bool,
    ) -> std::io::Result<()> {
        let p = c(path)?;
        // SAFETY: a valid C string throughout.
        check(unsafe { libc::lchown(p.as_ptr(), st.st_uid, st.st_gid) })?;
        if !link {
            // After the owner: chown clears the set-user-ID bits.
            crate::files::chmod_at(path, st.st_mode & 0o7777)?;
        }
        set_xattrs(path, attrs)?;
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
        check(unsafe {
            libc::utimensat(
                libc::AT_FDCWD,
                p.as_ptr(),
                times.as_ptr(),
                libc::AT_SYMLINK_NOFOLLOW,
            )
        })?;
        Ok(())
    }

    /// A folder held open. What is done in it is done there, wherever its
    /// name, or that of a folder above it, leads by now: users of a share
    /// may change them while the mover, which is root, works.
    #[derive(Debug)]
    pub struct Folder(OwnedFd);

    impl Folder {
        /// Opens folder `rel` of `root`, which may hold no link, not even one
        /// that stays inside.
        pub fn open(root: &Path, rel: &Path) -> std::io::Result<Folder> {
            let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW;
            let mut at = Folder(open(root, flags, 0)?);
            for part in rel.components() {
                at = at.child(name_of(part)?)?;
            }
            Ok(at)
        }

        /// Opens its folder `name`, not following a link.
        fn child(&self, name: &OsStr) -> std::io::Result<Folder> {
            let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW;
            open(&self.at(name), flags, 0).map(Folder)
        }

        /// The path of the entry `name` in it (`.` for the folder itself),
        /// for as long as it is open.
        pub fn at(&self, name: impl AsRef<Path>) -> PathBuf {
            fd_path(&self.0).join(name)
        }

        /// Whether nothing is in it.
        pub fn is_empty(&self) -> bool {
            std::fs::read_dir(fd_path(&self.0)).is_ok_and(|mut d| d.next().is_none())
        }

        fn sync(&self) {
            // SAFETY: fsync on an open descriptor.
            unsafe { libc::fsync(self.0.as_raw_fd()) };
        }
    }

    /// What is open as `fd`, as a path.
    fn fd_path(fd: &OwnedFd) -> PathBuf {
        format!("/proc/self/fd/{}", fd.as_raw_fd()).into()
    }

    /// One name of a path inside a share: not `..`, nor the root.
    fn name_of(part: Component<'_>) -> std::io::Result<&OsStr> {
        match part {
            Component::Normal(name) => Ok(name),
            _ => Err(std::io::Error::from(std::io::ErrorKind::InvalidInput)),
        }
    }

    /// Makes the folders of `rel` (a folder path inside the share) under
    /// `to`, as they are under `from`: same owner, mode and attributes.
    /// Gives back the last one, open, of each side.
    pub fn make_folders(from: &Path, to: &Path, rel: &Path) -> std::io::Result<(Folder, Folder)> {
        let mut src = Folder::open(from, Path::new(""))?;
        let mut dst = Folder::open(to, Path::new(""))?;
        let mut so_far = to.to_path_buf();
        for part in rel.components() {
            let name = name_of(part)?;
            so_far.push(name);
            let below = src.child(name)?;
            let made = {
                let p = c(&dst.at(name))?;
                // SAFETY: a valid C string.
                match check(unsafe { libc::mkdir(p.as_ptr(), 0o700) }) {
                    Ok(_) => true,
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => false,
                    Err(e) => return Err(e),
                }
            };
            let new = dst.child(name).map_err(|e| match e.raw_os_error() {
                Some(libc::ENOTDIR | libc::ELOOP) => std::io::Error::other(format!(
                    "{} is in the way, and not a folder",
                    so_far.display()
                )),
                _ => e,
            })?;
            if made {
                // Still the one made here, not another put in its place.
                let st = fstat(&new.0)?;
                // SAFETY: it cannot fail.
                let me = unsafe { libc::geteuid() };
                if st.st_uid != me || st.st_mode & 0o7777 & !libc::S_ISGID != 0o700 {
                    return Err(std::io::Error::other(format!(
                        "{} was changed while it was being made",
                        so_far.display()
                    )));
                }
                let of = fstat(&below.0)?;
                let attrs = xattrs(&fd_path(&below.0), true)?;
                copy_metadata(&attrs, &of, &new.at("."), false)?;
            }
            (src, dst) = (below, new);
        }
        Ok((src, dst))
    }

    /// How many of `rel`'s folders `root` has, from the first down.
    pub fn folder_depth(root: &Path, rel: &Path) -> usize {
        let Ok(mut at) = Folder::open(root, Path::new("")) else {
            return 0;
        };
        let mut depth = 0;
        for part in rel.components() {
            match name_of(part).and_then(|name| at.child(name)) {
                Ok(below) => at = below,
                Err(_) => break,
            }
            depth += 1;
        }
        depth
    }

    /// Removes folder `rel` of the share's folder `root`, if it is empty.
    pub fn remove_folder(root: &Path, rel: &Path) -> std::io::Result<()> {
        match (rel.parent(), rel.file_name()) {
            (Some(parent), Some(name)) => std::fs::remove_dir(Folder::open(root, parent)?.at(name)),
            // The share's own: only root may change what is around it.
            _ => std::fs::remove_dir(root),
        }
    }

    fn went(bytes: u64, before: &libc::stat, now: &libc::stat) -> Went {
        Went {
            bytes,
            changed: before.st_ctime as u64,
            inode: now.st_ino,
            now: (now.st_ctime, now.st_ctime_nsec),
        }
    }

    /// Moves `rel` (a file or symbolic link, relative to the share's
    /// folder) from the share's folder `from` to `to` (on another
    /// filesystem), as described in the module's documentation. `stop`
    /// abandons a copy under way. `link_to`, for a file with several names,
    /// is the new place of a name already moved: this one is linked to it.
    /// Its folders are opened once, and worked in from then on
    /// ([`Folder`]). With `verify`, the copy is read back from its disk and compared
    /// before the file it was made from is removed.
    pub fn move_one(
        from: &Path,
        to: &Path,
        rel: &Path,
        link_to: Option<&Path>,
        verify: bool,
        stop: &dyn Fn() -> bool,
    ) -> std::io::Result<Moved> {
        let (Some(parent), Some(name)) = (rel.parent(), rel.file_name()) else {
            return Err(std::io::Error::from(std::io::ErrorKind::InvalidInput));
        };
        // Looked at before any folder is made on the other side.
        lstat(&Folder::open(from, parent)?.at(name))?;
        let (src_dir, dst_dir) = make_folders(from, to, parent)?;
        let (src, dst) = (src_dir.at(name), dst_dir.at(name));
        let st = lstat(&src)?;
        if let Ok(there) = lstat(&dst) {
            if let Some(done) = finish_move(&src, &dst, rel, (&st, &there), stop)? {
                return Ok(done);
            }
            // As the user sees it, not through this server's mount namespace.
            let at = to.join(rel);
            let at = at.strip_prefix("/proc/1/root").unwrap_or(&at);
            return Ok(Moved::Skipped(format!(
                "{}: there is already another one at {}",
                rel.display(),
                Path::new("/").join(at).display()
            )));
        }
        // In the mover's folder at the top of the destination's filesystem
        // (`to` is a share's folder there): one file moves at a time. A share
        // that is a volume of its own cannot be renamed into from there.
        let top = match crate::pools::is_volume(to) {
            true => to,
            false => to.parent().unwrap_or(to),
        };
        let temp_dir = top.join(super::TEMP_DIR);
        if let Err(e) = std::fs::DirBuilder::new().mode(0o700).create(&temp_dir) {
            if e.kind() != std::io::ErrorKind::AlreadyExists {
                return Err(e);
            }
        }
        let temp = temp_dir.join("moving");
        let _ = std::fs::remove_file(&temp);
        let kind = st.st_mode & libc::S_IFMT;
        if kind == libc::S_IFLNK {
            let target = std::fs::read_link(&src)?;
            std::os::unix::fs::symlink(&target, &temp)?;
            let moved = (|| {
                copy_metadata(&xattrs(&src, false)?, &st, &temp, true)?;
                rename_new(&temp, &dst)?;
                std::fs::remove_file(&src)
            })();
            if moved.is_err() {
                let _ = std::fs::remove_file(&temp);
            }
            return moved.map(|()| Moved::Done(Went::default()));
        }
        if kind != libc::S_IFREG {
            return Ok(Moved::Skipped(format!(
                "{}: not a file, folder or link (a device, pipe or socket)",
                rel.display()
            )));
        }
        // Not waiting, should a pipe be there by now.
        let how = libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK;
        let source = match open(&src, how, 0) {
            // Somebody else has a lease on it, such as Samba.
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                return Ok(Moved::Skipped(format!("{}: in use", rel.display())));
            }
            opened => opened?,
        };
        if let Err(e) = lease(&source) {
            return Ok(Moved::Skipped(match e.raw_os_error() {
                Some(libc::EAGAIN) | Some(libc::EBUSY) => format!("{}: in use", rel.display()),
                _ => format!("{}: cannot be locked for the move: {e}", rel.display()),
            }));
        }
        let before = fstat(&source)?;
        // Whether the name still is that of the file that was opened.
        let still_it =
            || lstat(&src).is_ok_and(|st| (st.st_dev, st.st_ino) == (before.st_dev, before.st_ino));
        if let Some(first) = link_to {
            // Another name of a file already moved: linked to it, so the
            // names stay one file.
            let first = first.strip_prefix(to).map_err(std::io::Error::other)?;
            let (Some(parent), Some(name)) = (first.parent(), first.file_name()) else {
                return Err(std::io::Error::from(std::io::ErrorKind::InvalidInput));
            };
            std::fs::hard_link(Folder::open(to, parent)?.at(name), &temp)?;
            let moved = (|| {
                // It may have been changed since, or be another by now.
                let of = |st: &libc::stat| {
                    let kind = st.st_mode & libc::S_IFMT;
                    (kind, st.st_uid, st.st_size, st.st_mtime, st.st_mtime_nsec)
                };
                if of(&lstat(&temp)?) != of(&before) || !still_it() {
                    return Ok(Moved::Skipped(format!(
                        "{}: changed while it was being moved",
                        rel.display()
                    )));
                }
                rename_new(&temp, &dst)?;
                if !lease_held(&source) {
                    std::fs::remove_file(&dst)?;
                    return Ok(Moved::Skipped(format!("{}: in use", rel.display())));
                }
                let now = lstat(&dst)?;
                std::fs::remove_file(&src)?;
                Ok(Moved::Done(went(0, &before, &now)))
            })();
            if !matches!(moved, Ok(Moved::Done(_))) {
                let _ = std::fs::remove_file(&temp);
            }
            return moved;
        }
        let target = open(
            &temp,
            libc::O_RDWR | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW,
            0o600,
        )?;
        let abandon = || stop() || !lease_held(&source);
        let copied = copy_data(&source, &target, before.st_size, &abandon);
        let moved = (|| {
            let given_up = || {
                let why = if stop() { "stopped" } else { "in use" };
                Ok(Moved::Skipped(format!("{}: {why}", rel.display())))
            };
            if !copied? {
                return given_up();
            }
            // SAFETY: fsync on an open descriptor.
            check(unsafe { libc::fsync(target.as_raw_fd()) })?;
            if verify {
                match same_data(&source, &target, before.st_size, &abandon)? {
                    None => return given_up(),
                    Some(true) => {}
                    Some(false) => {
                        return Err(std::io::Error::other(
                            "the copy does not read back as it was written: the file stays \
                             where it was",
                        ));
                    }
                }
            }
            copy_metadata(&xattrs(&fd_path(&source), true)?, &before, &temp, false)?;
            check(unsafe { libc::fsync(target.as_raw_fd()) })?;
            let after = fstat(&source)?;
            let changed = (
                after.st_size,
                after.st_mtime,
                after.st_mtime_nsec,
                after.st_ctime,
                after.st_ctime_nsec,
            ) != (
                before.st_size,
                before.st_mtime,
                before.st_mtime_nsec,
                before.st_ctime,
                before.st_ctime_nsec,
            );
            if changed || !lease_held(&source) || !still_it() {
                return Ok(Moved::Skipped(format!(
                    "{}: changed while it was being moved",
                    rel.display()
                )));
            }
            rename_new(&temp, &dst)?;
            let now = fstat(&target)?;
            dst_dir.sync();
            if !lease_held(&source) {
                // Opened at the last moment: it stays where it was.
                std::fs::remove_file(&dst)?;
                return Ok(Moved::Skipped(format!("{}: in use", rel.display())));
            }
            std::fs::remove_file(&src)?;
            Ok(Moved::Done(went(before.st_size as u64, &before, &now)))
        })();
        if !matches!(moved, Ok(Moved::Done(_))) {
            let _ = std::fs::remove_file(&temp);
        }
        drop(source);
        moved
    }

    /// After a power cut a file may be in both places: its copy is flushed, and
    /// that the original was removed is not on the disk yet. If it is the same
    /// file to the last byte, with the same owner, mode and times, the original
    /// is removed now, with the same care as by [`move_one`]. `None` if not.
    fn finish_move(
        src: &Path,
        dst: &Path,
        rel: &Path,
        (st, there): (&libc::stat, &libc::stat),
        stop: &dyn Fn() -> bool,
    ) -> std::io::Result<Option<Moved>> {
        let of = |st: &libc::stat| {
            let who = (st.st_mode, st.st_uid, st.st_gid);
            (who, st.st_size, st.st_mtime, st.st_mtime_nsec)
        };
        let id = |st: &libc::stat| (st.st_dev, st.st_ino);
        let file = st.st_mode & libc::S_IFMT == libc::S_IFREG;
        if !file || of(st) != of(there) || id(st) == id(there) {
            return Ok(None);
        }
        let how = libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK;
        let (source, target) = (open(src, how, 0)?, open(dst, how, 0)?);
        if xattrs(&fd_path(&source), true)? != xattrs(&fd_path(&target), true)? {
            return Ok(None);
        }
        // Not known yet whether they are the same: nobody is to remove one.
        let later = |why: &str| {
            let why = format!("{}: {why}", rel.display());
            Ok(Some(Moved::Skipped(why)))
        };
        if lease(&source).is_err() {
            return later("in use");
        }
        let as_seen = || -> std::io::Result<bool> {
            let (a, b) = (fstat(&source)?, fstat(&target)?);
            let ctime = |st: &libc::stat| (st.st_ctime, st.st_ctime_nsec);
            let unchanged = |now: &libc::stat, was: &libc::stat| {
                id(now) == id(was) && of(now) == of(was) && ctime(now) == ctime(was)
            };
            Ok(unchanged(&a, st)
                && unchanged(&b, there)
                && lstat(src).is_ok_and(|now| id(&now) == id(st))
                && lstat(dst).is_ok_and(|now| id(&now) == id(there)))
        };
        let abandon = || stop() || !lease_held(&source);
        // SAFETY: fsync on an open descriptor.
        check(unsafe { libc::fsync(target.as_raw_fd()) })?;
        match same_data(&source, &target, st.st_size, &abandon)? {
            None if stop() => return later("stopped"),
            None => return later("in use"),
            Some(false) => return Ok(None),
            Some(true) => {}
        }
        if !as_seen()? {
            return later("changed while it was being moved");
        }
        if !lease_held(&source) {
            return later("in use");
        }
        std::fs::remove_file(src)?;
        Ok(Some(Moved::Done(went(0, st, there))))
    }

    /// Looks at the file `rel` that both `first` and `second` have; if `clean`
    /// and they are the same, the one of `second` is removed. `None` if it is
    /// not in both any more.
    pub fn end_double(
        first: &Path,
        second: &Path,
        rel: &Path,
        clean: bool,
        stop: &dyn Fn() -> bool,
    ) -> std::io::Result<Option<Double>> {
        let (Some(parent), Some(name)) = (rel.parent(), rel.file_name()) else {
            return Err(std::io::Error::from(std::io::ErrorKind::InvalidInput));
        };
        let gone = |e: &std::io::Error| e.kind() == std::io::ErrorKind::NotFound;
        let folders =
            Folder::open(first, parent).and_then(|a| Ok((a, Folder::open(second, parent)?)));
        let (keep, other) = match folders {
            Ok((a, b)) => (a, b),
            Err(e) if gone(&e) => return Ok(None),
            Err(e) => return Err(e),
        };
        let (dst, src) = (keep.at(name), other.at(name));
        let (there, st) = match (lstat(&dst), lstat(&src)) {
            (Ok(there), Ok(st)) => (there, st),
            (Err(e), _) | (_, Err(e)) if gone(&e) => return Ok(None),
            (Err(e), _) | (_, Err(e)) => return Err(e),
        };
        let seen = |st: &libc::stat| (st.st_mode, st.st_size, st.st_mtime, st.st_mtime_nsec);
        if seen(&st) != seen(&there) {
            return Ok(Some(Double::Different));
        }
        if !clean {
            return Ok(Some(Double::Same));
        }
        Ok(Some(
            match finish_move(&src, &dst, rel, (&st, &there), stop)? {
                // Another name of it still holds its room.
                Some(Moved::Done(_)) if st.st_nlink > 1 => Double::Removed(0),
                Some(Moved::Done(_)) => Double::Removed(st.st_size as u64),
                Some(Moved::Skipped(why)) => {
                    let why = why.rsplit(": ").next().unwrap_or_default();
                    Double::Later(why.to_owned())
                }
                None => Double::Different,
            },
        ))
    }

    /// The next stretch of `file` holding data, from `at` on: where it
    /// starts and ends. The rest are holes, which read as zeros. `None`
    /// after the last.
    fn next_data(file: &OwnedFd, at: i64, size: i64) -> std::io::Result<Option<(i64, i64)>> {
        if at >= size {
            return Ok(None);
        }
        // SAFETY: lseek on an open descriptor.
        let seek = |at, how| unsafe { libc::lseek(file.as_raw_fd(), at, how) };
        let start = seek(at, libc::SEEK_DATA);
        if start < 0 {
            let e = std::io::Error::last_os_error();
            return match e.raw_os_error() {
                Some(libc::ENXIO) => Ok(None),
                // A filesystem without holes.
                Some(libc::EINVAL) => Ok(Some((at, size))),
                _ => Err(e),
            };
        }
        if start >= size {
            return Ok(None);
        }
        let end = seek(start, libc::SEEK_HOLE);
        if end < 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(Some((start, end.min(size))))
    }

    /// Reads `buf.len()` bytes at `at`, or fewer at the end of the file.
    fn read_at(file: &OwnedFd, buf: &mut [u8], at: i64) -> std::io::Result<usize> {
        let mut done = 0;
        while done < buf.len() {
            // SAFETY: into the buffer's remaining part.
            let n = unsafe {
                libc::pread(
                    file.as_raw_fd(),
                    buf[done..].as_mut_ptr().cast(),
                    buf.len() - done,
                    at + done as i64,
                )
            };
            match n {
                0 => break,
                n if n > 0 => done += n as usize,
                _ => {
                    let e = std::io::Error::last_os_error();
                    if e.kind() != std::io::ErrorKind::Interrupted {
                        return Err(e);
                    }
                }
            }
        }
        Ok(done)
    }

    /// Copies all of `from`, of `size` bytes, into `to`, an empty file; its
    /// holes stay holes (a virtual machine's disk takes no more room than
    /// it did). `false` if `abandon` said to stop first.
    fn copy_data(
        from: &OwnedFd,
        to: &OwnedFd,
        size: i64,
        abandon: &dyn Fn() -> bool,
    ) -> std::io::Result<bool> {
        let mut buf = vec![0u8; 4 << 20];
        // SAFETY: on an open descriptor.
        check(unsafe { libc::ftruncate(to.as_raw_fd(), size) })?;
        let mut at = 0;
        while let Some((start, end)) = next_data(from, at, size)? {
            at = start;
            while at < end {
                if abandon() {
                    return Ok(false);
                }
                let want = (end - at).min(buf.len() as i64) as usize;
                let n = read_at(from, &mut buf[..want], at)?;
                if n == 0 {
                    // Cut short meanwhile: noticed by the caller.
                    return Ok(true);
                }
                let mut done = 0;
                while done < n {
                    // SAFETY: from the buffer's filled part.
                    let w = unsafe {
                        libc::pwrite(
                            to.as_raw_fd(),
                            buf[done..n].as_ptr().cast(),
                            n - done,
                            at + done as i64,
                        )
                    };
                    if w < 0 {
                        let e = std::io::Error::last_os_error();
                        if e.kind() == std::io::ErrorKind::Interrupted {
                            continue;
                        }
                        return Err(e);
                    }
                    done += w as usize;
                }
                at += n as i64;
            }
        }
        Ok(!abandon())
    }

    /// Whether the copy `b`, flushed, reads from its disk as `a` does.
    /// `None` if `abandon` said to stop first.
    pub(super) fn same_data(
        a: &OwnedFd,
        b: &OwnedFd,
        size: i64,
        abandon: &dyn Fn() -> bool,
    ) -> std::io::Result<Option<bool>> {
        // What was just written is still in memory: dropped, so that the
        // disk is read.
        // SAFETY: advice about an open descriptor.
        unsafe { libc::posix_fadvise(b.as_raw_fd(), 0, 0, libc::POSIX_FADV_DONTNEED) };
        if fstat(b)?.st_size != size {
            return Ok(Some(false));
        }
        let (mut x, mut y) = (vec![0u8; 4 << 20], vec![0u8; 4 << 20]);
        let mut at = 0;
        while at < size {
            // Where both have holes there is nothing to read.
            let next = [next_data(a, at, size)?, next_data(b, at, size)?];
            let Some(start) = next.iter().flatten().map(|(s, _)| *s).min() else {
                break;
            };
            at = start;
            if abandon() {
                return Ok(None);
            }
            let want = (size - at).min(x.len() as i64) as usize;
            let (n, m) = (
                read_at(a, &mut x[..want], at)?,
                read_at(b, &mut y[..want], at)?,
            );
            if n != want || m != want || x[..n] != y[..m] {
                return Ok(Some(false));
            }
            at += want as i64;
        }
        Ok(Some(true))
    }

    /// Renames `from` to `to`, which must not exist.
    fn rename_new(from: &Path, to: &Path) -> std::io::Result<()> {
        let (f, t) = (c(from)?, c(to)?);
        // SAFETY: valid C strings.
        check(unsafe {
            libc::renameat2(
                libc::AT_FDCWD,
                f.as_ptr(),
                libc::AT_FDCWD,
                t.as_ptr(),
                libc::RENAME_NOREPLACE,
            )
        })
        .map(drop)
    }

    /// Partitions `disk` for the cache, destroying what is on it: its first
    /// and last MiB are cleared (old partition tables and filesystem
    /// signatures), and a GPT is written with one partition, from 1 MiB to
    /// the end of the disk (rounded down to 1 MiB), named
    /// [`PARTITION_NAME`]. Gives back the partition's device.
    pub fn prepare(disk: &Path) -> Result<PathBuf, String> {
        prepare_sized(disk, None)
    }

    /// [`prepare`], with a partition of `bytes`, if given, and the rest of the
    /// disk left alone: as large as the other half of a mirror.
    pub fn prepare_sized(disk: &Path, bytes: Option<u64>) -> Result<PathBuf, String> {
        prepare_named(disk, bytes, PARTITION_NAME)
    }

    /// The same, with a name for the partition.
    pub fn prepare_named(disk: &Path, bytes: Option<u64>, name: &str) -> Result<PathBuf, String> {
        use crate::device::BlockDevice;
        const MIB: u64 = 1 << 20;
        let dev = BlockDevice::open(disk, true).map_err(|e| e.to_string())?;
        let bs = dev.logical_block_size() as u64;
        let too_small = || format!("{} is too small (at least 1 GiB)", disk.display());
        let end = MIB + room(&dev);
        let end = bytes.map_or(end, |b| end.min(MIB + b / MIB * MIB));
        if end < MIB + (1 << 30) {
            return Err(too_small());
        }
        let fail = |e: crate::Error| format!("{}: {e}", disk.display());
        dev.zero(0, 2 * MIB).map_err(fail)?;
        let tail = dev.size() / MIB * MIB - MIB;
        dev.zero(tail, MIB).map_err(fail)?;
        crate::gpt::write(
            &dev,
            crate::random::uuid_v4(),
            &[crate::gpt::Partition {
                number: 1,
                type_guid: paritas_core::format::LINUX_FILESYSTEM_PARTITION_TYPE,
                unique_guid: crate::random::uuid_v4(),
                first_lba: MIB / bs,
                last_lba: end / bs - 1,
                name: name.into(),
            }],
        )
        .map_err(fail)?;
        dev.flush().map_err(fail)?;
        dev.reread_partitions().map_err(fail)?;
        drop(dev);
        let waited = std::time::Instant::now();
        loop {
            if let Some(part) = partition(disk, 1).filter(|p| p.exists()) {
                return Ok(part);
            }
            if waited.elapsed() > std::time::Duration::from_secs(10) {
                return Err(format!(
                    "{}: its new partition did not appear",
                    disk.display()
                ));
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }

    /// Whether `disk` can be told which of its space is unused.
    pub fn takes_trim(disk: &Path) -> bool {
        disk.file_name()
            .map(|name| {
                Path::new("/sys/class/block")
                    .join(name)
                    .join("queue/discard_max_bytes")
            })
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|t| t.trim().parse::<u64>().ok())
            .is_some_and(|most| most > 0)
    }

    /// Tells the disks of the filesystem at `point` which of its space is
    /// unused, and says how much that is.
    pub fn trim(point: &Path) -> Result<u64, String> {
        let said = crate::fs::host_output("fstrim", &["-v".as_ref(), point.as_os_str()])?;
        Ok(trimmed_bytes(&said).unwrap_or(0))
    }

    /// How large the cache's partition can be on `dev`: from 1 MiB on, to where
    /// the backup of the partition table is, in whole MiB. 0 if it is too small
    /// for one.
    pub fn room(dev: &crate::device::BlockDevice) -> u64 {
        const MIB: u64 = 1 << 20;
        let bs = dev.logical_block_size();
        crate::gpt::Geometry::new(dev.size(), bs).map_or(0, |g| {
            ((g.last_usable_lba + 1) * u64::from(bs) / MIB).saturating_sub(1) * MIB
        })
    }

    /// The device of partition `number` of `disk`, as the kernel lists it.
    pub fn partition(disk: &Path, number: u32) -> Option<PathBuf> {
        let disk = std::fs::canonicalize(disk).ok()?;
        let name = disk.file_name()?.to_str()?;
        let entries = std::fs::read_dir(Path::new("/sys/class/block").join(name)).ok()?;
        entries.flatten().find_map(|e| {
            let n = std::fs::read_to_string(e.path().join("partition")).ok()?;
            (n.trim().parse() == Ok(number)).then(|| Path::new("/dev").join(e.file_name()))
        })
    }

    /// What the kernel's device `name` was opened of, if that is an encrypted
    /// partition.
    fn under(name: &str) -> Option<String> {
        let sys = Path::new("/sys/class/block").join(name);
        let called = std::fs::read_to_string(sys.join("dm/name")).ok()?;
        if !crate::crypt::is_ours(called.trim()) {
            return None;
        }
        let mut of = std::fs::read_dir(sys.join("slaves")).ok()?;
        Some(of.next()?.ok()?.file_name().to_string_lossy().into_owned())
    }

    /// Whether the partition `part` is there, or, if it is what was opened of
    /// one, whether that is: what was opened outlives a disk that is pulled out.
    pub fn present(part: &Path) -> bool {
        let Ok(dev) = std::fs::canonicalize(part) else {
            return false;
        };
        let there = |name: &str| Path::new("/sys/class/block").join(name).exists();
        let name = dev.file_name().unwrap_or_default().to_string_lossy();
        if !there(&name) {
            return false;
        }
        match crate::crypt::part_of(part) {
            Some(_) => under(&name).is_some_and(|of| there(&of)),
            None => true,
        }
    }

    /// The whole disk a partition is on (or the disk itself), also of what was
    /// opened of an encrypted one.
    pub fn whole_disk(device: &Path) -> Option<PathBuf> {
        let dev = std::fs::canonicalize(device).ok()?;
        let name = dev.file_name()?.to_str()?;
        let sys = Path::new("/sys/class/block").join(name);
        if let Some(under) = under(name) {
            return whole_disk(&Path::new("/dev").join(under));
        }
        if !sys.join("partition").exists() {
            return Some(dev);
        }
        let parent = std::fs::canonicalize(&sys)
            .ok()?
            .parent()?
            .file_name()?
            .to_owned();
        Some(Path::new("/dev").join(parent))
    }

    fn blkid(args: &[&str]) -> Result<Option<String>, String> {
        let out = std::process::Command::new("blkid")
            .args(args)
            .stdin(std::process::Stdio::null())
            .output()
            .map_err(|e| format!("cannot run blkid: {e}"))?;
        match out.status.code() {
            Some(0) => Ok(Some(
                String::from_utf8_lossy(&out.stdout).trim().to_string(),
            )),
            Some(2) => Ok(None),
            _ => Err(format!(
                "blkid: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            )),
        }
    }

    /// The device holding the filesystem with UUID `uuid`.
    pub fn find(uuid: &str) -> Result<PathBuf, String> {
        match crate::scan::tagged(&format!("UUID={uuid}")).first() {
            Some(dev) => Ok(crate::crypt::named(dev)),
            None => Err(format!(
                "its disk (filesystem {uuid}) is not found: put it back in"
            )),
        }
    }

    /// The UUID of the filesystem on `dev`, read from the device itself.
    pub fn uuid_of(dev: &Path) -> Result<String, String> {
        let dev = dev.to_string_lossy();
        match blkid(&["-p", "-s", "UUID", "-o", "value", &dev])? {
            Some(uuid) if !uuid.is_empty() => Ok(uuid),
            _ => Err(format!("{dev}: no filesystem UUID found")),
        }
    }

    /// Today (a day number) and the local time, hour and minute.
    pub fn local_day_and_time() -> (i64, (u8, u8)) {
        unsafe extern "C" {
            fn tzset();
        }
        // SAFETY: tzset reads the time zone; localtime_r fills the struct.
        unsafe {
            tzset();
            let now = libc::time(std::ptr::null_mut());
            let mut tm: libc::tm = std::mem::zeroed();
            libc::localtime_r(&now, &mut tm);
            (
                tm.tm_year as i64 * 1000 + tm.tm_yday as i64,
                (tm.tm_hour as u8, tm.tm_min as u8),
            )
        }
    }

    /// How many seconds local time is ahead of UTC at the time `t`.
    pub fn local_offset(t: u64) -> i64 {
        unsafe extern "C" {
            fn tzset();
        }
        let t = libc::time_t::try_from(t).unwrap_or_default();
        // SAFETY: tzset reads the time zone, which can change while this runs;
        // localtime_r fills the struct.
        unsafe {
            tzset();
            let mut tm: libc::tm = std::mem::zeroed();
            libc::localtime_r(&t, &mut tm);
            tm.tm_gmtoff
        }
    }

    /// Takes the lease-break signal off: a lease broken while the mover
    /// holds it is noticed by asking (`F_GETLEASE`), and the signal's
    /// default would end the server.
    pub fn ignore_lease_signal() {
        // SAFETY: setting a signal's disposition to ignore.
        unsafe { libc::signal(libc::SIGIO, libc::SIG_IGN) };
    }

    /// A file found by [`tree`]: its path under the root, its size, and
    /// its (device, inode) if it has other links, else (0, 0).
    pub type TreeFile = (PathBuf, u64, (u64, u64));

    /// Every file and link in the folder tree `root`, as paths relative to
    /// it, files before the folders holding them, plus its folders (deepest
    /// first), not counting `root` itself.
    pub fn tree(root: &Path) -> (Vec<TreeFile>, Vec<PathBuf>) {
        let mut files = Vec::new();
        let mut folders = Vec::new();
        let mut stack = vec![PathBuf::new()];
        while let Some(rel) = stack.pop() {
            // Held open while it is read: not a link's target.
            let Ok(folder) = Folder::open(root, &rel) else {
                continue;
            };
            let Ok(entries) = std::fs::read_dir(folder.at(".")) else {
                continue;
            };
            for e in entries.flatten() {
                let name = e.file_name();
                let path = rel.join(&name);
                let Ok(meta) = std::fs::symlink_metadata(e.path()) else {
                    continue;
                };
                if meta.is_dir() {
                    folders.push(path.clone());
                    stack.push(path);
                } else {
                    use std::os::unix::fs::MetadataExt;
                    let id = if meta.nlink() > 1 {
                        (meta.dev(), meta.ino())
                    } else {
                        (0, 0)
                    };
                    // What it takes on the disk: holes are kept.
                    let size = meta.len().min(meta.blocks().saturating_mul(512));
                    files.push((path, size, id));
                }
            }
        }
        folders.sort_by_key(|f| std::cmp::Reverse(f.components().count()));
        (files, folders)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shares::Allocation;

    #[test]
    fn refusing_removal() {
        let names = |n: &[&str]| n.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let one = holding_files(&names(&["media"]), &[]);
        assert!(one.starts_with("the cache holds files of share media: run the mover"));
        assert!(
            !one.contains("after setting"),
            "media's files move as they are"
        );
        let two = holding_files(&names(&["appdata", "media"]), &names(&["appdata"]));
        assert!(two.contains("files of shares appdata, media"));
        assert!(two.contains("after setting share appdata to `--cache yes`"));
    }

    #[test]
    fn modes() {
        for name in CacheMode::NAMES {
            assert_eq!(CacheMode::parse(name).unwrap().name(), name);
        }
        assert!(CacheMode::parse("always").is_err());
        assert_eq!(CacheMode::Yes.moves(), Some(Direction::ToArray));
        assert_eq!(CacheMode::No.moves(), Some(Direction::ToArray));
        assert_eq!(CacheMode::Prefer.moves(), Some(Direction::ToCache));
        assert_eq!(CacheMode::Only.moves(), None);
        assert!(!CacheMode::Only.writes_to_disks());
        assert!(!CacheMode::No.writes_to_cache());
    }

    #[test]
    fn times() {
        assert_eq!(parse_time("03:40"), Ok((3, 40)));
        assert_eq!(parse_time("3:05"), Ok((3, 5)));
        assert_eq!(parse_time("23:59"), Ok((23, 59)));
        for bad in ["24:00", "12:60", "1230", "12:5", ":30", "ab:cd", ""] {
            assert!(parse_time(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn config_defaults() {
        let c: CacheConfig = serde_json::from_str(r#"{"uuid":"u","filesystem":"xfs"}"#).unwrap();
        assert_eq!(c, CacheConfig::new("u".into(), "xfs".into(), 1 << 40));
        assert_eq!(c.min_free, 2 << 30);
        assert_eq!(
            CacheConfig::new("u".into(), "xfs".into(), 10 << 30).min_free,
            1 << 30,
            "a tenth of a small cache"
        );
        assert_eq!(c.mover_at.as_deref(), Some(DEFAULT_MOVER_AT));
        let off: CacheConfig =
            serde_json::from_str(r#"{"uuid":"u","filesystem":"xfs","mover_at":null}"#).unwrap();
        assert_eq!(off.mover_at, None, "off stays off");
    }

    fn disk(slot: usize, bytes: u64, free: u64, depth: usize) -> Candidate {
        Candidate {
            slot,
            bytes,
            free,
            depth,
        }
    }

    #[test]
    fn choosing_a_disk() {
        let disks = [
            disk(0, 100, 30, 1),
            disk(1, 200, 50, 2),
            disk(2, 100, 40, 1),
        ];
        let choose = |a, keep, min, size| choose_disk(&disks, a, keep, min, size);
        assert_eq!(choose(Allocation::MostFree, false, 0, 10), Some(1));
        assert_eq!(choose(Allocation::FillUp, false, 0, 10), Some(0));
        // Used: 70%, 75%, 60%.
        assert_eq!(choose(Allocation::LeastUsed, false, 0, 10), Some(2));
        // Only disk 2 has the file's folder: kept together, it goes there.
        assert_eq!(choose(Allocation::FillUp, true, 0, 10), Some(1));
        // Room for the file plus the minimum free space.
        assert_eq!(choose(Allocation::FillUp, false, 25, 10), Some(1));
        assert_eq!(choose(Allocation::MostFree, false, 0, 51), None);
        assert_eq!(choose(Allocation::FillUp, true, 30, 20), Some(1));
        assert_eq!(choose(Allocation::FillUp, true, 15, 40), None);
        assert_eq!(choose(Allocation::MostFree, true, 0, 35), Some(1));
        // Kept together, but the disk with the folder is full: the deepest
        // of those with room.
        let full = [disk(0, 100, 80, 1), disk(1, 100, 20, 2)];
        assert_eq!(choose_disk(&full, Allocation::FillUp, true, 0, 30), Some(0));
        // Ties go to the lower disk.
        let even = [disk(0, 100, 50, 0), disk(1, 100, 50, 0)];
        assert_eq!(
            choose_disk(&even, Allocation::MostFree, false, 0, 1),
            Some(0)
        );
        assert_eq!(
            choose_disk(&even, Allocation::LeastUsed, false, 0, 1),
            Some(0)
        );
        assert_eq!(choose_disk(&[], Allocation::MostFree, false, 0, 1), None);
    }

    #[test]
    fn trimmed_once_a_week() {
        let said = "/proc/1/root/mnt/cache (x): 1.5 TiB (1610612736 bytes) trimmed\n";
        assert_eq!(trimmed_bytes(said), Some(1_610_612_736));
        assert_eq!(trimmed_bytes("what"), None);
        let file = std::env::temp_dir().join(format!("paritas-trim-{}", std::process::id()));
        let _ = std::fs::remove_file(&file);
        let t = Trims::new(Some(file.clone()));
        let now = 1_800_000_000;
        assert!(t.due("a", now));
        t.done(Trimmed {
            uuid: "a".into(),
            at: now,
            bytes: 5,
            error: None,
        });
        let t = Trims::new(Some(file.clone()));
        assert_eq!(t.last("a").unwrap().bytes, 5);
        assert!(!t.due("a", now + TRIM_EVERY - 1) && t.due("a", now + TRIM_EVERY));
        assert!(t.due("a", now - TRIM_EVERY), "the clock was ahead");
        assert!(t.due("b", now) && t.last("b").is_none(), "another cache");
        t.done(Trimmed {
            uuid: "a".into(),
            at: now,
            bytes: 0,
            error: Some("no".into()),
        });
        assert!(!t.due("a", now + 86_399) && t.due("a", now + 86_400));
        std::fs::remove_file(&file).unwrap();
    }

    #[test]
    fn mover_runs_once_at_a_time() {
        let m = Mover::default();
        assert!(m.begin("asked", 10));
        assert!(!m.begin("schedule", 11), "one at a time");
        m.update(|r| {
            r.files += 1;
            r.bytes += 5;
            for i in 0..30 {
                r.skip(format!("f{i}: in use"));
            }
        });
        assert!(m.stop());
        let run = m.end(20).unwrap();
        assert!(run.cancelled);
        assert_eq!(run.skipped.len(), MAX_LISTED);
        assert_eq!(run.skipped_count, 30);
        assert_eq!(m.status().last, Some(run.clone()));
        assert!(run.summary().contains("1 file(s) moved"));
        assert!(run.summary().contains("30 left where they were"));
        assert!(m.begin("asked", 30), "a new run is not cancelled");
        assert!(!m.cancelled());
    }
}

#[cfg(all(test, target_os = "linux"))]
mod linux_tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        // A share's folder, at the top of a "disk" of its own.
        let d = std::env::temp_dir().join(format!("paritas-cache-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("share")).unwrap();
        d.join("share")
    }

    /// [`move_one`], tried again for a moment while the file is in use: a test
    /// beside this one that starts a program has this one's files open in it
    /// until the program runs.
    fn move_soon(
        from: &Path,
        to: &Path,
        rel: &Path,
        link_to: Option<&Path>,
        verify: bool,
    ) -> std::io::Result<Moved> {
        for _ in 0..50 {
            match move_one(from, to, rel, link_to, verify, &|| false)? {
                Moved::Skipped(why) if why.ends_with(": in use") => {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
                other => return Ok(other),
            }
        }
        Ok(Moved::Skipped("in use for long".into()))
    }

    #[cfg(target_os = "linux")]
    fn copied(moved: &Moved) -> Option<u64> {
        match moved {
            Moved::Done(w) => Some(w.bytes),
            Moved::Skipped(_) => None,
        }
    }

    /// The same, tried again for a second if the file is in use: a program that
    /// another test starts has all open files for a moment.
    fn move_one(
        from: &Path,
        to: &Path,
        rel: &Path,
        link_to: Option<&Path>,
        verify: bool,
        stop: &dyn Fn() -> bool,
    ) -> std::io::Result<Moved> {
        for _ in 0..20 {
            match super::move_one(from, to, rel, link_to, verify, stop)? {
                Moved::Skipped(why) if why.ends_with("in use") => {
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
                moved => return Ok(moved),
            }
        }
        super::move_one(from, to, rel, link_to, verify, stop)
    }

    #[test]
    fn moving_files() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let from = temp("from");
        let to = temp("to");
        std::fs::create_dir_all(from.join("a/b")).unwrap();
        std::fs::set_permissions(from.join("a"), std::fs::Permissions::from_mode(0o750)).unwrap();
        std::fs::write(from.join("a/b/f.txt"), b"hello").unwrap();
        std::fs::set_permissions(
            from.join("a/b/f.txt"),
            std::fs::Permissions::from_mode(0o640),
        )
        .unwrap();
        std::os::unix::fs::symlink("f.txt", from.join("a/b/link")).unwrap();
        let never = || false;
        let moved = move_one(&from, &to, Path::new("a/b/f.txt"), None, true, &never).unwrap();
        assert_eq!(copied(&moved), Some(5));
        let Moved::Done(went) = moved else {
            unreachable!()
        };
        let st = std::fs::metadata(to.join("a/b/f.txt")).unwrap();
        assert_eq!(
            (went.inode, went.now),
            (st.ino(), (st.ctime(), st.ctime_nsec()))
        );
        assert_eq!(std::fs::read(to.join("a/b/f.txt")).unwrap(), b"hello");
        assert!(!from.join("a/b/f.txt").exists());
        let mode = |p: &Path| std::fs::metadata(p).unwrap().mode() & 0o7777;
        assert_eq!(mode(&to.join("a/b/f.txt")), 0o640);
        assert_eq!(mode(&to.join("a")), 0o750, "folders made as they were");
        assert_eq!(
            copied(&move_one(&from, &to, Path::new("a/b/link"), None, true, &never).unwrap()),
            Some(0)
        );
        assert_eq!(
            std::fs::read_link(to.join("a/b/link")).unwrap(),
            Path::new("f.txt")
        );
        // The same one on both sides, as a power cut leaves it: the move is
        // finished. Not if anything differs, or it is in use.
        let twice = |old: &[u8], new: &[u8], later: u64| {
            let (a, b) = (from.join("a/b/t"), to.join("a/b/t"));
            for (file, text, at) in [(&a, old, 0), (&b, new, later)] {
                std::fs::write(file, text).unwrap();
                std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o640)).unwrap();
                let at = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000 + at);
                let file = std::fs::File::options().write(true).open(file).unwrap();
                file.set_modified(at).unwrap();
            }
            let go = || move_one(&from, &to, Path::new("a/b/t"), None, true, &never).unwrap();
            (a, b, go())
        };
        let (a, b, moved) = twice(b"the same", b"the same", 0);
        assert!(copied(&moved) == Some(0) && !a.exists());
        assert_eq!(std::fs::read(&b).unwrap(), b"the same");
        for (old, new, later) in [(b"one", b"two", 0), (b"one", b"one", 7)] {
            let (a, b, moved) = twice(old, new, later);
            assert!(matches!(&moved, Moved::Skipped(why) if why.contains("already another one")));
            assert_eq!(std::fs::read(&a).unwrap(), old);
            assert_eq!(std::fs::read(&b).unwrap(), new);
            let _ = (std::fs::remove_file(&a), std::fs::remove_file(&b));
        }
        // In use, nothing is known of it: it is not called another one.
        let (a, b, _) = twice(b"one", b"two", 0);
        std::fs::copy(&a, &b).unwrap();
        for file in [&a, &b] {
            let file = std::fs::File::options().write(true).open(file).unwrap();
            file.set_modified(std::time::UNIX_EPOCH).unwrap();
        }
        let go = || move_one(&from, &to, Path::new("a/b/t"), None, true, &never).unwrap();
        let open = std::fs::File::open(&a).unwrap();
        assert!(matches!(go(), Moved::Skipped(why) if why.ends_with("in use")));
        drop(open);
        // A file with two names, of which one is there already: one file, after.
        std::fs::hard_link(&a, from.join("a/b/t2")).unwrap();
        assert!(matches!(go(), Moved::Done(_)));
        let second = Path::new("a/b/t2");
        let moved = move_one(&from, &to, second, Some(&b), true, &never).unwrap();
        assert!(matches!(moved, Moved::Done(_)) && !from.join(second).exists());
        let inode = |p: &Path| std::fs::metadata(p).unwrap().ino();
        assert_eq!(inode(&b), inode(&to.join(second)));
        let _ = (
            std::fs::remove_file(&b),
            std::fs::remove_file(to.join(second)),
        );
        // One already there is not replaced.
        std::fs::write(from.join("a/b/g"), b"new").unwrap();
        std::fs::write(to.join("a/b/g"), b"old").unwrap();
        assert!(matches!(
            move_one(&from, &to, Path::new("a/b/g"), None, true, &never).unwrap(),
            Moved::Skipped(_)
        ));
        assert_eq!(std::fs::read(to.join("a/b/g")).unwrap(), b"old");
        assert_eq!(std::fs::read(from.join("a/b/g")).unwrap(), b"new");
        // Stopped: it stays.
        std::fs::write(from.join("a/h"), b"x").unwrap();
        let stopped = || true;
        assert!(matches!(
            move_one(&from, &to, Path::new("a/h"), None, true, &stopped).unwrap(),
            Moved::Skipped(_)
        ));
        assert!(from.join("a/h").exists() && !to.join("a/h").exists());
        // Copies are made outside the share, and cleared by the next run.
        let disk = to.parent().unwrap();
        assert!(disk.join(TEMP_DIR).is_dir());
        assert!(
            tree(&to)
                .0
                .iter()
                .all(|(p, ..)| !p.to_string_lossy().contains("mover"))
        );
        std::fs::write(disk.join(TEMP_DIR).join("moving"), b"cut short").unwrap();
        clear_temp(disk).unwrap();
        assert!(!disk.join(TEMP_DIR).exists());
        clear_temp(disk).unwrap();
        let (files, folders) = tree(&from);
        let mut names: Vec<_> = files.iter().map(|(p, ..)| p.clone()).collect();
        names.sort();
        assert_eq!(names, [PathBuf::from("a/b/g"), PathBuf::from("a/h")]);
        assert_eq!(folders, [PathBuf::from("a/b"), PathBuf::from("a")]);
        assert_eq!(folder_depth(&to, Path::new("a/b/c")), 2);
        std::fs::remove_dir_all(from.parent().unwrap()).unwrap();
        std::fs::remove_dir_all(to.parent().unwrap()).unwrap();
    }

    #[test]
    fn holes_stay_holes() {
        use std::io::{Seek, SeekFrom, Write};
        use std::os::unix::fs::MetadataExt;
        let from = temp("holes-from").join("s");
        let to = temp("holes-to").join("s");
        std::fs::create_dir_all(&from).unwrap();
        std::fs::create_dir_all(&to).unwrap();
        // 64 MiB, with data at 0 and 40 MiB only, and a hole at the end.
        let mut f = std::fs::File::create(from.join("disk.img")).unwrap();
        f.write_all(&[7; 5000]).unwrap();
        f.seek(SeekFrom::Start(40 << 20)).unwrap();
        f.write_all(&[9; 70_000]).unwrap();
        f.set_len(64 << 20).unwrap();
        f.sync_all().unwrap();
        drop(f);
        let before = std::fs::read(from.join("disk.img")).unwrap();
        let size = tree(&from).0[0].1;
        assert!(size < 1 << 20, "counted as {size}");
        let moved = move_soon(&from, &to, Path::new("disk.img"), None, true).unwrap();
        assert_eq!(copied(&moved), Some(64 << 20));
        assert!(std::fs::read(to.join("disk.img")).unwrap() == before);
        let blocks = std::fs::metadata(to.join("disk.img")).unwrap().blocks();
        assert!(blocks * 512 < 1 << 20, "{blocks} blocks");
        for dir in [&from, &to] {
            std::fs::remove_dir_all(dir.parent().unwrap().parent().unwrap()).unwrap();
        }
    }

    /// A folder that a user of the share puts a link in place of leads
    /// nowhere: nothing is read, written or removed through it.
    #[test]
    fn links_in_place_of_folders_lead_nowhere() {
        let (from, to, outside) = (temp("led-from"), temp("led-to"), temp("led-outside"));
        let rel = Path::new("a/f");
        let never = || false;
        let link = |at: &Path| {
            let _ = std::fs::remove_dir_all(at);
            std::os::unix::fs::symlink(&outside, at).unwrap();
        };
        std::fs::write(outside.join("f"), b"secret").unwrap();
        // In what is moved.
        link(&from.join("a"));
        assert!(move_one(&from, &to, rel, None, true, &never).is_err());
        assert!(make_folders(&from, &to, Path::new("a")).is_err());
        assert!(!to.join("a").exists(), "no folder made for it");
        assert_eq!(tree(&from).0.len(), 1, "the link itself");
        // Where it is moved to.
        std::fs::remove_file(from.join("a")).unwrap();
        std::fs::create_dir(from.join("a")).unwrap();
        std::fs::write(from.join("a/f"), b"mine").unwrap();
        std::fs::remove_file(outside.join("f")).unwrap();
        link(&to.join("a"));
        assert!(move_one(&from, &to, rel, None, true, &never).is_err());
        assert_eq!(folder_depth(&to, Path::new("a")), 0);
        assert!(std::fs::read(from.join("a/f")).unwrap() == b"mine");
        assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 0);
        // What is removed, and paths that lead out.
        std::fs::create_dir(outside.join("empty")).unwrap();
        assert!(remove_folder(&to, Path::new("a/empty")).is_err());
        assert!(outside.join("empty").is_dir());
        assert!(Folder::open(&to, Path::new("../share")).is_err());
        // A folder held open is the same one after its name has gone.
        let held = Folder::open(&from, Path::new("a")).unwrap();
        std::fs::rename(from.join("a"), from.join("b")).unwrap();
        link(&from.join("a"));
        assert!(std::fs::read(held.at("f")).unwrap() == b"mine");
        for dir in [from, to, outside] {
            std::fs::remove_dir_all(dir.parent().unwrap()).unwrap();
        }
    }

    /// The names of one file stay one file, unless the first was changed.
    #[test]
    fn names_of_one_file_stay_together() {
        use std::os::unix::fs::MetadataExt;
        let (from, to) = (temp("names-from"), temp("names-to"));
        std::fs::create_dir(from.join("a")).unwrap();
        std::fs::write(from.join("a/1"), b"data").unwrap();
        std::fs::hard_link(from.join("a/1"), from.join("2")).unwrap();
        std::fs::hard_link(from.join("a/1"), from.join("3")).unwrap();
        let moved = move_soon(&from, &to, Path::new("a/1"), None, true).unwrap();
        assert_eq!(copied(&moved), Some(4));
        let first = to.join("a/1");
        let moved = move_soon(&from, &to, Path::new("2"), Some(&first), true).unwrap();
        assert_eq!(copied(&moved), Some(0));
        let ino = |p: &str| std::fs::metadata(to.join(p)).unwrap().ino();
        assert_eq!(ino("a/1"), ino("2"));
        std::fs::write(&first, b"other data").unwrap();
        let moved = move_soon(&from, &to, Path::new("3"), Some(&first), true).unwrap();
        assert!(matches!(moved, Moved::Skipped(_)), "{moved:?}");
        assert!(from.join("3").exists() && !to.join("3").exists());
        for dir in [from, to] {
            std::fs::remove_dir_all(dir.parent().unwrap()).unwrap();
        }
    }

    /// What `same_data` is for: a copy that is not what was written.
    #[test]
    fn a_bad_copy_is_noticed() {
        let dir = temp("compare");
        std::fs::create_dir_all(&dir).unwrap();
        let mut data = vec![3u8; 9 << 20];
        let file = |name: &str, data: &[u8]| {
            let p = dir.join(name);
            std::fs::write(&p, data).unwrap();
            open(&p, libc::O_RDONLY, 0).unwrap()
        };
        let a = file("a", &data);
        let same = |b| same_data(&a, &b, 9 << 20, &|| false).unwrap();
        assert_eq!(same(file("b", &data)), Some(true));
        assert_eq!(same(file("short", &data[1..])), Some(false));
        data[(8 << 20) + 5] ^= 1;
        assert_eq!(same(file("c", &data)), Some(false));
        // Zeros where there was data, as a hole reads.
        let hole = file("hole", &[]);
        std::fs::File::options()
            .write(true)
            .open(dir.join("hole"))
            .unwrap()
            .set_len(9 << 20)
            .unwrap();
        assert_eq!(same(hole), Some(false));
        let b = open(&dir.join("b"), libc::O_RDONLY, 0).unwrap();
        assert_eq!(same_data(&a, &b, 9 << 20, &|| true).unwrap(), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_file_in_use_stays() {
        let from = temp("busy-from");
        let to = temp("busy-to");
        std::fs::write(from.join("open"), b"data").unwrap();
        let held = std::fs::File::open(from.join("open")).unwrap();
        let moved = move_one(&from, &to, Path::new("open"), None, true, &|| false).unwrap();
        assert!(
            matches!(&moved, Moved::Skipped(why) if why.contains("in use")),
            "{moved:?}"
        );
        assert!(from.join("open").exists() && !to.join("open").exists());
        drop(held);
        assert_eq!(
            copied(&move_one(&from, &to, Path::new("open"), None, true, &|| false).unwrap()),
            Some(4)
        );
        std::fs::remove_dir_all(from.parent().unwrap()).unwrap();
        std::fs::remove_dir_all(to.parent().unwrap()).unwrap();
    }
}

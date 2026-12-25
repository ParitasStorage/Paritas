//! Snapshots of a share: how it was at earlier times.
//!
//! A share's folder on each disk is copied beside it, file by file, into
//! `.snapshots/<share>/<time>` on the same disk, as copies that share
//! their data (reflinks): only what is changed in the share later takes room.
//! A file that is as it was in the snapshot before is not copied again but is
//! the same file there (a hard link). XFS, which data disks have by default,
//! and Btrfs can do this; ext4 cannot.
//!
//! Files are copied one after another: each is whole and of one moment, but
//! two files are not of the same moment. What is being written to is copied as
//! it is then, as after a power cut.
//!
//! Nothing here follows a link. The folders are the users', who may put one in
//! the way at any time; each is opened from the one above it, so that it can
//! lead nowhere else.
//!
//! A snapshot is made under another name and renamed when it is whole, so what
//! a crash leaves is not taken for one.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Mutex;

/// Where they are, on each disk. Not in `.paritas`, which is root's: a share
/// is read with the rights of whoever asks (mergerfs sees to that), who has to
/// be able to pass through.
pub const DIR: &str = ".snapshots";
/// What an unfinished one is called.
pub const UNFINISHED: &str = "unfinished";

/// How a snapshot of the time `t` (Unix seconds) is called: as Samba's
/// `shadow_copy2` finds it, in UTC.
pub fn name_of(t: u64) -> String {
    let (days, rest) = (t / 86_400, t % 86_400);
    let (y, m, d) = civil(days);
    let (hour, minute, second) = (rest / 3600, rest / 60 % 60, rest % 60);
    format!("@GMT-{y:04}.{m:02}.{d:02}-{hour:02}.{minute:02}.{second:02}")
}

/// The time in a snapshot's name.
pub fn time_of(name: &str) -> Option<u64> {
    let rest = name.strip_prefix("@GMT-")?;
    let (date, time) = rest.split_once('-')?;
    let numbers = |s: &str, widths: [usize; 3]| -> Option<[u64; 3]> {
        let mut parts = s.split('.');
        let mut out = [0; 3];
        for (o, w) in out.iter_mut().zip(widths) {
            let p = parts.next()?;
            if p.len() != w || !p.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            *o = p.parse().ok()?;
        }
        parts.next().is_none().then_some(out)
    };
    let [y, m, d] = numbers(date, [4, 2, 2])?;
    let [hour, minute, second] = numbers(time, [2, 2, 2])?;
    let t = days_from(y, m, d)? * 86_400 + hour * 3600 + minute * 60 + second;
    // Only as it is written here: no 31 February.
    (name_of(t) == name).then_some(t)
}

/// The date of a day since 1970 (Howard Hinnant's `civil_from_days`).
fn civil(days: u64) -> (u64, u64, u64) {
    let z = days + 719_468;
    let (era, doe) = (z / 146_097, z % 146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + u64::from(m <= 2);
    (y, m, doy - (153 * mp + 2) / 5 + 1)
}

fn days_from(y: u64, m: u64, d: u64) -> Option<u64> {
    if y < 1970 || !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let y = if m <= 2 { y - 1 } else { y };
    let (era, yoe) = (y / 400, y % 400);
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    (era * 146_097 + doe).checked_sub(719_468)
}

/// How many are kept of which: the newest of each of the last hours, days,
/// weeks and months that have one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Keep {
    /// Every hour, and so many of them.
    pub hourly: u32,
    /// Every day.
    pub daily: u32,
    /// Every week.
    pub weekly: u32,
    /// Every month.
    pub monthly: u32,
}

/// The most of each kind.
pub const MOST: u32 = 200;

impl Keep {
    /// Whether any are made by themselves.
    pub fn any(&self) -> bool {
        self.hourly + self.daily + self.weekly + self.monthly > 0
    }

    /// Checks the numbers, saying what is wrong.
    pub fn check(&self) -> Result<(), String> {
        let all = [self.hourly, self.daily, self.weekly, self.monthly];
        if all.iter().any(|n| *n > MOST) {
            return Err(format!("at most {MOST} snapshots of each kind are kept"));
        }
        Ok(())
    }

    /// The parts of time that each kind keeps one of: an ever higher number.
    fn parts(&self, t: u64) -> [(u32, u64); 4] {
        let day = t / 86_400;
        let (y, m, _) = civil(day);
        [
            (self.hourly, t / 3600),
            (self.daily, day),
            // From Monday: 1970 began on a Thursday.
            (self.weekly, (day + 3) / 7),
            (self.monthly, y * 12 + m),
        ]
    }

    /// Whether one is to be made `now`, the last being of the time `last`:
    /// when a part of time that is kept has begun since.
    pub fn due(&self, last: Option<u64>, now: u64) -> bool {
        let Some(last) = last else {
            return self.any();
        };
        // A clock set back: not again until it is past the last.
        let (then, now) = (self.parts(last), self.parts(now));
        then.iter()
            .zip(now)
            .any(|((n, a), (_, b))| *n > 0 && b > *a)
    }

    /// Which of the snapshots of `times` are kept; the rest can go.
    pub fn kept(&self, times: &[u64]) -> BTreeSet<u64> {
        let mut newest: Vec<u64> = times.to_vec();
        newest.sort_unstable_by(|a, b| b.cmp(a));
        let mut kept = BTreeSet::new();
        for kind in 0..4 {
            let mut parts = BTreeSet::new();
            for &t in &newest {
                let (n, part) = self.parts(t)[kind];
                if parts.len() >= n as usize {
                    break;
                }
                if parts.insert(part) {
                    kept.insert(t);
                }
            }
        }
        kept
    }
}

/// A snapshot of a share, as shown.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotInfo {
    /// When it was taken, in seconds since 1970.
    pub time: u64,
    /// What it was called, if it was made by hand: it stays until it is
    /// removed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Where its files are, read-only.
    pub path: PathBuf,
}

/// A share's snapshots, as answered to a request.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShareSnapshots {
    /// Newest first.
    pub snapshots: Vec<SnapshotInfo>,
    /// Whether one is being taken that was asked for.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub taking: bool,
    /// How the last one asked for went, if it went wrong.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
}

/// Longest name of one made by hand.
const MAX_LABEL: usize = 80;

#[derive(Debug, Default, Serialize, Deserialize)]
struct Labels(BTreeMap<String, BTreeMap<u64, String>>);

#[derive(Debug, Default)]
struct Wanted {
    asked: Option<(String, Option<String>)>,
    problems: BTreeMap<String, String>,
}

/// The names of those made by hand, and what is asked for.
#[derive(Debug, Default)]
pub struct Book {
    file: Option<PathBuf>,
    labels: Mutex<Labels>,
    wanted: Mutex<Wanted>,
}

impl Book {
    /// The names kept in `file` (`None`: nowhere).
    pub fn new(file: Option<PathBuf>) -> Book {
        let labels = file
            .as_deref()
            .and_then(crate::record::load)
            .unwrap_or_default();
        Book {
            file,
            labels: Mutex::new(labels),
            wanted: Mutex::default(),
        }
    }

    /// The names of a share's, by their times.
    pub fn labels(&self, share: &str) -> BTreeMap<u64, String> {
        let labels = self.labels.lock().unwrap();
        labels.0.get(share).cloned().unwrap_or_default()
    }

    /// Names the one of `time`, or forgets its name.
    pub fn label(&self, share: &str, time: u64, label: Option<String>) {
        self.change(|all| {
            let of_it = all.entry(share.into()).or_default();
            match label {
                Some(l) => drop(of_it.insert(time, l)),
                None => drop(of_it.remove(&time)),
            }
        });
    }

    /// The share `name` is called `to` now, or is gone.
    pub fn renamed(&self, name: &str, to: Option<&str>) {
        self.change(|all| {
            if let (Some(of_it), Some(to)) = (all.remove(name), to) {
                all.insert(to.into(), of_it);
            }
        });
    }

    fn change(&self, change: impl FnOnce(&mut BTreeMap<String, BTreeMap<u64, String>>)) {
        let mut labels = self.labels.lock().unwrap();
        let before = serde_json::to_vec(&*labels).expect("serialises");
        change(&mut labels.0);
        labels.0.retain(|_, l| !l.is_empty());
        let text = serde_json::to_vec(&*labels).expect("serialises");
        if let Some(file) = self.file.as_ref().filter(|_| text != before) {
            if let Err(e) = crate::record::save(file, &text) {
                eprintln!("paritasd: {}: {e}", file.display());
            }
        }
    }

    /// Asks for one of `share`, called `label`, to be taken soon.
    pub fn ask(&self, share: &str, label: Option<&str>) -> Result<String, String> {
        let label = label.map(str::trim).unwrap_or_default();
        let label = if label.is_empty() {
            "made by hand"
        } else {
            label
        };
        if label.chars().count() > MAX_LABEL || label.chars().any(char::is_control) {
            return Err(format!(
                "a name has at most {MAX_LABEL} characters, in one line"
            ));
        }
        let mut wanted = self.wanted.lock().unwrap();
        if let Some((share, _)) = &wanted.asked {
            return Err(format!("one of share {share} is being taken: wait for it"));
        }
        wanted.problems.remove(share);
        wanted.asked = Some((share.into(), Some(label.into())));
        Ok(format!("a snapshot of share {share} is being taken"))
    }

    /// The one asked for, if any.
    pub fn asked(&self) -> Option<(String, Option<String>)> {
        self.wanted.lock().unwrap().asked.clone()
    }

    /// Says how the one asked for went.
    pub fn answered(&self, share: &str, done: Result<String, String>) {
        let mut wanted = self.wanted.lock().unwrap();
        wanted.asked = None;
        if let Err(why) = done {
            wanted.problems.insert(share.into(), why);
        }
    }

    /// Whether one of `share` is being taken, and why the last could not be.
    pub fn state(&self, share: &str) -> (bool, Option<String>) {
        let wanted = self.wanted.lock().unwrap();
        let taking = wanted.asked.as_ref().is_some_and(|(s, _)| s == share);
        (taking, wanted.problems.get(share).cloned())
    }
}

/// What a snapshot of a folder took.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Taken {
    /// Files that are new, or were changed, since the one before.
    pub copied: u64,
    /// Files as they were in the one before.
    pub same: u64,
    /// Folders.
    pub folders: u64,
    /// What was left out: sockets, pipes, devices, and what went meanwhile.
    pub left_out: u64,
}

#[cfg(target_os = "linux")]
pub use tree::{Cloner, Go, REFLINK, remove, take};

#[cfg(target_os = "linux")]
mod tree {
    use super::{Taken, UNFINISHED};
    use std::ffi::{CStr, CString, OsStr};
    use std::fs::File;
    use std::io;
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;

    /// Has the second file share the data of the first.
    pub type Cloner = fn(&File, &File) -> io::Result<()>;

    /// Whether to go on: asked at each folder and file.
    pub type Go<'a> = &'a mut dyn FnMut() -> bool;

    /// `FICLONE`: XFS and Btrfs.
    pub const REFLINK: Cloner = |from, to| {
        /// `_IOW(0x94, 9, int)`.
        const FICLONE: libc::Ioctl = 0x4004_9409;
        // SAFETY: two open descriptors, no pointers.
        check(unsafe { libc::ioctl(to.as_raw_fd(), FICLONE, from.as_raw_fd()) }).map(drop)
    };

    fn check(r: libc::c_int) -> io::Result<libc::c_int> {
        if r < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(r)
        }
    }

    fn name(n: &OsStr) -> io::Result<CString> {
        CString::new(n.as_bytes()).map_err(|_| io::ErrorKind::InvalidInput.into())
    }

    /// Opens `name` in `dir`, itself and no link's target.
    fn open_in(dir: &File, name: &CStr, flags: libc::c_int) -> io::Result<File> {
        let flags = flags | libc::O_NOFOLLOW | libc::O_CLOEXEC;
        // SAFETY: a valid C string; the descriptor made is owned by the File.
        let fd = check(unsafe { libc::openat(dir.as_raw_fd(), name.as_ptr(), flags, 0o600) })?;
        // SAFETY: it was just opened, and nobody else has it.
        Ok(unsafe { File::from_raw_fd(fd) })
    }

    fn folder_in(dir: &File, name: &CStr) -> io::Result<File> {
        open_in(dir, name, libc::O_RDONLY | libc::O_DIRECTORY)
    }

    fn stat_in(dir: &File, name: &CStr) -> io::Result<libc::stat> {
        // SAFETY: zeros are a valid stat, which the call fills in.
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        let flags = libc::AT_SYMLINK_NOFOLLOW;
        // SAFETY: valid pointers for the length of the call.
        check(unsafe { libc::fstatat(dir.as_raw_fd(), name.as_ptr(), &mut st, flags) })?;
        Ok(st)
    }

    fn stat_of(f: &File) -> io::Result<libc::stat> {
        // SAFETY: as above.
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        // SAFETY: as above.
        check(unsafe { libc::fstat(f.as_raw_fd(), &mut st) })?;
        Ok(st)
    }

    /// The names in an open folder.
    fn names(dir: &File) -> io::Result<Vec<CString>> {
        std::fs::read_dir(format!("/proc/self/fd/{}", dir.as_raw_fd()))?
            .map(|e| name(&e?.file_name()))
            .collect()
    }

    /// Its extended attributes: Windows' own, and rights beyond the mode.
    fn copy_attributes(from: &File, to: &File) {
        let (from, to) = (from.as_raw_fd(), to.as_raw_fd());
        let mut list = vec![0u8; 64 << 10];
        // SAFETY: a buffer of the length given.
        let n = unsafe { libc::flistxattr(from, list.as_mut_ptr().cast(), list.len()) };
        let mut value = vec![0u8; 64 << 10];
        for key in list[..n.max(0) as usize]
            .split_inclusive(|b| *b == 0)
            .filter_map(|k| CStr::from_bytes_with_nul(k).ok())
        {
            // SAFETY: a C string and a buffer of the length given.
            let n = unsafe {
                libc::fgetxattr(from, key.as_ptr(), value.as_mut_ptr().cast(), value.len())
            };
            if n >= 0 {
                // One the filesystem does not take is left out.
                // SAFETY: as above, of `n` bytes that were filled in.
                unsafe { libc::fsetxattr(to, key.as_ptr(), value.as_ptr().cast(), n as usize, 0) };
            }
        }
    }

    /// Owner, rights, attributes and dates, in the order that keeps each.
    fn like(from: &File, st: &libc::stat, to: &File) -> io::Result<()> {
        // SAFETY: an open descriptor.
        check(unsafe { libc::fchown(to.as_raw_fd(), st.st_uid, st.st_gid) })?;
        copy_attributes(from, to);
        // SAFETY: as above.
        check(unsafe { libc::fchmod(to.as_raw_fd(), st.st_mode & 0o7777) })?;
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
        // SAFETY: two valid times.
        check(unsafe { libc::futimens(to.as_raw_fd(), times.as_ptr()) }).map(drop)
    }

    /// Whether the file is as it was in the snapshot begun at `then`: the
    /// system sets its change time at every change, of contents or rights, so
    /// one of before it says so; the rest guards against a clock set back.
    fn same(now: &libc::stat, before: &libc::stat, then: u64) -> bool {
        (now.st_ctime as u64) + 1 < then
            && now.st_size == before.st_size
            && (now.st_mtime, now.st_mtime_nsec) == (before.st_mtime, before.st_mtime_nsec)
            && (now.st_uid, now.st_gid, now.st_mode)
                == (before.st_uid, before.st_gid, before.st_mode)
    }

    struct Copy<'a> {
        clone: Cloner,
        /// When the snapshot before was begun.
        then: u64,
        go: Go<'a>,
        taken: Taken,
    }

    fn stopped() -> io::Error {
        io::ErrorKind::Interrupted.into()
    }

    /// Gone since its folder was read, or replaced by something else.
    fn gone(e: &io::Error) -> bool {
        matches!(
            e.raw_os_error(),
            Some(libc::ENOENT | libc::ELOOP | libc::ENOTDIR)
        )
    }

    impl Copy<'_> {
        fn folder(&mut self, from: &File, to: &File, before: Option<&File>) -> io::Result<()> {
            for n in names(from)? {
                if !(self.go)() {
                    return Err(stopped());
                }
                match self.one(&n, from, to, before) {
                    Ok(()) => {}
                    Err(e) if gone(&e) => self.taken.left_out += 1,
                    Err(e) => return Err(e),
                }
            }
            self.taken.folders += 1;
            like(from, &stat_of(from)?, to)
        }

        fn one(
            &mut self,
            n: &CStr,
            from: &File,
            to: &File,
            before: Option<&File>,
        ) -> io::Result<()> {
            let st = stat_in(from, n)?;
            match st.st_mode & libc::S_IFMT {
                libc::S_IFDIR => {
                    let inner = folder_in(from, n)?;
                    // Another filesystem mounted there is not the share's.
                    if stat_of(&inner)?.st_dev != stat_of(from)?.st_dev {
                        self.taken.left_out += 1;
                        return Ok(());
                    }
                    // SAFETY: a valid C string.
                    check(unsafe { libc::mkdirat(to.as_raw_fd(), n.as_ptr(), 0o700) })?;
                    let made = folder_in(to, n)?;
                    let was = before.and_then(|b| folder_in(b, n).ok());
                    self.folder(&inner, &made, was.as_ref())
                }
                libc::S_IFREG => self.file(n, from, to, before),
                libc::S_IFLNK => {
                    let mut target = vec![0u8; libc::PATH_MAX as usize + 1];
                    // SAFETY: a buffer of the length given, less room for the end.
                    let len = unsafe {
                        libc::readlinkat(
                            from.as_raw_fd(),
                            n.as_ptr(),
                            target.as_mut_ptr().cast(),
                            target.len() - 1,
                        )
                    };
                    if len < 0 {
                        return Err(io::Error::last_os_error());
                    }
                    let (fd, target) = (to.as_raw_fd(), target.as_ptr().cast());
                    // SAFETY: C strings, the target ended by the zeros after it.
                    check(unsafe { libc::symlinkat(target, fd, n.as_ptr()) })?;
                    let own = libc::AT_SYMLINK_NOFOLLOW;
                    // SAFETY: a valid C string.
                    unsafe { libc::fchownat(fd, n.as_ptr(), st.st_uid, st.st_gid, own) };
                    self.taken.copied += 1;
                    Ok(())
                }
                _ => {
                    self.taken.left_out += 1;
                    Ok(())
                }
            }
        }

        fn file(
            &mut self,
            n: &CStr,
            from: &File,
            to: &File,
            before: Option<&File>,
        ) -> io::Result<()> {
            // Not waiting, should it be a pipe by now.
            let f = open_in(from, n, libc::O_RDONLY | libc::O_NONBLOCK)?;
            let st = stat_of(&f)?;
            if st.st_mode & libc::S_IFMT != libc::S_IFREG {
                self.taken.left_out += 1;
                return Ok(());
            }
            if let Some(b) = before {
                let was = stat_in(b, n);
                if was.is_ok_and(|was| same(&st, &was, self.then)) {
                    let (b, to) = (b.as_raw_fd(), to.as_raw_fd());
                    // SAFETY: valid C strings and descriptors.
                    let linked = unsafe { libc::linkat(b, n.as_ptr(), to, n.as_ptr(), 0) };
                    // One that has as many links as there can be is copied.
                    if linked == 0 {
                        self.taken.same += 1;
                        return Ok(());
                    }
                }
            }
            let made = open_in(to, n, libc::O_RDWR | libc::O_CREAT | libc::O_EXCL)?;
            (self.clone)(&f, &made)?;
            like(&f, &st, &made)?;
            self.taken.copied += 1;
            Ok(())
        }
    }

    /// Makes `name` in the folder `snapshots`, of the folder `share` on the
    /// same disk. `before` is the last one there, with the time it was begun.
    /// What an earlier try left is removed first.
    pub fn take(
        share: &Path,
        snapshots: &Path,
        name: &str,
        before: Option<(&str, u64)>,
        clone: Cloner,
        go: Go,
    ) -> io::Result<Taken> {
        std::fs::create_dir_all(snapshots)?;
        if let Some(all) = snapshots.parent() {
            // To pass through, not to see whose there are.
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(all, std::fs::Permissions::from_mode(0o711))?;
        }
        remove(snapshots, UNFINISHED, go)?;
        let (unfinished, whole) = (snapshots.join(UNFINISHED), snapshots.join(name));
        if whole.exists() {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        std::fs::create_dir(&unfinished)?;
        let from = File::open(share)?;
        // Whoever may look into the share may look into them, and nobody else;
        // Samba goes by this folder's rights too.
        {
            let (st, all) = (stat_of(&from)?, File::open(snapshots)?);
            // SAFETY: an open descriptor.
            check(unsafe { libc::fchown(all.as_raw_fd(), st.st_uid, st.st_gid) })?;
            // SAFETY: as above.
            check(unsafe { libc::fchmod(all.as_raw_fd(), st.st_mode & 0o555 | 0o200) })?;
        }
        let to = File::open(&unfinished)?;
        let was = before.and_then(|(n, _)| File::open(snapshots.join(n)).ok());
        let mut copy = Copy {
            clone,
            then: before.map_or(0, |(_, t)| t),
            go,
            taken: Taken::default(),
        };
        copy.folder(&from, &to, was.as_ref())?;
        // SAFETY: an open descriptor.
        check(unsafe { libc::syncfs(to.as_raw_fd()) })?;
        std::fs::rename(&unfinished, &whole)?;
        File::open(snapshots)?.sync_all()?;
        Ok(copy.taken)
    }

    /// Removes the snapshot `name` in `snapshots`. It is no snapshot any more
    /// from the first moment on: it goes by the name of an unfinished one.
    pub fn remove(snapshots: &Path, called: &str, go: Go) -> io::Result<()> {
        let unfinished = snapshots.join(UNFINISHED);
        if called != UNFINISHED {
            remove(snapshots, UNFINISHED, go)?;
            std::fs::rename(snapshots.join(called), &unfinished)?;
        }
        let top = File::open(snapshots)?;
        match empty(&top, &name(OsStr::new(UNFINISHED))?, go) {
            Err(e) if e.raw_os_error() == Some(libc::ENOENT) => Ok(()),
            done => done,
        }
    }

    fn empty(parent: &File, called: &CStr, go: Go) -> io::Result<()> {
        let dir = folder_in(parent, called)?;
        for n in names(&dir)? {
            if !go() {
                return Err(stopped());
            }
            // SAFETY: a valid C string.
            let gone = check(unsafe { libc::unlinkat(dir.as_raw_fd(), n.as_ptr(), 0) });
            match gone {
                Err(e) if matches!(e.raw_os_error(), Some(libc::EISDIR | libc::EPERM)) => {
                    empty(&dir, &n, go)?;
                }
                done => drop(done?),
            }
        }
        let flags = libc::AT_REMOVEDIR;
        // SAFETY: a valid C string.
        check(unsafe { libc::unlinkat(parent.as_raw_fd(), called.as_ptr(), flags) }).map(drop)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_times() {
        assert_eq!(name_of(1_798_150_871), "@GMT-2026.12.24-22.21.11");
        for t in [0, 951_782_400, 1_798_150_871, 4_107_542_399] {
            assert_eq!(time_of(&name_of(t)), Some(t));
        }
        for bad in [
            "",
            "unfinished",
            "@GMT-2026.02.31-00.00.00",
            "@GMT-2026.12.24-24.00.00",
            "@GMT-2026.12.24",
            "@GMT-2026.12.24-22.21.11.1",
            "@GMT-+026.12.24-22.21.11",
            "@GMT-1969.12.24-22.21.11",
        ] {
            assert_eq!(time_of(bad), None, "{bad}");
        }
    }

    #[test]
    fn how_many_are_kept() {
        const HOUR: u64 = 3600;
        const DAY: u64 = 24 * HOUR;
        let keep = Keep {
            hourly: 24,
            daily: 7,
            weekly: 4,
            monthly: 0,
        };
        // Taken as they are due, for 100 days, and those not kept removed.
        let start = 1_798_150_871;
        let mut there: Vec<u64> = Vec::new();
        for i in 0..100 * 24 * 4 {
            let now = start + i * 900;
            if keep.due(there.last().copied(), now) {
                there.push(now);
                let kept = keep.kept(&there);
                assert!(kept.contains(&now), "the newest always is");
                there.retain(|t| kept.contains(t));
            }
        }
        let now = *there.last().unwrap();
        let since = |d: u64| there.iter().filter(|t| **t + d > now).count();
        assert_eq!(since(DAY), 24);
        // Those of a day or a week can be the same one.
        assert!((29..=35).contains(&there.len()), "{}", there.len());
        // The last of this week and of the three before it.
        assert!((14 * DAY..=21 * DAY).contains(&(now - there[0])));
        // Those of today and yesterday are among the 24.
        assert_eq!(since(7 * DAY), 24 + 5);
        // Never by themselves, if none are wanted.
        assert!(!Keep::default().due(None, now) && Keep::default().kept(&there).is_empty());
        // A clock set back makes none until it is past the last again.
        assert!(!keep.due(Some(now), now - 5 * HOUR) && keep.due(Some(now), now + HOUR));
        assert!(
            Keep {
                hourly: 999,
                ..keep
            }
            .check()
            .is_err()
        );
        let monthly = Keep {
            monthly: 3,
            ..Keep::default()
        };
        assert!(!monthly.due(Some(1_798_150_871), 1_798_150_871 + 6 * DAY));
        assert!(monthly.due(Some(1_798_150_871), 1_798_150_871 + 9 * DAY));
    }

    #[test]
    fn names_of_those_made_by_hand() {
        let file = std::env::temp_dir().join(format!("paritas-snaps-{}.json", std::process::id()));
        let _ = std::fs::remove_file(&file);
        let b = Book::new(Some(file.clone()));
        b.label("media", 7, Some("Before the move".into()));
        b.label("media", 9, Some("x".into()));
        b.label("media", 9, None);
        let b = Book::new(Some(file.clone()));
        assert_eq!(b.labels("media").len(), 1);
        b.renamed("media", Some("films"));
        assert!(b.labels("media").is_empty() && b.labels("films")[&7] == "Before the move");
        b.renamed("films", None);
        assert!(b.labels("films").is_empty());
        // Asked for one at a time, and told how it went.
        assert!(b.ask("media", Some("a\nb")).is_err());
        b.ask("media", None).unwrap();
        assert!(b.ask("docs", None).is_err() && b.state("media") == (true, None));
        assert_eq!(b.asked().unwrap().1.as_deref(), Some("made by hand"));
        b.answered("media", Err("no".into()));
        assert_eq!(b.state("media"), (false, Some("no".into())));
        b.ask("media", Some(" y ")).unwrap();
        assert_eq!(b.state("media"), (true, None));
        std::fs::remove_file(&file).unwrap();
    }

    #[cfg(target_os = "linux")]
    mod on_a_disk {
        use super::super::*;
        use std::fs;
        use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
        use std::path::{Path, PathBuf};

        /// The tests' disks cannot share data: a copy does as well.
        const COPY: Cloner = |mut from, mut to| std::io::copy(&mut from, &mut to).map(drop);

        struct Place(PathBuf);
        impl Drop for Place {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }

        fn place(called: &str) -> (Place, PathBuf, PathBuf) {
            let id = std::process::id();
            let top = std::env::temp_dir().join(format!("paritas-snap-{called}-{id}"));
            let _ = fs::remove_dir_all(&top);
            let (share, snaps) = (top.join("media"), top.join(".snapshots/media"));
            fs::create_dir_all(share.join("a/b")).unwrap();
            (Place(top), share, snaps)
        }

        fn past(p: &Path) -> std::time::SystemTime {
            fs::metadata(p).unwrap().modified().unwrap()
        }

        #[test]
        fn a_share_as_it_was() {
            let (_top, share, snaps) = place("take");
            fs::write(share.join("a/one"), "1").unwrap();
            fs::write(share.join("a/b/two"), "2").unwrap();
            fs::set_permissions(share.join("a/one"), fs::Permissions::from_mode(0o640)).unwrap();
            fs::set_permissions(share.join("a/b"), fs::Permissions::from_mode(0o2750)).unwrap();
            symlink("/etc/passwd", share.join("a/link")).unwrap();
            let fifo = std::ffi::CString::new(share.join("pipe").to_str().unwrap()).unwrap();
            // SAFETY: a valid C string.
            assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
            // What a crash left.
            fs::create_dir_all(snaps.join("unfinished/x")).unwrap();
            fs::write(snaps.join("unfinished/x/y"), "").unwrap();
            let t1 = share.metadata().unwrap().ctime() as u64 + 10;
            let first = name_of(t1);
            let done = take(&share, &snaps, &first, None, COPY, &mut || true).unwrap();
            assert_eq!(
                (done.copied, done.same, done.folders, done.left_out),
                (3, 0, 3, 1)
            );
            let one = snaps.join(&first);
            assert_eq!(fs::read_to_string(one.join("a/b/two")).unwrap(), "2");
            assert_eq!(
                fs::metadata(one.join("a/one")).unwrap().mode() & 0o7777,
                0o640
            );
            assert_eq!(
                fs::metadata(one.join("a/b")).unwrap().mode() & 0o7777,
                0o2750
            );
            assert_eq!(past(&one.join("a/one")), past(&share.join("a/one")));
            assert_eq!(past(&one.join("a/b")), past(&share.join("a/b")));
            assert_eq!(
                fs::read_link(one.join("a/link")).unwrap(),
                Path::new("/etc/passwd")
            );
            assert!(!one.join("pipe").exists() && !snaps.join("unfinished").exists());

            // Those who may look into the share, and only to look.
            fs::set_permissions(&share, fs::Permissions::from_mode(0o2770)).unwrap();

            // The same file where it did not change since; one that did is its own.
            let before = Some((first.as_str(), t1));
            let ino = |p: PathBuf| fs::metadata(p).unwrap().ino();
            let second = name_of(t1 + 3600);
            let done = take(&share, &snaps, &second, before, COPY, &mut || true).unwrap();
            assert_eq!((done.copied, done.same), (1, 2), "the link is made anew");
            assert_eq!(fs::metadata(&snaps).unwrap().mode() & 0o7777, 0o750);
            let above = fs::metadata(snaps.parent().unwrap()).unwrap();
            assert_eq!(above.mode() & 0o7777, 0o711);
            assert_eq!(
                ino(one.join("a/one")),
                ino(snaps.join(&second).join("a/one"))
            );
            // Written to with its size and date put back: its change time tells.
            let when = past(&share.join("a/one"));
            fs::write(share.join("a/one"), "X").unwrap();
            let f = fs::File::options()
                .write(true)
                .open(share.join("a/one"))
                .unwrap();
            f.set_modified(when).unwrap();
            fs::remove_file(share.join("a/b/two")).unwrap();
            // As if the one before had been begun before that.
            let third = name_of(t1 + 7200);
            let before = Some((second.as_str(), t1 - 3600));
            take(&share, &snaps, &third, before, COPY, &mut || true).unwrap();
            let at = |n: &str, f: &str| fs::read_to_string(snaps.join(n).join(f)).ok();
            assert_eq!(at(&third, "a/one").as_deref(), Some("X"));
            assert_eq!(at(&third, "a/b/two"), None);
            assert_eq!(at(&second, "a/one").as_deref(), Some("1"));
            assert_eq!(at(&second, "a/b/two").as_deref(), Some("2"));

            // Twice at the same time is refused, and removing one leaves the others.
            assert!(take(&share, &snaps, &third, None, COPY, &mut || true).is_err());
            remove(&snaps, &first, &mut || true).unwrap();
            assert!(!snaps.join(&first).exists());
            assert_eq!(at(&second, "a/one").as_deref(), Some("1"));
            assert!(remove(&snaps, &first, &mut || true).is_err());
        }

        /// Stopped, or failed, on the way: nothing that looks like a snapshot.
        #[test]
        fn an_unfinished_one_is_none() {
            let (_top, share, snaps) = place("stop");
            for i in 0..9 {
                fs::write(share.join(format!("a/{i}")), "x").unwrap();
            }
            let name = name_of(1_798_150_871);
            let mut left = 5;
            let mut some = || {
                left -= 1;
                left > 0
            };
            let e = take(&share, &snaps, &name, None, COPY, &mut some).unwrap_err();
            assert_eq!(e.kind(), std::io::ErrorKind::Interrupted);
            let no: Cloner = |_, _| Err(std::io::Error::from_raw_os_error(libc::EOPNOTSUPP));
            assert!(take(&share, &snaps, &name, None, no, &mut || true).is_err());
            assert!(!snaps.join(&name).exists());
            take(&share, &snaps, &name, None, COPY, &mut || true).unwrap();
            assert_eq!(
                fs::read_dir(snaps.join(&name).join("a")).unwrap().count(),
                10
            );
            // A removal that was stopped is no snapshot either, and goes on later.
            let mut once = true;
            assert!(remove(&snaps, &name, &mut || std::mem::take(&mut once)).is_err());
            assert!(!snaps.join(&name).exists() && snaps.join("unfinished").exists());
            remove(&snaps, UNFINISHED, &mut || true).unwrap();
            assert!(!snaps.join("unfinished").exists());
        }

        /// A folder that a user replaces with a link leads nowhere.
        #[test]
        fn a_link_is_not_followed() {
            let (top, share, snaps) = place("link");
            let private = top.0.join("private");
            fs::create_dir(&private).unwrap();
            fs::write(private.join("secret"), "s").unwrap();
            symlink(&private, share.join("way")).unwrap();
            symlink(private.join("secret"), share.join("file")).unwrap();
            let name = name_of(1_798_150_871);
            take(&share, &snaps, &name, None, COPY, &mut || true).unwrap();
            let made = snaps.join(&name);
            assert!(made.join("way").symlink_metadata().unwrap().is_symlink());
            assert!(made.join("file").symlink_metadata().unwrap().is_symlink());
            // Removing them does not follow them either.
            remove(&snaps, &name, &mut || true).unwrap();
            assert_eq!(fs::read_to_string(private.join("secret")).unwrap(), "s");
        }
    }
}

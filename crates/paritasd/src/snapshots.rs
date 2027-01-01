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
//! two files are not of the same moment, and one that is moved to another
//! folder meanwhile can be missed. What is being written to is copied as it is
//! then, as after a power cut.
//!
//! Nothing here follows a link. The folders are the users', who may put one in
//! the way at any time; each is opened from the one above it, so that it can
//! lead nowhere else.
//!
//! A snapshot is made in `.snapshots/.new`, and moved to its place when it is
//! whole: what a crash leaves is not taken for one. One that is removed goes
//! to `.snapshots/.gone` at once, and is deleted there, which takes longer.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Mutex;

/// Where they are, on each disk. Not in `.paritas`, which is root's: a share
/// is read with the rights of whoever asks (mergerfs sees to that), who has to
/// be able to pass through.
pub const DIR: &str = ".snapshots";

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

/// How many seconds local time is ahead of UTC at a time: days, weeks and
/// months are those of the server's place.
pub type Zone = fn(u64) -> i64;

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
    fn parts(&self, t: u64, zone: Zone) -> [(u32, u64); 4] {
        let t = t.saturating_add_signed(zone(t));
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
    pub fn due(&self, last: Option<u64>, now: u64, zone: Zone) -> bool {
        let Some(last) = last else {
            return self.any();
        };
        // A clock set back: not again until it is past the last.
        let (then, now) = (self.parts(last, zone), self.parts(now, zone));
        then.iter()
            .zip(now)
            .any(|((n, a), (_, b))| *n > 0 && b > *a)
    }

    /// Which of the snapshots of `times` are kept; the rest can go.
    pub fn kept(&self, times: &[u64], zone: Zone) -> BTreeSet<u64> {
        let mut newest: Vec<u64> = times.to_vec();
        newest.sort_unstable_by(|a, b| b.cmp(a));
        let mut kept = BTreeSet::new();
        for kind in 0..4 {
            let mut parts = BTreeSet::new();
            for &t in &newest {
                let (n, part) = self.parts(t, zone)[kind];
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
    /// Folders left out as they are deeper than any are followed.
    pub too_deep: u64,
}

#[cfg(target_os = "linux")]
pub(crate) use tree::GONE;
#[cfg(target_os = "linux")]
pub use tree::{
    Cloner, DEEPEST, Go, Moves, REFLINK, called_by_hand, discard, folder_for, follow, name_by_hand,
    renamed, sweep, take, unchanged_since,
};

#[cfg(target_os = "linux")]
mod tree {
    use super::{DIR, Taken, time_of};
    use std::collections::BTreeMap;
    use std::ffi::{CStr, CString, OsStr};
    use std::fs::File;
    use std::fs::Permissions;
    use std::io;
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};

    /// Has the second file share the data of the first.
    pub type Cloner = fn(&File, &File) -> io::Result<()>;

    /// Whether to go on: asked at each folder and file.
    pub type Go<'a> = &'a mut dyn FnMut() -> bool;

    /// Where one is while it is made, and where what is removed is until it
    /// is deleted: in [`DIR`], and only for root.
    const NEW: &str = ".new";
    pub(crate) const GONE: &str = ".gone";

    /// Folders in more folders than this are left out. Each level takes open
    /// files and memory, and whoever may write to a share decides how many
    /// there are.
    pub const DEEPEST: usize = 256;

    /// The attribute with which a snapshot's folder says which of the share's
    /// it was made of, by its inode. Folders can change places: then what has
    /// the same name in them, and perhaps the same date, is another file.
    const MADE_OF: &CStr = if cfg!(test) {
        c"user.paritas.folder"
    } else {
        c"trusted.paritas.folder"
    };

    /// The attribute with what one made by hand is called, on its folder on each
    /// disk: it goes where the disks go.
    const CALLED: &CStr = if cfg!(test) {
        c"user.paritas.snapshot"
    } else {
        c"trusted.paritas.snapshot"
    };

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
            .filter(|k| *k != MADE_OF)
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
        set_times(to, &times_of(st))
    }

    fn note(on: &File, key: &CStr, text: &str) -> io::Result<()> {
        let (at, len) = (text.as_ptr().cast(), text.len());
        // SAFETY: a C string and a buffer of the length given.
        check(unsafe { libc::fsetxattr(on.as_raw_fd(), key.as_ptr(), at, len, 0) }).map(drop)
    }

    fn noted(on: &File, key: &CStr) -> Option<String> {
        let mut text = vec![0u8; 1024];
        let (at, len) = (text.as_mut_ptr().cast(), text.len());
        // SAFETY: as above.
        let n = unsafe { libc::fgetxattr(on.as_raw_fd(), key.as_ptr(), at, len) };
        text.truncate(usize::try_from(n).ok()?);
        String::from_utf8(text).ok()
    }

    fn made_of(folder: &File) -> Option<u64> {
        noted(folder, MADE_OF)?.parse().ok()
    }

    /// Notes on the disk mounted at `top` that the snapshot `called` of `share`
    /// was made by hand, and what as.
    pub fn name_by_hand(top: &Path, share: &str, called: &str, label: &str) -> io::Result<()> {
        note(
            &File::open(top.join(DIR).join(share).join(called))?,
            CALLED,
            label,
        )
    }

    /// What it was made as, if it was made by hand.
    pub fn called_by_hand(top: &Path, share: &str, called: &str) -> Option<String> {
        noted(
            &File::open(top.join(DIR).join(share).join(called)).ok()?,
            CALLED,
        )
    }

    /// Whether it was last changed before `then`: the system sets its change
    /// time at every change, of contents, name or rights.
    fn older(st: &libc::stat, then: u64) -> bool {
        (st.st_ctime as u64) + 1 < then
    }

    /// Whether the file is as it was in the snapshot begun at `then`. What
    /// is looked at beside its change time guards against a clock set back.
    fn same(now: &libc::stat, before: &libc::stat, then: u64) -> bool {
        older(now, then)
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

    /// The share's recycle bin, at its top, which is no part of it: what is in
    /// there is in the snapshots of before it was deleted.
    fn is_bin(n: &CStr) -> bool {
        n.to_bytes() == crate::exports::BIN.as_bytes()
    }

    /// Gone since its folder was read, or replaced by something else.
    fn gone(e: &io::Error) -> bool {
        matches!(
            e.raw_os_error(),
            Some(libc::ENOENT | libc::ELOOP | libc::ENOTDIR)
        )
    }

    impl Copy<'_> {
        fn folder(
            &mut self,
            from: &File,
            to: &File,
            before: Option<&File>,
            depth: usize,
        ) -> io::Result<()> {
            let inode = stat_of(from)?.st_ino;
            let before = before.filter(|b| made_of(b) == Some(inode));
            for n in names(from)? {
                if !(self.go)() {
                    return Err(stopped());
                }
                if depth == 0 && is_bin(&n) {
                    continue;
                }
                match self.one(&n, from, to, before, depth) {
                    Ok(()) => {}
                    Err(e) if gone(&e) => self.taken.left_out += 1,
                    Err(e) => return Err(e),
                }
            }
            self.taken.folders += 1;
            // Without it, what is in it is copied anew the next time.
            let _ = note(to, MADE_OF, &inode.to_string());
            like(from, &stat_of(from)?, to)
        }

        fn one(
            &mut self,
            n: &CStr,
            from: &File,
            to: &File,
            before: Option<&File>,
            depth: usize,
        ) -> io::Result<()> {
            let st = stat_in(from, n)?;
            match st.st_mode & libc::S_IFMT {
                libc::S_IFDIR if depth == DEEPEST => {
                    self.taken.too_deep += 1;
                    Ok(())
                }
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
                    self.folder(&inner, &made, was.as_ref(), depth + 1)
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
                    let times = times_of(&st);
                    // SAFETY: a valid C string, and two times.
                    unsafe { libc::utimensat(fd, n.as_ptr(), times.as_ptr(), own) };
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

    /// The folder of the snapshots on the disk mounted at `top`, with those in
    /// it that are root's.
    fn own_folders(top: &Path) -> io::Result<PathBuf> {
        let all = top.join(DIR);
        let own = [
            // To pass through, not to see whose there are.
            (all.clone(), 0o711),
            (all.join(NEW), 0o700),
            (all.join(GONE), 0o700),
        ];
        for (folder, mode) in own {
            match std::fs::create_dir(&folder) {
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                done => done?,
            }
            std::fs::set_permissions(&folder, Permissions::from_mode(mode))?;
        }
        Ok(all)
    }

    /// Puts `what` in the folder of what is to be deleted, if it is there.
    fn put_away(all: &Path, what: &Path) -> io::Result<()> {
        if what.symlink_metadata().is_err_and(|e| gone(&e)) {
            return Ok(());
        }
        let free = (0..u64::MAX)
            .map(|n| all.join(GONE).join(n.to_string()))
            .find(|p| p.symlink_metadata().is_err());
        std::fs::rename(what, free.ok_or(io::ErrorKind::StorageFull)?)
    }

    /// Makes the snapshot `called` of `share` on the disk mounted at `top`.
    /// `before` is the last one there, with the time it was begun.
    pub fn take(
        top: &Path,
        share: &str,
        called: &str,
        before: Option<(&str, u64)>,
        clone: Cloner,
        go: Go,
    ) -> io::Result<Taken> {
        let all = own_folders(top)?;
        let (of_it, unfinished) = (all.join(share), all.join(NEW).join(share));
        let whole = of_it.join(called);
        if whole.symlink_metadata().is_ok() {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        put_away(&all, &unfinished)?;
        let from = File::open(top.join(share))?;
        std::fs::create_dir(&unfinished)?;
        let to = File::open(&unfinished)?;
        let was = before.and_then(|(n, _)| File::open(of_it.join(n)).ok());
        let mut copy = Copy {
            clone,
            then: before.map_or(0, |(_, t)| t),
            go,
            taken: Taken::default(),
        };
        copy.folder(&from, &to, was.as_ref(), 0)?;
        // SAFETY: an open descriptor.
        check(unsafe { libc::syncfs(to.as_raw_fd()) })?;
        let shown = folder_for(top, share)?;
        std::fs::rename(&unfinished, &whole)?;
        shown.sync_all()?;
        Ok(copy.taken)
    }

    /// Makes the folder of the snapshots of `share` on the disk mounted at `top`,
    /// if it is not there.
    pub fn folder_for(top: &Path, share: &str) -> io::Result<File> {
        let of_it = own_folders(top)?.join(share);
        std::fs::create_dir_all(&of_it)?;
        let shown = File::open(&of_it)?;
        // Whoever may look into the share may look into them, and nobody else;
        // Samba goes by this folder's rights too.
        let st = stat_of(&File::open(top.join(share))?)?;
        // SAFETY: an open descriptor.
        check(unsafe { libc::fchown(shown.as_raw_fd(), st.st_uid, st.st_gid) })?;
        // SAFETY: as above.
        check(unsafe { libc::fchmod(shown.as_raw_fd(), st.st_mode & 0o555 | 0o200) })?;
        Ok(shown)
    }

    /// Removes the snapshot `called` of `share` on the disk mounted at `top`,
    /// or all of them. It is gone at once; [`sweep`] deletes its files. One
    /// that is not there is no error.
    pub fn discard(top: &Path, share: &str, called: Option<&str>) -> io::Result<()> {
        let of_it = top.join(DIR).join(share);
        let what = called.map_or(of_it.clone(), |c| of_it.join(c));
        if what.symlink_metadata().is_err_and(|e| gone(&e)) {
            return Ok(());
        }
        let all = own_folders(top)?;
        put_away(&all, &what)?;
        let from = if called.is_some() { of_it } else { all };
        File::open(from)?.sync_all()
    }

    /// The share `name` is called `to` now: so are its snapshots.
    pub fn renamed(top: &Path, name: &str, to: &str) -> io::Result<()> {
        let all = top.join(DIR);
        if all.join(name).symlink_metadata().is_err_and(|e| gone(&e)) {
            return Ok(());
        }
        // Left by a share that had this name.
        put_away(&own_folders(top)?, &all.join(to))?;
        std::fs::rename(all.join(name), all.join(to))
    }

    /// Deletes the files of what was removed, and of what was not finished.
    /// Not while one is being taken.
    pub fn sweep(top: &Path, go: Go) -> io::Result<()> {
        for of in [NEW, GONE] {
            let dir = match File::open(top.join(DIR).join(of)) {
                Err(e) if gone(&e) => continue,
                opened => opened?,
            };
            for n in names(&dir)? {
                empty(&dir, &n, go)?;
            }
        }
        Ok(())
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

    /// Files of a share that were moved from one disk to others.
    #[derive(Debug, Default)]
    pub struct Moves {
        files: Vec<Move>,
        /// When each was last changed where it is now, by its disk and inode:
        /// when it was put there. Another name of it changes that too.
        now: BTreeMap<(PathBuf, u64), (i64, i64)>,
    }

    #[derive(Debug)]
    struct Move {
        /// Where it is in the share.
        rel: PathBuf,
        /// When it had last been changed on the disk that it was on.
        changed: u64,
        /// Where the disk is mounted that it is on now, and its inode there.
        to: PathBuf,
        inode: u64,
    }

    impl Moves {
        /// One was moved to the disk mounted at `to`.
        pub fn add(&mut self, to: &Path, rel: &Path, changed: u64, inode: u64, now: (i64, i64)) {
            self.now.insert((to.into(), inode), now);
            self.files.push(Move {
                rel: rel.into(),
                changed,
                to: to.into(),
                inode,
            });
        }

        /// How many.
        pub fn len(&self) -> usize {
            self.files.len()
        }

        /// Whether there are none.
        pub fn is_empty(&self) -> bool {
            self.files.is_empty()
        }
    }

    fn times_of(st: &libc::stat) -> [libc::timespec; 2] {
        [
            libc::timespec {
                tv_sec: st.st_atime,
                tv_nsec: st.st_atime_nsec,
            },
            libc::timespec {
                tv_sec: st.st_mtime,
                tv_nsec: st.st_mtime_nsec,
            },
        ]
    }

    fn set_times(f: &File, times: &[libc::timespec; 2]) -> io::Result<()> {
        // SAFETY: two valid times.
        check(unsafe { libc::futimens(f.as_raw_fd(), times.as_ptr()) }).map(drop)
    }

    /// The folder `rel` of a snapshot, if it was made of the one that the
    /// share, open as `live`, has there now, and so those above it.
    fn of_the_same(snapshot: &File, live: &File, rel: &Path) -> Option<File> {
        let (mut there, mut live) = (snapshot.try_clone().ok()?, live.try_clone().ok()?);
        let same = |there: &File, live: &File| {
            stat_of(live).is_ok_and(|st| made_of(there) == Some(st.st_ino))
        };
        for part in rel.components() {
            if !same(&there, &live) {
                return None;
            }
            let n = name(part.as_os_str()).ok()?;
            there = folder_in(&there, &n).ok()?;
            live = folder_in(&live, &n).ok()?;
        }
        same(&there, &live).then_some(there)
    }

    /// A folder of a snapshot that files are added to. All on the way to it
    /// get the dates back that they had when it is dropped.
    struct Adding(Vec<(File, [libc::timespec; 2])>);

    impl Adding {
        /// The folder `rel` in `top`; those that are not there are made like
        /// the ones of `like`.
        fn new(top: File, like_top: &File, rel: &Path) -> io::Result<Adding> {
            let mut way = Adding(vec![(top.try_clone()?, times_of(&stat_of(&top)?))]);
            let mut model = like_top.try_clone()?;
            for part in rel.components() {
                let n = name(part.as_os_str())?;
                model = folder_in(&model, &n)?;
                let next = folder_like(way.last(), &n, &model)?;
                let times = times_of(&stat_of(&next)?);
                way.0.push((next, times));
            }
            Ok(way)
        }

        fn last(&self) -> &File {
            &self.0.last().expect("the first").0
        }
    }

    impl Drop for Adding {
        fn drop(&mut self) {
            for (folder, times) in self.0.iter().rev() {
                let _ = set_times(folder, times);
            }
        }
    }

    /// The folder `n` in `dir`, made like `model` if it is not there.
    fn folder_like(dir: &File, n: &CStr, model: &File) -> io::Result<File> {
        // SAFETY: a valid C string.
        let made = check(unsafe { libc::mkdirat(dir.as_raw_fd(), n.as_ptr(), 0o700) });
        let there = folder_in(dir, n)?;
        match made {
            Ok(_) => like(model, &stat_of(model)?, &there)?,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
        Ok(there)
    }

    /// Files of `share` were moved from the disk mounted at `from`, whose
    /// folders are still there. The snapshots on it that have a file as it was
    /// get it on the disk that it is on now, where it shares its room with the
    /// file, and no longer have it on the first: there its room would not be
    /// free before they go. What it was earlier stays where it is. Returns
    /// how many were moved like that. While no snapshot is taken or removed.
    pub fn follow(
        from: &Path,
        share: &str,
        moves: &mut Moves,
        clone: Cloner,
        go: Go,
    ) -> io::Result<u64> {
        let of_it = from.join(DIR).join(share);
        let mut times: Vec<(u64, CString)> = match File::open(&of_it) {
            Err(e) if gone(&e) => return Ok(0),
            shown => names(&shown?)?,
        }
        .into_iter()
        .filter_map(|n| Some((time_of(n.to_str().ok()?)?, n)))
        .collect();
        times.sort_unstable();
        let shown = File::open(&of_it)?;
        let live = File::open(from.join(share))?;
        // Those of one folder one after another.
        moves
            .files
            .sort_unstable_by(|a, b| (&a.to, &a.rel).cmp(&(&b.to, &b.rel)));
        // Where the copy of a snapshot's file is, which others can have too:
        // the snapshot's number, and the file's.
        let mut placed: BTreeMap<u64, (usize, usize)> = BTreeMap::new();
        let mut done: Vec<(usize, usize)> = Vec::new();
        for (t, (time, called)) in times.iter().enumerate() {
            let top = folder_in(&shown, called)?;
            // The folder worked in, here and there.
            let mut at: Option<(&Path, &Path)> = None;
            let mut there: Option<File> = None;
            let mut here: Option<Adding> = None;
            for (i, m) in moves.files.iter().enumerate() {
                if !go() {
                    return Ok(0);
                }
                let (Some(folder), Some(n)) = (m.rel.parent(), m.rel.file_name()) else {
                    continue;
                };
                if m.changed + 1 >= *time {
                    continue;
                }
                if at != Some((&m.to, folder)) {
                    at = Some((&m.to, folder));
                    (there, here) = (of_the_same(&top, &live, folder), None);
                }
                let Some(there) = &there else { continue };
                let n = name(n)?;
                let Ok(old) = open_in(there, &n, libc::O_RDONLY | libc::O_NONBLOCK) else {
                    continue;
                };
                let st = stat_of(&old)?;
                if here.is_none() {
                    let of_it = own_folders(&m.to)?.join(share);
                    let shelf = match std::fs::create_dir(&of_it) {
                        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => File::open(&of_it)?,
                        made => {
                            made?;
                            let new = File::open(&of_it)?;
                            like(&shown, &stat_of(&shown)?, &new)?;
                            new
                        }
                    };
                    here = Some(Adding::new(
                        folder_like(&shelf, called, &top)?,
                        &top,
                        folder,
                    )?);
                }
                let here = here.as_ref().expect("made above").last();
                let had = placed.get(&st.st_ino).filter(|(_, f)| *f == i);
                let is_there = match had {
                    Some((first, _)) => linked(&m.to, share, &times[*first].1, &m.rel, here),
                    None => placed_like(moves, i, share, &old, &st, here, &n, clone),
                };
                match is_there {
                    Ok(true) => {
                        placed.entry(st.st_ino).or_insert((t, i));
                        done.push((t, i));
                    }
                    Ok(false) => {}
                    // There already: a snapshot has one of the name there too.
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                    Err(e) => return Err(e),
                }
            }
        }
        // On the other disks for certain before they go here.
        let mut to: Vec<&Path> = done.iter().map(|(_, i)| &*moves.files[*i].to).collect();
        to.dedup();
        to.sort_unstable();
        to.dedup();
        for disk in to {
            // SAFETY: an open descriptor.
            check(unsafe { libc::syncfs(File::open(disk)?.as_raw_fd()) })?;
        }
        for (t, i) in &done {
            let (rel, top) = (&moves.files[*i].rel, folder_in(&shown, &times[*t].1)?);
            let (Some(folder), Some(n)) = (rel.parent(), rel.file_name()) else {
                continue;
            };
            let way = Adding::new(top.try_clone()?, &top, folder)?;
            let n = name(n)?;
            // SAFETY: a valid C string.
            check(unsafe { libc::unlinkat(way.last().as_raw_fd(), n.as_ptr(), 0) })?;
        }
        *moves = Moves::default();
        Ok(done.len() as u64)
    }

    /// Has the snapshot folder `here` have the file too that the snapshot
    /// `first` got before.
    fn linked(to: &Path, share: &str, first: &CStr, rel: &Path, here: &File) -> io::Result<bool> {
        let mut folder = folder_in(&File::open(to.join(DIR).join(share))?, first)?;
        for part in rel.parent().unwrap_or(rel).components() {
            folder = folder_in(&folder, &name(part.as_os_str())?)?;
        }
        let n = name(rel.file_name().unwrap_or_default())?;
        let (from, to) = (folder.as_raw_fd(), here.as_raw_fd());
        // SAFETY: valid C strings and descriptors.
        check(unsafe { libc::linkat(from, n.as_ptr(), to, n.as_ptr(), 0) }).map(|_| true)
    }

    /// Makes the file `n` of a snapshot in its folder `here`: `old` on the
    /// other disk, with the data of the file that was moved. Not if that is
    /// not as it was put there any more.
    #[allow(clippy::too_many_arguments)]
    fn placed_like(
        moves: &Moves,
        i: usize,
        share: &str,
        old: &File,
        st: &libc::stat,
        here: &File,
        n: &CStr,
        clone: Cloner,
    ) -> io::Result<bool> {
        let m = &moves.files[i];
        let mut folder = File::open(m.to.join(share))?;
        for part in m.rel.parent().unwrap_or(&m.rel).components() {
            folder = match folder_in(&folder, &name(part.as_os_str())?) {
                Err(e) if gone(&e) => return Ok(false),
                opened => opened?,
            };
        }
        let file = match open_in(&folder, n, libc::O_RDONLY | libc::O_NONBLOCK) {
            Err(e) if gone(&e) => return Ok(false),
            opened => opened?,
        };
        let as_put_there = || -> io::Result<bool> {
            let now = stat_of(&file)?;
            let changed = moves.now.get(&(m.to.clone(), m.inode));
            Ok(now.st_ino == m.inode
                && changed == Some(&(now.st_ctime, now.st_ctime_nsec))
                && now.st_size == st.st_size
                && (now.st_mtime, now.st_mtime_nsec) == (st.st_mtime, st.st_mtime_nsec))
        };
        if !as_put_there()? {
            return Ok(false);
        }
        let made = open_in(here, n, libc::O_RDWR | libc::O_CREAT | libc::O_EXCL)?;
        let done = clone(&file, &made)
            .and_then(|()| like(old, st, &made))
            .and_then(|()| as_put_there());
        if !matches!(done, Ok(true)) {
            // SAFETY: a valid C string.
            unsafe { libc::unlinkat(here.as_raw_fd(), n.as_ptr(), 0) };
        }
        done
    }

    /// Whether nothing of `share`, on the disk mounted at `top`, was changed
    /// since `then`. A file that is written to, renamed or given other rights
    /// says so by its change time, and a folder that something was put in or
    /// taken from by its own.
    pub fn unchanged_since(top: &Path, share: &str, then: u64, go: Go) -> io::Result<bool> {
        fn folder(dir: &File, then: u64, depth: usize, go: Go) -> io::Result<bool> {
            let own = stat_of(dir)?;
            if !older(&own, then) {
                return Ok(false);
            }
            for n in names(dir)? {
                if !go() {
                    return Err(stopped());
                }
                if depth == 0 && is_bin(&n) {
                    continue;
                }
                let st = stat_in(dir, &n)?;
                if !older(&st, then) {
                    return Ok(false);
                }
                if st.st_mode & libc::S_IFMT == libc::S_IFDIR && depth < DEEPEST {
                    let inner = folder_in(dir, &n)?;
                    // Another filesystem mounted there is not the share's.
                    if stat_of(&inner)?.st_dev == own.st_dev
                        && !folder(&inner, then, depth + 1, go)?
                    {
                        return Ok(false);
                    }
                }
            }
            Ok(true)
        }
        match folder(&File::open(top.join(share))?, then, 0, go) {
            Err(e) if gone(&e) => Ok(false),
            done => done,
        }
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
            ".new",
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
        let utc: Zone = |_| 0;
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
            if keep.due(there.last().copied(), now, utc) {
                there.push(now);
                let kept = keep.kept(&there, utc);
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
        let none = Keep::default();
        assert!(!none.due(None, now, utc) && none.kept(&there, utc).is_empty());
        // A clock set back makes none until it is past the last again.
        assert!(!keep.due(Some(now), now - 5 * HOUR, utc) && keep.due(Some(now), now + HOUR, utc));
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
        // The 24th of December, 22:21 in UTC.
        let then = 1_798_150_871;
        assert!(!monthly.due(Some(then), then + 6 * DAY, utc));
        assert!(monthly.due(Some(then), then + 9 * DAY, utc));
        // A day begins at midnight where the server is.
        let daily = Keep {
            daily: 7,
            ..Keep::default()
        };
        let chicago: Zone = |_| -6 * 3600;
        assert!(daily.due(Some(then), then + 2 * HOUR, utc));
        assert!(!daily.due(Some(then), then + 7 * HOUR, chicago));
        assert!(daily.due(Some(then), then + 8 * HOUR, chicago));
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

        fn yes() -> bool {
            true
        }

        fn past(p: &Path) -> std::time::SystemTime {
            fs::metadata(p).unwrap().modified().unwrap()
        }

        /// The files of what was removed, or was not finished, still there.
        fn litter(top: &Path) -> usize {
            [".new", ".gone"]
                .iter()
                .filter_map(|d| fs::read_dir(top.join(DIR).join(d)).ok())
                .map(|d| d.count())
                .sum()
        }

        #[test]
        fn a_share_as_it_was() {
            let (top, share, snaps) = place("take");
            let top = &top.0;
            fs::write(share.join("a/one"), "1").unwrap();
            fs::write(share.join("a/b/two"), "2").unwrap();
            fs::set_permissions(share.join("a/one"), fs::Permissions::from_mode(0o640)).unwrap();
            fs::set_permissions(share.join("a/b"), fs::Permissions::from_mode(0o2750)).unwrap();
            symlink("/etc/passwd", share.join("a/link")).unwrap();
            let link = std::ffi::CString::new(share.join("a/link").to_str().unwrap()).unwrap();
            let then = libc::timespec {
                tv_sec: 1_000_000_000,
                tv_nsec: 5000,
            };
            let own = libc::AT_SYMLINK_NOFOLLOW;
            // SAFETY: a valid C string, and two times.
            unsafe { libc::utimensat(libc::AT_FDCWD, link.as_ptr(), [then, then].as_ptr(), own) };
            let fifo = std::ffi::CString::new(share.join("pipe").to_str().unwrap()).unwrap();
            // SAFETY: a valid C string.
            assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
            let t1 = share.metadata().unwrap().ctime() as u64 + 10;
            let first = name_of(t1);
            let done = take(top, "media", &first, None, COPY, &mut yes).unwrap();
            assert_eq!(
                (done.copied, done.same, done.folders, done.left_out),
                (3, 0, 3, 1)
            );
            let one = snaps.join(&first);
            assert_eq!(fs::read_to_string(one.join("a/b/two")).unwrap(), "2");
            let rights = |p: &Path| fs::metadata(p).unwrap().mode() & 0o7777;
            assert_eq!(rights(&one.join("a/one")), 0o640);
            assert_eq!(rights(&one.join("a/b")), 0o2750);
            assert_eq!(past(&one.join("a/one")), past(&share.join("a/one")));
            assert_eq!(past(&one.join("a/b")), past(&share.join("a/b")));
            assert_eq!(
                fs::read_link(one.join("a/link")).unwrap(),
                Path::new("/etc/passwd")
            );
            let link = |p: &Path| p.join("a/link").symlink_metadata().unwrap();
            assert_eq!(link(&one).mtime(), 1_000_000_000);
            assert_eq!(link(&one).mtime_nsec(), link(&share).mtime_nsec());
            assert!(!one.join("pipe").exists() && litter(top) == 0);
            assert_eq!(called_by_hand(top, "media", &first), None);
            name_by_hand(top, "media", &first, "Before the move").unwrap();
            let called = called_by_hand(top, "media", &first);
            assert_eq!(called.as_deref(), Some("Before the move"));

            // Those who may look into the share, and only to look.
            fs::set_permissions(&share, fs::Permissions::from_mode(0o2770)).unwrap();

            // The same file where it did not change since; one that did is its own.
            let before = Some((first.as_str(), t1));
            let ino = |p: PathBuf| fs::metadata(p).unwrap().ino();
            let second = name_of(t1 + 3600);
            let done = take(top, "media", &second, before, COPY, &mut yes).unwrap();
            assert_eq!((done.copied, done.same), (1, 2), "the link is made anew");
            assert_eq!(rights(&snaps), 0o750);
            assert_eq!(rights(&top.join(DIR)), 0o711);
            assert_eq!(rights(&top.join(".snapshots/.gone")), 0o700);
            assert_eq!(
                ino(one.join("a/one")),
                ino(snaps.join(&second).join("a/one"))
            );
            // Written to with its size and date put back: its change time tells.
            let when = past(&share.join("a/one"));
            fs::write(share.join("a/one"), "X").unwrap();
            dated(&share.join("a/one"), when);
            fs::remove_file(share.join("a/b/two")).unwrap();
            // As if the one before had been begun before that.
            let third = name_of(t1 + 7200);
            let before = Some((second.as_str(), t1 - 3600));
            take(top, "media", &third, before, COPY, &mut yes).unwrap();
            let at = |n: &str, f: &str| fs::read_to_string(snaps.join(n).join(f)).ok();
            assert_eq!(at(&third, "a/one").as_deref(), Some("X"));
            assert_eq!(at(&third, "a/b/two"), None);
            assert_eq!(at(&second, "a/one").as_deref(), Some("1"));
            assert_eq!(at(&second, "a/b/two").as_deref(), Some("2"));

            // Twice at the same time is refused, and removing one leaves the others.
            assert!(take(top, "media", &third, None, COPY, &mut yes).is_err());
            discard(top, "media", Some(&first)).unwrap();
            assert!(!snaps.join(&first).exists() && litter(top) == 1);
            sweep(top, &mut yes).unwrap();
            assert_eq!(litter(top), 0);
            assert_eq!(at(&second, "a/one").as_deref(), Some("1"));
            discard(top, "media", Some(&first)).unwrap();
            // The share has another name, or goes with all of them.
            fs::create_dir_all(top.join(DIR).join("films/old")).unwrap();
            renamed(top, "media", "films").unwrap();
            assert!(!snaps.exists() && top.join(DIR).join("films").join(&second).is_dir());
            assert_eq!(litter(top), 1);
            discard(top, "films", None).unwrap();
            discard(top, "films", None).unwrap();
            renamed(top, "films", "media").unwrap();
            sweep(top, &mut yes).unwrap();
            assert!(!top.join(DIR).join("films").exists() && litter(top) == 0);
        }

        fn dated(f: &Path, when: std::time::SystemTime) {
            fs::File::open(f).unwrap().set_modified(when).unwrap();
        }

        /// Folders that change places have other files of the same names, that
        /// can be of the same size and date.
        #[test]
        fn folders_that_changed_places() {
            let (top, share, snaps) = place("swap");
            let top = &top.0;
            let when = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
            for (folder, version) in [("now", "1.0"), ("next", "1.1")] {
                let deep = share.join(folder).join("app/docs");
                fs::create_dir_all(&deep).unwrap();
                for file in ["app/version", "app/docs/version"] {
                    fs::write(share.join(folder).join(file), version).unwrap();
                    dated(&share.join(folder).join(file), when);
                }
            }
            let t1 = share.metadata().unwrap().ctime() as u64 + 10;
            let (first, second) = (name_of(t1), name_of(t1 + 3600));
            take(top, "media", &first, None, COPY, &mut yes).unwrap();
            fs::rename(share.join("now"), share.join("old")).unwrap();
            fs::rename(share.join("next"), share.join("now")).unwrap();
            let before = Some((first.as_str(), t1));
            let done = take(top, "media", &second, before, COPY, &mut yes).unwrap();
            assert_eq!((done.copied, done.same), (4, 0));
            for file in ["app/version", "app/docs/version"] {
                let at = |n: &str| fs::read_to_string(snaps.join(n).join("now").join(file));
                assert_eq!(at(&first).unwrap(), "1.0");
                assert_eq!(at(&second).unwrap(), "1.1");
            }
        }

        /// Files go from one disk to another, and those of the snapshots with
        /// them.
        #[test]
        fn snapshots_follow_their_files() {
            let (one, share, snaps) = place("from");
            let (two, _, _) = place("to");
            let (from, to) = (&one.0, &two.0);
            fs::remove_dir_all(to.join("media")).unwrap();
            for (f, text) in [
                ("a/kept", "k"),
                ("a/b/kept", "kk"),
                ("a/new", "1"),
                ("top", "t"),
            ] {
                fs::write(share.join(f), text).unwrap();
            }
            let long_ago = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_600_000_000);
            dated(&share.join("top"), long_ago);
            dated(&share.join("a/b"), long_ago);
            let t = share.metadata().unwrap().ctime() as u64 + 10;
            let names: Vec<String> = (0..3).map(|i| name_of(t + i * 3600)).collect();
            take(from, "media", &names[0], None, COPY, &mut yes).unwrap();
            // One was other then, and goes as it is now.
            fs::write(share.join("a/new"), "2").unwrap();
            let before = Some((names[0].as_str(), t - 100));
            take(from, "media", &names[1], before, COPY, &mut yes).unwrap();
            let before = Some((names[1].as_str(), t + 3600));
            take(from, "media", &names[2], before, COPY, &mut yes).unwrap();
            discard(to, "media", None).unwrap();
            // The files are moved, each as the mover does it.
            let mut moves = Moves::default();
            for (f, changed) in [
                ("a/kept", 100),
                ("a/b/kept", 100),
                ("top", 100),
                ("a/new", t + 5),
            ] {
                let (src, dst) = (share.join(f), to.join("media").join(f));
                fs::create_dir_all(dst.parent().unwrap()).unwrap();
                let when = past(&src);
                fs::copy(&src, &dst).unwrap();
                dated(&dst, when);
                fs::remove_file(&src).unwrap();
                let st = fs::metadata(&dst).unwrap();
                let now = (st.ctime(), st.ctime_nsec());
                moves.add(to, Path::new(f), changed, st.ino(), now);
            }
            // One that was written to since stays where it is.
            fs::write(to.join("media/top"), "x").unwrap();
            assert_eq!(
                follow(from, "media", &mut moves, COPY, &mut yes).unwrap(),
                8
            );
            assert!(moves.is_empty());
            let new = to.join(".snapshots/media");
            for (i, n) in names.iter().enumerate() {
                let (old, new) = (snaps.join(n), new.join(n));
                for (f, text) in [("a/kept", "k"), ("a/b/kept", "kk")] {
                    assert!(!old.join(f).exists());
                    assert_eq!(fs::read_to_string(new.join(f)).unwrap(), text);
                }
                // What it was at first stays; what it is went, if it was then.
                assert_eq!(new.join("a/new").exists(), i > 0);
                assert_eq!(old.join("a/new").exists(), i == 0);
                assert!(old.join("top").exists() && !new.join("top").exists());
                assert_eq!(past(&new.join("a/b")), long_ago);
                assert_eq!(past(&old.join("a/b")), long_ago);
            }
            assert_eq!(
                fs::read_to_string(snaps.join(&names[0]).join("a/new")).unwrap(),
                "1"
            );
            // One file in all of them, as it was.
            assert_eq!(
                fs::metadata(new.join(&names[1]).join("a/kept"))
                    .unwrap()
                    .nlink(),
                2
            );
            assert_eq!(
                fs::metadata(new.join(&names[1]).join("a/new"))
                    .unwrap()
                    .nlink(),
                2
            );
        }

        /// A file does not take the place of another one in a snapshot: its
        /// folder was another then.
        #[test]
        fn only_files_of_the_same_folder_follow() {
            let (one, share, snaps) = place("other");
            let (two, _, _) = place("other-to");
            let (from, to) = (&one.0, &two.0);
            let when = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
            for (folder, version) in [("now", "1.0"), ("next", "1.1")] {
                fs::create_dir(share.join(folder)).unwrap();
                fs::write(share.join(folder).join("version"), version).unwrap();
                dated(&share.join(folder).join("version"), when);
            }
            let t = share.metadata().unwrap().ctime() as u64 + 10;
            take(from, "media", &name_of(t), None, COPY, &mut yes).unwrap();
            fs::rename(share.join("now"), share.join("old")).unwrap();
            fs::rename(share.join("next"), share.join("now")).unwrap();
            let dst = to.join("media/now/version");
            fs::create_dir_all(dst.parent().unwrap()).unwrap();
            fs::copy(share.join("now/version"), &dst).unwrap();
            dated(&dst, when);
            let st = fs::metadata(&dst).unwrap();
            let mut moves = Moves::default();
            let now = (st.ctime(), st.ctime_nsec());
            moves.add(to, Path::new("now/version"), 100, st.ino(), now);
            assert_eq!(
                follow(from, "media", &mut moves, COPY, &mut yes).unwrap(),
                0
            );
            let at = snaps.join(name_of(t)).join("now/version");
            assert_eq!(fs::read_to_string(at).unwrap(), "1.0");
        }

        #[test]
        fn whether_anything_changed() {
            let (top, share, _snaps) = place("since");
            let top = &top.0;
            fs::write(share.join("a/b/one"), "1").unwrap();
            symlink("one", share.join("a/b/link")).unwrap();
            let now = share.join("a/b/link").symlink_metadata().unwrap().ctime() as u64;
            let since = |then| unchanged_since(top, "media", then, &mut yes).unwrap();
            assert!(since(now + 10) && !since(now) && !since(0));
            // The recycle bin is no part of it.
            fs::create_dir(share.join(".recycle")).unwrap();
            fs::write(share.join(".recycle/x"), "x").unwrap();
            let t = share.metadata().unwrap().ctime() as u64 + 10;
            let done = take(top, "media", &name_of(t), None, COPY, &mut yes).unwrap();
            assert_eq!((done.copied, done.folders, done.left_out), (2, 3, 0));
            assert!(unchanged_since(top, "media", now + 10, &mut || false).is_err());
            assert!(!unchanged_since(top, "films", now + 10, &mut yes).unwrap_or(false));
        }

        /// Stopped, or failed, on the way: nothing that looks like a snapshot.
        #[test]
        fn an_unfinished_one_is_none() {
            let (top, share, snaps) = place("stop");
            let top = &top.0;
            for i in 0..9 {
                fs::write(share.join(format!("a/{i}")), "x").unwrap();
            }
            let name = name_of(1_798_150_871);
            let mut left = 5;
            let mut some = || {
                left -= 1;
                left > 0
            };
            let e = take(top, "media", &name, None, COPY, &mut some).unwrap_err();
            assert_eq!(e.kind(), std::io::ErrorKind::Interrupted);
            let no: Cloner = |_, _| Err(std::io::Error::from_raw_os_error(libc::EOPNOTSUPP));
            assert!(take(top, "media", &name, None, no, &mut yes).is_err());
            assert!(!snaps.exists() && litter(top) == 2);
            take(top, "media", &name, None, COPY, &mut yes).unwrap();
            assert_eq!(
                fs::read_dir(snaps.join(&name).join("a")).unwrap().count(),
                10
            );
            // One that is removed is none at once, and its files go later.
            discard(top, "media", Some(&name)).unwrap();
            assert!(!snaps.join(&name).exists());
            let mut once = true;
            assert!(sweep(top, &mut || std::mem::take(&mut once)).is_err());
            assert!(litter(top) > 0);
            sweep(top, &mut yes).unwrap();
            assert_eq!(litter(top), 0);
        }

        /// More folders in each other than are followed.
        #[test]
        fn very_deep_folders() {
            let (top, share, snaps) = place("deep");
            let top = &top.0;
            let deep = |n: usize| share.join("a/b").join("d/".repeat(n));
            fs::create_dir_all(deep(DEEPEST - 1)).unwrap();
            let now = share.metadata().unwrap().ctime() as u64;
            let done = take(top, "media", &name_of(now + 10), None, COPY, &mut yes).unwrap();
            assert_eq!((done.folders, done.too_deep), (DEEPEST as u64 + 1, 1));
            assert!(unchanged_since(top, "media", now + 20, &mut yes).unwrap());
            assert!(snaps.join(name_of(now + 10)).join("a/b/d/d").is_dir());
            discard(top, "media", None).unwrap();
            sweep(top, &mut yes).unwrap();
            assert_eq!(litter(top), 0);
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
            take(&top.0, "media", &name, None, COPY, &mut yes).unwrap();
            let made = snaps.join(&name);
            assert!(made.join("way").symlink_metadata().unwrap().is_symlink());
            assert!(made.join("file").symlink_metadata().unwrap().is_symlink());
            // Removing them does not follow them either.
            discard(&top.0, "media", Some(&name)).unwrap();
            sweep(&top.0, &mut yes).unwrap();
            assert_eq!(fs::read_to_string(private.join("secret")).unwrap(), "s");
        }
    }
}

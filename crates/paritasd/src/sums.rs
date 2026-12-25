//! Checksums of the files on the data disks, to find silent damage: a file
//! whose bytes changed though nobody wrote to it.
//!
//! A disk reports what it cannot read, and parity gives that back. What a
//! disk, a cable or bad memory changes without a word nobody notices, until
//! the file is opened. So every so often each disk's files are read, one
//! disk at a time, and compared with their SHA-256 of the time before.
//!
//! What tells damage from a change is the file's *change time* (ctime): the
//! system sets it at every write, whatever the program does with the dates,
//! and nobody else can. A file with the same size, date and change time and
//! other contents was not written to. Its checksum of before is kept, so it
//! is found again each time, until it is put back from a backup or accepted.
//!
//! Each disk has its list on itself, `.paritas/checksums`, in the order of a
//! walk of its folders. A pass walks the disk beside the list of before, and
//! writes the new one as it goes, so it needs little memory however many
//! files there are, and goes on where it was after a restart.

use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::fs::File;
use std::io::{BufRead, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

/// The folder of Paritas's own on each disk, whose files are left out.
const OWN: &str = ".paritas";
const LIST: &str = "checksums";
const NEW: &str = "checksums.new";
/// The first line of a list: another version's is not used.
const HEADER: &str = "paritas checksums 1";
/// A file is read in pieces of this size, with a look in between at whether
/// to go on.
const PIECE: usize = 4 << 20;
/// A file written to this lately is left for the next time.
const FRESH: Duration = Duration::from_secs(120);
/// The most damaged files kept in the state, which is on the USB stick.
const MOST_DAMAGED: usize = 200;
/// The most days between two passes.
pub const MAX_DAYS: u32 = 365;
const DAY: u64 = 86_400;

/// What is known of a file.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Entry {
    /// From the disk's root, with `/` between folders.
    path: Vec<u8>,
    size: u64,
    /// Its date, and its change time, in nanoseconds.
    modified: i128,
    changed: i128,
    sum: String,
}

/// Two paths in the order of a walk that takes each folder's names in turn:
/// by their parts, not by their letters (`a/b` is before `a.b`).
fn order(a: &[u8], b: &[u8]) -> Ordering {
    a.split(|c| *c == b'/').cmp(b.split(|c| *c == b'/'))
}

impl Entry {
    /// `SUM SIZE MODIFIED CHANGED PATH`, one line.
    fn line(&self) -> Vec<u8> {
        let mut out = format!(
            "{} {} {} {} ",
            self.sum, self.size, self.modified, self.changed
        )
        .into_bytes();
        for c in &self.path {
            match c {
                b'\n' => out.extend(b"\\n"),
                b'\\' => out.extend(b"\\\\"),
                c => out.push(*c),
            }
        }
        out.push(b'\n');
        out
    }

    fn parse(line: &[u8]) -> Option<Entry> {
        let mut words = line.strip_suffix(b"\n")?.splitn(5, |c| *c == b' ');
        let mut word = || std::str::from_utf8(words.next()?).ok();
        let sum = word()?.to_string();
        let size = word()?.parse().ok()?;
        let modified = word()?.parse().ok()?;
        let changed = word()?.parse().ok()?;
        if sum.len() != 64 {
            return None;
        }
        let mut path = Vec::new();
        let mut rest = words.next()?.iter();
        while let Some(c) = rest.next() {
            path.push(match c {
                b'\\' => match rest.next()? {
                    b'n' => b'\n',
                    c => *c,
                },
                c => *c,
            });
        }
        (!path.is_empty()).then_some(Entry {
            path,
            size,
            modified,
            changed,
            sum,
        })
    }
}

/// A file's name in a list, and back.
#[cfg(unix)]
fn bytes_of(name: &std::ffi::OsStr) -> Vec<u8> {
    use std::os::unix::ffi::OsStrExt;
    name.as_bytes().to_vec()
}
#[cfg(not(unix))]
fn bytes_of(name: &std::ffi::OsStr) -> Vec<u8> {
    name.to_string_lossy().into_owned().into_bytes()
}
#[cfg(unix)]
fn path_of(root: &Path, path: &[u8]) -> PathBuf {
    use std::os::unix::ffi::OsStrExt;
    root.join(std::ffi::OsStr::from_bytes(path))
}
#[cfg(not(unix))]
fn path_of(root: &Path, path: &[u8]) -> PathBuf {
    root.join(String::from_utf8_lossy(path).as_ref())
}

/// A file's size, date and change time.
pub(crate) fn stamp(m: &std::fs::Metadata) -> (u64, i128, i128) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let ns = |s: i64, n: i64| i128::from(s) * 1_000_000_000 + i128::from(n);
        (
            m.len(),
            ns(m.mtime(), m.mtime_nsec()),
            ns(m.ctime(), m.ctime_nsec()),
        )
    }
    #[cfg(not(unix))]
    {
        let at = m
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_nanos() as i128);
        (m.len(), at, at)
    }
}

/// The files of a disk, in [`order`], skipping links, other filesystems'
/// folders and Paritas's own.
struct Walk {
    /// Each open folder's names left, the next last.
    open: Vec<(Vec<u8>, Vec<Vec<u8>>)>,
    root: PathBuf,
    device: u64,
    /// The folders that could not be read.
    unread: Vec<PathBuf>,
}

impl Walk {
    fn new(root: &Path) -> std::io::Result<Walk> {
        let mut w = Walk {
            open: Vec::new(),
            root: root.to_path_buf(),
            device: device(&std::fs::metadata(root)?),
            unread: Vec::new(),
        };
        w.enter(Vec::new())?;
        Ok(w)
    }

    fn enter(&mut self, folder: Vec<u8>) -> std::io::Result<()> {
        let mut names = Vec::new();
        for e in std::fs::read_dir(path_of(&self.root, &folder))? {
            let name = bytes_of(&e?.file_name());
            let left_out = [OWN, crate::snapshots::DIR]
                .iter()
                .any(|d| name == d.as_bytes());
            if !(folder.is_empty() && left_out) {
                names.push(name);
            }
        }
        names.sort_unstable_by(|a, b| b.cmp(a));
        self.open.push((folder, names));
        Ok(())
    }
}

#[cfg(unix)]
fn device(m: &std::fs::Metadata) -> u64 {
    std::os::unix::fs::MetadataExt::dev(m)
}
#[cfg(not(unix))]
fn device(_: &std::fs::Metadata) -> u64 {
    0
}

impl Iterator for Walk {
    type Item = (Vec<u8>, std::fs::Metadata);

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            let (folder, names) = self.open.last_mut()?;
            let Some(name) = names.pop() else {
                self.open.pop();
                continue;
            };
            let mut path = folder.clone();
            if !path.is_empty() {
                path.push(b'/');
            }
            path.extend(name);
            // Not following links. Gone meanwhile: not a file any more.
            let Ok(m) = std::fs::symlink_metadata(path_of(&self.root, &path)) else {
                continue;
            };
            if m.is_dir() {
                let at = path_of(&self.root, &path);
                if device(&m) == self.device && self.enter(path).is_err() {
                    self.unread.push(at);
                }
            } else if m.is_file() {
                return Some((path, m));
            }
        }
    }
}

/// A list being read, one entry at a time.
struct Listed {
    file: Option<BufReader<File>>,
    next: Option<Entry>,
}

impl Listed {
    fn open(path: &Path) -> Listed {
        let mut file = File::open(path).ok().map(BufReader::new);
        let mut first = String::new();
        let good = file
            .as_mut()
            .is_some_and(|f| f.read_line(&mut first).is_ok() && first.trim_end() == HEADER);
        let mut out = Listed {
            file: file.filter(|_| good),
            next: None,
        };
        out.step();
        out
    }

    fn step(&mut self) {
        let mut line = Vec::new();
        self.next = self.file.as_mut().and_then(|f| {
            loop {
                line.clear();
                // Lines that are damaged themselves are left out: those
                // files count as new.
                if f.read_until(b'\n', &mut line).ok()? == 0 {
                    return None;
                }
                if let Some(e) = Entry::parse(&line) {
                    return Some(e);
                }
            }
        });
    }

    /// The entry of `path`, going past those before it, whose files are
    /// gone. Asked in [`order`].
    fn take(&mut self, path: &[u8]) -> Option<Entry> {
        while let Some(e) = &self.next {
            match order(&e.path, path) {
                Ordering::Less => self.step(),
                Ordering::Equal => {
                    let e = self.next.take();
                    self.step();
                    return e;
                }
                Ordering::Greater => return None,
            }
        }
        None
    }
}

/// What is wrong with a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Wrong {
    /// Its contents are others than before, though nobody wrote to it.
    Changed,
    /// It reads differently from one time to the next.
    Unsteady,
    /// It cannot be read.
    Unreadable,
}

/// A file found damaged.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Damaged {
    /// Where it is: `/mnt/disk2/photos/a.jpg`.
    pub path: String,
    /// What is wrong with it.
    pub wrong: Wrong,
    /// When that was found first, in seconds since 1970.
    pub found: u64,
    /// Whether it is being made anew from parity, or is to be.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mending: bool,
    /// Why it could not be, if that was tried.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub not_mended: Option<String>,
}

/// What the list on the disk at `root` has of the file `rel` there: its size,
/// date and change time, and its checksum.
pub fn known(root: &Path, rel: &Path) -> Option<((u64, i128, i128), String)> {
    let mut path = Vec::new();
    for part in rel.components() {
        if !path.is_empty() {
            path.push(b'/');
        }
        path.extend(bytes_of(part.as_os_str()));
    }
    let e = Listed::open(&root.join(OWN).join(LIST)).take(&path)?;
    Some(((e.size, e.modified, e.changed), e.sum))
}

/// The SHA-256 of `f` as its disk has it, in hex.
pub fn sum_on_disk(f: &mut File) -> std::io::Result<String> {
    from_disk(f);
    f.seek(SeekFrom::Start(0))?;
    let mut sum = ring::digest::Context::new(&ring::digest::SHA256);
    let mut piece = vec![0; PIECE];
    loop {
        match f.read(&mut piece)? {
            0 => break,
            n => sum.update(&piece[..n]),
        }
    }
    let sum = sum.finish();
    Ok(sum.as_ref().iter().map(|b| format!("{b:02x}")).collect())
}

/// What a pass counted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Counts {
    /// Files compared with their checksum, and as they were.
    pub same: u64,
    /// Files that are new, or were written to: their checksum was taken.
    pub new: u64,
    /// Files in use, left for the next time.
    pub skipped: u64,
    /// Bytes read.
    pub bytes: u64,
}

/// Whether a pass goes on: asked between pieces, and may take its time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Go {
    /// Read the next piece.
    On,
    /// End here, to go on later.
    Stop,
}

/// What a pass over a disk reports to.
pub trait Watch {
    /// Asked before each piece.
    fn go(&mut self) -> Go;
    /// `bytes` more were read.
    fn read(&mut self, bytes: u64);
    /// A file was found damaged.
    fn damaged(&mut self, path: &Path, wrong: Wrong);
    /// Whether the user said that `path` is right as it is now.
    fn accepted(&mut self, path: &Path) -> bool;
}

/// How reading a file ended.
enum ReadAs {
    Sum(String),
    /// It was written to meanwhile, or is gone.
    Busy,
    Unreadable,
    Stopped,
}

/// Has what the system keeps of the file in memory dropped, so that it is
/// read from its disk.
fn from_disk(f: &File) {
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd;
        // SAFETY: a descriptor that is open, and no pointers.
        unsafe { libc::posix_fadvise(f.as_raw_fd(), 0, 0, libc::POSIX_FADV_DONTNEED) };
    }
    #[cfg(not(target_os = "linux"))]
    let _ = f;
}

fn sum_of(
    path: &Path,
    was: (u64, i128, i128),
    watch: &mut dyn Watch,
    counts: &mut Counts,
) -> ReadAs {
    let Ok(mut f) = File::open(path) else {
        return match std::fs::symlink_metadata(path) {
            Ok(_) => ReadAs::Unreadable,
            Err(_) => ReadAs::Busy,
        };
    };
    from_disk(&f);
    let mut sum = ring::digest::Context::new(&ring::digest::SHA256);
    let mut piece = vec![0; PIECE];
    loop {
        if watch.go() == Go::Stop {
            return ReadAs::Stopped;
        }
        match f.read(&mut piece) {
            Ok(0) => break,
            Ok(n) => {
                sum.update(&piece[..n]);
                counts.bytes += n as u64;
                watch.read(n as u64);
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => return ReadAs::Unreadable,
        }
    }
    // Not kept in memory, where it would push out what is of use.
    from_disk(&f);
    match f.metadata() {
        Ok(m) if stamp(&m) == was => ReadAs::Sum(
            sum.finish()
                .as_ref()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect(),
        ),
        _ => ReadAs::Busy,
    }
}

/// Goes over the files of the disk mounted at `root`, comparing them with
/// the disk's list and writing a new one; goes on where the last pass was
/// stopped, if it was. A file written to within `fresh` is left out. Returns
/// what it counted, and whether it got to the end.
fn pass(root: &Path, fresh: Duration, watch: &mut dyn Watch) -> Result<(Counts, bool), String> {
    let own = root.join(OWN);
    let (list, new) = (own.join(LIST), own.join(NEW));
    let not = |e: std::io::Error| format!("{}: {e}", new.display());
    std::fs::create_dir_all(&own).map_err(not)?;
    let mut out = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&new)
        .map_err(not)?;
    let last = resume(&mut out).map_err(not)?;
    let mut out = BufWriter::new(out);
    let mut old = Listed::open(&list);
    let mut counts = Counts::default();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as i128);
    let mut walk = Walk::new(root).map_err(|e| format!("{}: {e}", root.display()))?;
    let mut since = 0u32;
    for (path, m) in walk.by_ref() {
        if last
            .as_ref()
            .is_some_and(|l| order(&path, l) != Ordering::Greater)
        {
            continue;
        }
        let was = stamp(&m);
        let before = old.take(&path);
        let at = path_of(root, &path);
        // To disk now and then: a power cut costs little of the pass.
        since += 1;
        if since >= 2000 {
            since = 0;
            out.flush()
                .and_then(|()| out.get_ref().sync_data())
                .map_err(not)?;
        }
        // (One from the future, by a clock that was wrong, is not fresh.)
        if (0..fresh.as_nanos() as i128).contains(&(now - was.2)) {
            counts.skipped += 1;
            // Its entry of before is of no use: its stamp is another.
            continue;
        }
        let same = before
            .as_ref()
            .is_some_and(|b| (b.size, b.modified, b.changed) == was);
        let entry = |sum| Entry {
            path: path.clone(),
            size: was.0,
            modified: was.1,
            changed: was.2,
            sum,
        };
        let keep = match sum_of(&at, was, watch, &mut counts) {
            ReadAs::Stopped => {
                out.flush()
                    .and_then(|()| out.get_ref().sync_data())
                    .map_err(not)?;
                return Ok((counts, false));
            }
            ReadAs::Busy => {
                counts.skipped += 1;
                None
            }
            ReadAs::Unreadable => {
                watch.damaged(&at, Wrong::Unreadable);
                before.filter(|_| same)
            }
            ReadAs::Sum(sum) => match before.filter(|_| same) {
                None => {
                    counts.new += 1;
                    Some(entry(sum))
                }
                Some(b) if b.sum == sum => {
                    counts.same += 1;
                    Some(b)
                }
                Some(b) => {
                    // Read again, from the disk: does it read the same?
                    match sum_of(&at, was, watch, &mut counts) {
                        ReadAs::Stopped => {
                            out.flush().map_err(not)?;
                            return Ok((counts, false));
                        }
                        ReadAs::Sum(again) if again == b.sum => {
                            watch.damaged(&at, Wrong::Unsteady);
                            Some(b)
                        }
                        ReadAs::Sum(again) if again == sum && watch.accepted(&at) => {
                            counts.new += 1;
                            Some(entry(sum))
                        }
                        ReadAs::Sum(again) => {
                            let wrong = if again == sum {
                                Wrong::Changed
                            } else {
                                Wrong::Unsteady
                            };
                            watch.damaged(&at, wrong);
                            Some(b)
                        }
                        ReadAs::Unreadable => {
                            watch.damaged(&at, Wrong::Unreadable);
                            Some(b)
                        }
                        ReadAs::Busy => {
                            counts.skipped += 1;
                            None
                        }
                    }
                }
            },
        };
        if let Some(e) = keep {
            out.write_all(&e.line()).map_err(not)?;
        }
    }
    for folder in &walk.unread {
        watch.damaged(folder, Wrong::Unreadable);
    }
    out.flush()
        .and_then(|()| out.get_ref().sync_all())
        .and_then(|()| std::fs::rename(&new, &list))
        .map_err(not)?;
    Ok((counts, true))
}

/// Where a list left unfinished goes on: cuts off a line written half, and
/// returns the last file in it. Begins it if it is new, or another's.
fn resume(f: &mut File) -> std::io::Result<Option<Vec<u8>>> {
    let end = f.metadata()?.len();
    let mut head = vec![0; (HEADER.len() + 1).min(end as usize)];
    f.read_exact(&mut head)?;
    if head != format!("{HEADER}\n").as_bytes() {
        f.set_len(0)?;
        f.seek(SeekFrom::Start(0))?;
        f.write_all(format!("{HEADER}\n").as_bytes())?;
        return Ok(None);
    }
    // The last whole lines: a path is at most 4096 bytes, each at most two
    // here.
    let from = end.saturating_sub(32 << 10).max(head.len() as u64);
    f.seek(SeekFrom::Start(from))?;
    let mut tail = Vec::new();
    f.read_to_end(&mut tail)?;
    let whole = tail.iter().rposition(|c| *c == b'\n').map_or(0, |p| p + 1);
    f.set_len(from + whole as u64)?;
    f.seek(SeekFrom::End(0))?;
    let lines = &tail[..whole];
    let begins = lines[..whole.saturating_sub(1)]
        .iter()
        .rposition(|c| *c == b'\n')
        .map_or(0, |p| p + 1);
    Ok(Entry::parse(&lines[begins..]).map(|e| e.path))
}

/// A pass over all the disks that is under way.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Running {
    /// When it began, in seconds since 1970.
    pub started: u64,
    /// Whether the schedule began it.
    pub scheduled: bool,
    /// Whether it is paused.
    #[serde(default)]
    pub paused: bool,
    /// The disks done, by number.
    #[serde(default)]
    pub done: Vec<usize>,
    /// The disk it is at.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disk: Option<usize>,
    /// Bytes read, and about how many there are to read.
    pub bytes: u64,
    /// See `bytes`.
    pub total: u64,
    /// What it counted on the disks done.
    #[serde(default)]
    pub counts: Counts,
    /// What it waits for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting: Option<String>,
}

/// A pass that ended.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ended {
    /// When, in seconds since 1970.
    pub at: u64,
    /// What it counted.
    pub counts: Counts,
    /// The files it found damaged.
    pub damaged: u64,
}

/// The checksums, as shown and as kept.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SumsInfo {
    /// The days between two passes; 0 for none.
    #[serde(default)]
    pub every_days: u32,
    /// When the next is due, in seconds since 1970.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_due: Option<u64>,
    /// The pass under way.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub running: Option<Running>,
    /// The last one that ended.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last: Option<Ended>,
    /// The files found damaged and not dealt with.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub damaged: Vec<Damaged>,
    /// Whether there are more than are kept here.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub more_damaged: bool,
    /// Those the user accepted as they are, until the next pass.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub accepted: Vec<String>,
}

/// The checksums, for the server.
#[derive(Debug, Default)]
pub struct Sums {
    file: Option<PathBuf>,
    state: Mutex<SumsInfo>,
}

/// Answers a request about checksums, or gives it back.
pub fn answer(
    sums: &Sums,
    served: bool,
    req: crate::control::Request,
) -> Result<crate::control::Response, Box<crate::control::Request>> {
    use crate::control::{Request, Response};
    Ok(match req {
        Request::Checksums => Response::Checksums(Box::new(sums.info())),
        Request::ChecksumsAct {
            action,
            every_days,
            path,
        } => match sums.act(served, &action, every_days, path.as_deref()) {
            Ok(m) => Response::Done(m),
            Err(e) => Response::Error(e),
        },
        other => return Err(Box::new(other)),
    })
}

impl Sums {
    /// Checksums, with their state in `file` (`None`: nowhere).
    pub fn new(file: Option<PathBuf>) -> Sums {
        let state = file
            .as_deref()
            .and_then(crate::record::load)
            .unwrap_or_default();
        Sums {
            file,
            state: Mutex::new(state),
        }
    }

    /// As they are.
    pub fn info(&self) -> SumsInfo {
        self.state.lock().unwrap().clone()
    }

    /// Changes the state, and keeps it on the stick if `keep`.
    fn change<T>(&self, keep: bool, f: impl FnOnce(&mut SumsInfo) -> T) -> T {
        let mut s = self.state.lock().unwrap();
        let out = f(&mut s);
        if let (true, Some(file)) = (keep, &self.file) {
            let text = serde_json::to_vec(&*s).expect("serialises");
            if let Err(e) = crate::record::save(file, &text) {
                eprintln!("paritasd: {}: {e}", file.display());
            }
        }
        out
    }

    fn act(
        &self,
        served: bool,
        action: &str,
        every_days: Option<u32>,
        path: Option<&str>,
    ) -> Result<String, String> {
        let now = crate::check::now();
        let none = "the files are not being checked";
        self.change(true, |s| match action {
            "start" if s.running.is_some() => Err("the files are being checked already".into()),
            "start" if !served => {
                Err("the array is stopped: start it to have its files checked".into())
            }
            "start" => {
                s.running = Some(Running {
                    started: now,
                    ..Running::default()
                });
                Ok("the files are being checked, one disk at a time".into())
            }
            "pause" | "resume" => {
                let r = s.running.as_mut().ok_or(none)?;
                r.paused = action == "pause";
                r.waiting = None;
                Ok(if r.paused { "paused" } else { "it goes on" }.into())
            }
            "cancel" => {
                s.running.take().ok_or(none)?;
                Ok("cancelled: it goes on from there the next time".into())
            }
            "schedule" => {
                let days = every_days.ok_or("give the days between")?;
                if days > MAX_DAYS || (1..7).contains(&days) {
                    return Err(format!("from 7 to {MAX_DAYS} days, or 0 for never"));
                }
                s.every_days = days;
                let last = s.last.as_ref().map_or(now, |l| l.at);
                s.next_due = (days > 0).then(|| {
                    // The first one the next night, about.
                    if s.last.is_none() {
                        now + DAY
                    } else {
                        last + u64::from(days) * DAY
                    }
                });
                Ok(if days == 0 {
                    "the files are no longer checked on a schedule".into()
                } else {
                    format!("the files are checked every {days} days")
                })
            }
            "accept" => {
                let path = path.ok_or("name the file")?;
                let before = s.damaged.len();
                s.damaged.retain(|d| d.path != path);
                if s.damaged.len() == before {
                    return Err(format!("{path} is not among the damaged files"));
                }
                s.accepted.push(path.into());
                Ok("it is taken as it is now, from the next check on".into())
            }
            "mend" => {
                let path = path.ok_or("name the file")?;
                if !served {
                    return Err("the array is stopped: start it first".into());
                }
                let found = s.damaged.iter_mut().find(|d| d.path == path);
                let d = found.ok_or_else(|| format!("{path} is not among the damaged files"))?;
                d.mending = true;
                d.not_mended = None;
                Ok(
                    "it is being made anew from parity: only if that gives its old contents back, \
                    it is written"
                        .into(),
                )
            }
            _ => Err(format!(
                "unknown action {action:?}: use start, pause, resume, cancel, schedule, accept or \
                 mend"
            )),
        })
    }

    /// The next file to make anew from parity, if one was asked for.
    pub fn to_mend(&self) -> Option<String> {
        let s = self.state.lock().unwrap();
        s.damaged.iter().find(|d| d.mending).map(|d| d.path.clone())
    }

    /// Says how making `path` anew went: with why not, it stays listed.
    pub fn mended(&self, path: &str, why_not: Option<String>) {
        self.change(true, |s| match why_not {
            None => s.damaged.retain(|d| d.path != path),
            Some(why) => {
                for d in s.damaged.iter_mut().filter(|d| d.path == path) {
                    d.mending = false;
                    d.not_mended = Some(why.clone());
                }
            }
        });
    }

    /// Begins a pass if one is due.
    pub fn begin_if_due(&self) {
        let now = crate::check::now();
        let due = {
            let s = self.state.lock().unwrap();
            s.running.is_none() && s.every_days > 0 && s.next_due.is_some_and(|d| d <= now)
        };
        if due {
            self.change(true, |s| {
                s.running = Some(Running {
                    started: now,
                    scheduled: true,
                    ..Running::default()
                });
            });
        }
    }

    /// The next disk of `disks` (by number, with where it is mounted) that
    /// the pass under way has to go over, if there is one and it is not
    /// paused.
    pub fn next(&self, disks: &[(usize, PathBuf)]) -> Option<(usize, PathBuf)> {
        let s = self.state.lock().unwrap();
        let r = s.running.as_ref().filter(|r| !r.paused)?;
        disks.iter().find(|(n, _)| !r.done.contains(n)).cloned()
    }

    /// Whether a pass is under way that is not paused.
    pub fn wanted(&self) -> bool {
        let s = self.state.lock().unwrap();
        s.running.as_ref().is_some_and(|r| !r.paused)
    }

    /// Says what the pass waits for.
    pub fn waiting(&self, why: Option<String>) {
        self.change(false, |s| {
            if let Some(r) = &mut s.running {
                r.waiting = why;
            }
        });
    }

    /// Says about how many bytes there are to read.
    pub fn set_total(&self, total: u64) {
        self.change(false, |s| {
            if let Some(r) = &mut s.running {
                r.total = total;
            }
        });
    }

    /// Goes over the disk `number`, reached at `root` and mounted at
    /// `shown`, `hold` being asked before each piece. Returns the files found damaged, and whether it
    /// got to the end.
    pub fn go_over(
        &self,
        number: usize,
        root: &Path,
        shown: &Path,
        hold: &mut dyn FnMut(u64) -> Go,
    ) -> Result<(Vec<Damaged>, bool), String> {
        let started = self.change(true, |s| {
            s.running.as_mut().map(|r| {
                r.disk = Some(number);
                r.started
            })
        });
        let mut w = Pass {
            sums: self,
            root,
            shown,
            started,
            hold,
            read: 0,
            found: Vec::new(),
        };
        let (counts, whole) = pass(root, FRESH, &mut w)?;
        let found = w.found;
        self.change(true, |s| {
            let at = shown.to_string_lossy().into_owned() + "/";
            if whole {
                // What was damaged on this disk and is not any more.
                s.damaged
                    .retain(|d| !d.path.starts_with(&at) || found.iter().any(|f| f.path == d.path));
                s.accepted.retain(|p| !p.starts_with(&at));
            }
            for f in &found {
                if s.damaged.iter().any(|d| d.path == f.path) {
                    continue;
                }
                if s.damaged.len() < MOST_DAMAGED {
                    s.damaged.push(f.clone());
                } else {
                    s.more_damaged = true;
                }
            }
            if let Some(r) = s.running.as_mut().filter(|r| Some(r.started) == started) {
                r.counts.same += counts.same;
                r.counts.new += counts.new;
                r.counts.skipped += counts.skipped;
                r.counts.bytes += counts.bytes;
                r.disk = None;
                if whole {
                    r.done.push(number);
                }
            }
        });
        Ok((found, whole))
    }

    /// Ends the pass under way, all its disks done.
    pub fn end(&self) -> Option<Ended> {
        let now = crate::check::now();
        self.change(true, |s| {
            let r = s.running.take()?;
            let ended = Ended {
                at: now,
                counts: r.counts,
                damaged: s.damaged.len() as u64,
            };
            s.more_damaged &= !s.damaged.is_empty();
            s.last = Some(ended.clone());
            s.next_due = (s.every_days > 0).then(|| now + u64::from(s.every_days) * DAY);
            Some(ended)
        })
    }

    /// Leaves out the disk `number` in the pass under way: it cannot be
    /// gone over.
    pub fn leave_out(&self, number: usize) {
        self.change(true, |s| {
            if let Some(r) = &mut s.running {
                r.disk = None;
                r.done.push(number);
            }
        });
    }
}

/// A pass over one disk, reporting to the state.
struct Pass<'a> {
    sums: &'a Sums,
    root: &'a Path,
    shown: &'a Path,
    started: Option<u64>,
    hold: &'a mut dyn FnMut(u64) -> Go,
    read: u64,
    found: Vec<Damaged>,
}

impl Pass<'_> {
    /// How people know a file.
    fn shown(&self, path: &Path) -> String {
        let at = path.strip_prefix(self.root).unwrap_or(path);
        self.shown.join(at).to_string_lossy().into_owned()
    }
}

impl Watch for Pass<'_> {
    fn go(&mut self) -> Go {
        // Paused, cancelled, or another one begun.
        let on = {
            let s = self.sums.state.lock().unwrap();
            s.running
                .as_ref()
                .is_some_and(|r| !r.paused && Some(r.started) == self.started)
        };
        if on { (self.hold)(self.read) } else { Go::Stop }
    }

    fn read(&mut self, bytes: u64) {
        self.read += bytes;
        self.sums.change(false, |s| {
            if let Some(r) = &mut s.running {
                r.bytes += bytes;
                r.waiting = None;
            }
        });
    }

    fn damaged(&mut self, path: &Path, wrong: Wrong) {
        self.found.push(Damaged {
            path: self.shown(path),
            wrong,
            found: crate::check::now(),
            mending: false,
            not_mended: None,
        });
    }

    fn accepted(&mut self, path: &Path) -> bool {
        let path = self.shown(path);
        let s = self.sums.state.lock().unwrap();
        s.accepted.contains(&path)
    }
}

/// What is told of files newly found damaged on a disk.
pub fn told(disk: &str, found: &[Damaged], parity: bool) -> (String, String) {
    const NAMED: usize = 8;
    let mut names: Vec<String> = found
        .iter()
        .take(NAMED)
        .map(|d| {
            let how = match d.wrong {
                Wrong::Changed => "",
                Wrong::Unsteady => " (reads differently each time)",
                Wrong::Unreadable => " (cannot be read)",
            };
            format!("{}{how}", d.path)
        })
        .collect();
    if found.len() > NAMED {
        names.push(format!("and {} more", found.len() - NAMED));
    }
    let n = found.len();
    (
        format!(
            "{n} damaged file{} on {disk}",
            if n == 1 { "" } else { "s" }
        ),
        format!(
            "Their contents are not what they were, though nobody wrote to them: {}. {}. Then look \
             for the cause: the disk's health, its cable, and the server's memory.",
            names.join(", "),
            if parity {
                "Have them repaired from parity (Storage › Settings, or paritas checksums mend), \
                 or put them back from a backup"
            } else {
                "Put them back from a backup: there is no parity disk to repair them from"
            }
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_order_of_a_walk() {
        let mut paths = ["a.b", "a/b", "a/b/c", "a", "a b/x", "b", "a/a", "A"];
        paths.sort_by(|x, y| order(x.as_bytes(), y.as_bytes()));
        assert_eq!(
            paths,
            ["A", "a", "a/a", "a/b", "a/b/c", "a b/x", "a.b", "b"]
        );
        let e = Entry {
            path: b"odd\\name\nwith a line \xff".to_vec(),
            size: 5,
            modified: -3,
            changed: 1_700_000_000_123_456_789,
            sum: "ab".repeat(32),
        };
        assert_eq!(Entry::parse(&e.line()), Some(e.clone()));
        assert_eq!(e.line().iter().filter(|c| **c == b'\n').count(), 1);
        assert_eq!(Entry::parse(b"nonsense\n"), None);
        assert_eq!(Entry::parse(&e.line()[..40]), None);
    }

    // Change times, and dates set back, are Unix's.
    #[cfg(unix)]
    mod on_a_disk {
        use super::*;
        use std::os::unix::fs::MetadataExt;

        struct Disk(PathBuf);

        impl Disk {
            fn new(name: &str) -> Disk {
                let at = std::env::temp_dir()
                    .join(format!("paritas-sums-{name}-{}", std::process::id()));
                let _ = std::fs::remove_dir_all(&at);
                std::fs::create_dir_all(at.join(OWN)).unwrap();
                Disk(at)
            }
            fn file(&self, name: &str, text: &str) {
                let at = self.0.join(name);
                std::fs::create_dir_all(at.parent().unwrap()).unwrap();
                std::fs::write(at, text).unwrap();
            }
            fn list(&self) -> Vec<Entry> {
                let mut l = Listed::open(&self.0.join(OWN).join(LIST));
                std::iter::from_fn(|| {
                    let e = l.next.take();
                    l.step();
                    e
                })
                .collect()
            }
            /// Has the list say other checksums for the files in `wrong`, as
            /// if they were damaged since. (A test cannot write to a file and
            /// leave its change time.)
            fn damage(&self, wrong: &[&str]) {
                let mut text = format!("{HEADER}\n").into_bytes();
                for mut e in self.list() {
                    if wrong.iter().any(|w| w.as_bytes() == e.path) {
                        e.sum = "0".repeat(64);
                    }
                    text.extend(e.line());
                }
                std::fs::write(self.0.join(OWN).join(LIST), text).unwrap();
            }
        }

        /// Lets a pass read `left` pieces.
        struct Look {
            left: usize,
            found: Vec<(String, Wrong)>,
            accept: bool,
        }

        impl Watch for Look {
            fn go(&mut self) -> Go {
                if self.left == 0 {
                    return Go::Stop;
                }
                self.left -= 1;
                Go::On
            }
            fn read(&mut self, _: u64) {}
            fn damaged(&mut self, path: &Path, wrong: Wrong) {
                let name = path.file_name().unwrap().to_string_lossy().into_owned();
                self.found.push((name, wrong));
            }
            fn accepted(&mut self, _: &Path) -> bool {
                self.accept
            }
        }

        fn look(d: &Disk, left: usize, accept: bool) -> (Counts, bool, Vec<(String, Wrong)>) {
            let mut l = Look {
                left,
                found: Vec::new(),
                accept,
            };
            let (c, whole) = pass(&d.0, Duration::ZERO, &mut l).unwrap();
            (c, whole, l.found)
        }

        #[test]
        fn damage_is_told_from_change() {
            let d = Disk::new("pass");
            for f in ["a.txt", "photos/b.jpg", "photos/c d.jpg", "z"] {
                d.file(f, f);
            }
            // The first time all are new, the second as they were.
            let (c, whole, found) = look(&d, 100, false);
            assert!(whole && found.is_empty());
            assert_eq!((c.new, c.same, c.bytes), (4, 0, 5 + 12 + 14 + 1));
            let (c, _, _) = look(&d, 100, false);
            assert_eq!((c.new, c.same), (0, 4));
            // The system's clock for files goes on in steps of some
            // milliseconds. (What was written to lately is never recorded,
            // but here it was.)
            std::thread::sleep(Duration::from_millis(50));
            // Written to, also with its date set back; one gone, one new.
            d.file("z", "Z");
            let old = std::fs::metadata(d.0.join("a.txt"))
                .unwrap()
                .modified()
                .unwrap();
            d.file("a.txt", "A.txt");
            let f = File::options().write(true).open(d.0.join("a.txt")).unwrap();
            f.set_modified(old).unwrap();
            drop(f);
            std::fs::remove_file(d.0.join("photos/b.jpg")).unwrap();
            d.file("photos/a.jpg", "new");
            let (c, _, found) = look(&d, 100, false);
            assert!(found.is_empty(), "{found:?}");
            assert_eq!((c.new, c.same), (3, 1));
            // Changed though nobody wrote to it: each time, until accepted.
            d.damage(&["photos/c d.jpg"]);
            for _ in 0..2 {
                let (c, _, found) = look(&d, 100, false);
                assert_eq!(found, [("c d.jpg".to_string(), Wrong::Changed)]);
                assert_eq!((c.new, c.same), (0, 3));
            }
            let (c, _, found) = look(&d, 100, true);
            assert!(found.is_empty() && c.new == 1);
            assert_eq!(look(&d, 100, false).0.same, 4);
            // Left out while it is fresh.
            let mut l = Look {
                left: 100,
                found: Vec::new(),
                accept: false,
            };
            let (c, whole) = pass(&d.0, FRESH, &mut l).unwrap();
            assert!(whole && c.skipped == 4 && d.list().is_empty());
            let _ = std::fs::remove_dir_all(&d.0);
        }

        #[test]
        fn a_pass_stopped_goes_on() {
            let d = Disk::new("stop");
            for f in ["a", "b", "c", "d"] {
                d.file(f, f);
            }
            look(&d, 100, false);
            d.damage(&["b", "d"]);
            // Two looks to a file (its bytes, and that there are no more).
            let (c, whole, found) = look(&d, 7, false);
            assert!(!whole && c.same == 1 && found.len() == 1);
            assert_eq!(d.list().len(), 4, "the list of before stays");
            let (c, whole, found) = look(&d, 100, false);
            assert_eq!(found, [("d".to_string(), Wrong::Changed)]);
            assert!(whole && c.same == 1);
            assert_eq!(d.list().len(), 4);
            assert!(!d.0.join(OWN).join(NEW).exists());
            let _ = std::fs::remove_dir_all(&d.0);
        }

        #[test]
        fn what_is_kept() {
            let d = Disk::new("state");
            d.file("a", "a");
            let file = d.0.join(OWN).join("state.json");
            let sums = Sums::new(Some(file.clone()));
            let act = |a: &str| sums.act(true, a, None, None);
            assert!(
                sums.act(false, "start", None, None)
                    .unwrap_err()
                    .contains("stopped")
            );
            assert!(act("pause").is_err() && act("dance").is_err());
            assert!(sums.act(true, "schedule", Some(3), None).is_err());
            sums.act(true, "schedule", Some(90), None).unwrap();
            assert!(sums.info().next_due.is_some());
            sums.begin_if_due();
            assert!(!sums.wanted());
            act("start").unwrap();
            assert!(act("start").is_err());
            let disks = [(1, d.0.clone()), (2, d.0.clone())];
            assert_eq!(sums.next(&disks).unwrap().0, 1);
            act("pause").unwrap();
            assert_eq!(sums.next(&disks), None);
            act("resume").unwrap();
            let (found, whole) = sums.go_over(1, &d.0, &d.0, &mut |_| Go::On).unwrap();
            assert!(found.is_empty() && whole);
            // Kept over a restart: the first disk is done.
            let sums = Sums::new(Some(file));
            assert_eq!(sums.next(&disks).unwrap().0, 2);
            let gone = Damaged {
                path: format!("{}/a", d.0.display()),
                wrong: Wrong::Changed,
                found: 1,
                mending: false,
                not_mended: None,
            };
            sums.change(true, |s| s.damaged.push(gone.clone()));
            assert!(sums.act(true, "accept", None, Some("/x")).is_err());
            sums.go_over(2, &d.0, &d.0, &mut |_| Go::On).unwrap();
            assert_eq!(sums.next(&disks), None);
            // Not damaged any more: it is not listed.
            let ended = sums.end().unwrap();
            assert_eq!((ended.damaged, ended.counts.skipped), (0, 2));
            assert!(sums.info().running.is_none() && sums.info().next_due.unwrap() > ended.at);
            sums.change(true, |s| s.damaged.push(gone.clone()));
            // To be made anew from parity: tried once, and told why not.
            let mend = |served| sums.act(served, "mend", None, Some(&gone.path));
            assert!(mend(false).is_err() && sums.to_mend().is_none());
            assert!(sums.act(true, "mend", None, Some("/x")).is_err());
            mend(true).unwrap();
            assert_eq!(sums.to_mend().as_deref(), Some(&*gone.path));
            sums.mended(&gone.path, Some("no".into()));
            assert!(sums.to_mend().is_none());
            assert_eq!(sums.info().damaged[0].not_mended.as_deref(), Some("no"));
            mend(true).unwrap();
            assert_eq!(sums.info().damaged[0].not_mended, None);
            sums.mended(&gone.path, None);
            assert!(sums.info().damaged.is_empty());
            // What the list has of a file, and its checksum as it is. (It was
            // too new to be in it until here.)
            assert!(known(&d.0, Path::new("a")).is_none());
            let mut all = Look {
                left: 99,
                found: Vec::new(),
                accept: false,
            };
            pass(&d.0, Duration::ZERO, &mut all).unwrap();
            let (stamped, sum) = known(&d.0, Path::new("a")).unwrap();
            let mut a = File::open(d.0.join("a")).unwrap();
            assert_eq!(stamp(&a.metadata().unwrap()), stamped);
            assert_eq!(sum_on_disk(&mut a).unwrap(), sum);
            assert!(known(&d.0, Path::new("b")).is_none());
            sums.change(true, |s| s.damaged.push(gone.clone()));
            sums.act(true, "accept", None, Some(&gone.path)).unwrap();
            assert!(sums.info().damaged.is_empty() && sums.info().accepted.len() == 1);
            let (title, text) = told("disk 2", &[gone], true);
            assert_eq!(title, "1 damaged file on disk 2");
            assert!(text.contains("/a. Have them repaired"));
            let (_, text) = told("disk 2", &[], false);
            assert!(!text.contains("repaired") && text.contains("from a backup"));
            let _ = std::fs::remove_dir_all(&d.0);
        }

        #[test]
        fn a_list_goes_on_where_it_was() {
            let d = Disk::new("resume");
            let new = d.0.join(OWN).join(NEW);
            let e = |p: &str| Entry {
                path: p.into(),
                size: 1,
                modified: 1,
                changed: 1,
                sum: "c".repeat(64),
            };
            let mut text = format!("{HEADER}\n").into_bytes();
            text.extend(e("a").line());
            text.extend(e("b/c").line());
            let whole = text.len() as u64;
            text.extend(&e("b/d").line()[..70]);
            std::fs::write(&new, &text).unwrap();
            let open = || File::options().read(true).write(true).open(&new).unwrap();
            assert_eq!(resume(&mut open()).unwrap(), Some(b"b/c".to_vec()));
            assert_eq!(new.metadata().unwrap().size(), whole);
            // Another version's, or an empty one, begins anew.
            for other in ["paritas checksums 2\nx\n", ""] {
                std::fs::write(&new, other).unwrap();
                assert_eq!(resume(&mut open()).unwrap(), None);
                assert_eq!(
                    std::fs::read_to_string(&new).unwrap(),
                    format!("{HEADER}\n")
                );
            }
            let _ = std::fs::remove_dir_all(&d.0);
        }

        #[test]
        fn a_walk_is_in_order_and_stays_on_the_disk() {
            let d = Disk::new("walk");
            for f in [
                "b.txt",
                "a/z",
                "a/b/c",
                "a.txt",
                "a b",
                ".paritas/own",
                ".snapshots/x/y",
                "x/.paritas/not",
            ] {
                d.file(f, "x");
            }
            std::os::unix::fs::symlink("/etc", d.0.join("link")).unwrap();
            let paths: Vec<Vec<u8>> = Walk::new(&d.0).unwrap().map(|(p, _)| p).collect();
            assert!(
                paths
                    .windows(2)
                    .all(|w| order(&w[0], &w[1]) == Ordering::Less)
            );
            let names: Vec<_> = paths.iter().map(|p| String::from_utf8_lossy(p)).collect();
            assert_eq!(
                names,
                ["a/b/c", "a/z", "a b", "a.txt", "b.txt", "x/.paritas/not"]
            );
            // The list finds each as it goes, and those gone in between.
            look(&d, 100, false);
            std::fs::remove_file(d.0.join("a b")).unwrap();
            let mut l = Listed::open(&d.0.join(OWN).join(LIST));
            for (p, _) in Walk::new(&d.0).unwrap() {
                assert_eq!(l.take(&p).unwrap().path, p);
            }
            let _ = std::fs::remove_dir_all(&d.0);
        }
    }
}

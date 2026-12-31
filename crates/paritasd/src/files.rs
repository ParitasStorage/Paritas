//! The file browser's work, for the web page's *File Explorer*: the places files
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
//! A deletion puts what it deletes in a trash folder on the same disk
//! (`.paritas-trash` at the top of the filesystem), where it stays
//! [`UNDO_SECS`] seconds; a deletion, move, copy or rename can be undone in
//! that time ([`undo_job`]). On an array disk, nothing is put at the top
//! (each folder there is a share), and no name is taken that another disk
//! has in the same folder of the share, which the share would show only
//! once.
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

/// The folder at the top of a filesystem holding what was deleted, until
/// it can no longer be undone.
pub const TRASH_DIR: &str = ".paritas-trash";

/// How long a job can be undone, in seconds.
pub const UNDO_SECS: u64 = 600;

/// How long an upload not finished is kept to resume, in seconds since
/// its last part.
pub const UPLOAD_KEEP_SECS: u64 = 24 * 3600;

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
    /// How requests name it: `share/<name>`, `disk/<n>`, `unassigned/<name>`,
    /// `remote/<name>`, or `own/<share>/<user>` (a user's own folder).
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
    /// Whether nothing can be changed in it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub read_only: bool,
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
    /// A rename (made at once, listed to be undone).
    Rename,
    /// A download from a URL into a folder.
    Fetch,
    /// A disk image written to a disk.
    Write,
    /// Copying from or to another computer (see [`crate::transfers`]).
    Transfer,
    /// Undoing another job.
    Undo,
}

/// A file or folder in a place.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Loc {
    /// The place.
    pub place: String,
    /// The path in it.
    pub path: String,
}

/// One step of undoing a job.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UndoStep {
    /// Move what is at `from` back to `to`.
    Back {
        /// Where it is now.
        from: Loc,
        /// Where it was.
        to: Loc,
    },
    /// Delete a copy made.
    Remove {
        /// The copy.
        at: Loc,
    },
}

impl UndoStep {
    /// Whether it puts something back from the trash.
    pub fn from_trash(&self) -> bool {
        match self {
            UndoStep::Back { from, .. } => from.path.split('/').next() == Some(TRASH_DIR),
            UndoStep::Remove { .. } => false,
        }
    }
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
    /// For a deletion: delete at once, freeing the space, rather than
    /// keep what is deleted to undo.
    #[serde(default)]
    pub permanent: bool,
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
    /// Until when it can be undone, in seconds since 1970.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub undo_until: Option<u64>,
    /// How to undo it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub undo: Vec<UndoStep>,
    /// The trash folders holding what it deleted.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub trash: Vec<Loc>,
    /// Whom it was done for, if with one person's rights only (see
    /// [`crate::acting`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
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
        if out.as_os_str().is_empty() && part == TRASH_DIR {
            return Err(format!("{TRASH_DIR} holds what was deleted, to undo it"));
        }
        out.push(part);
    }
    Ok(out)
}

/// The share and the user that `own/<share>/<user>` names: a user's own folder
/// in the share that has them (see
/// [`crate::shares::SharesFile::user_shares`]).
pub fn own_folder(place: &str) -> Option<(&str, &str)> {
    let (share, user) = place.strip_prefix("own/")?.split_once('/')?;
    (check_name(share).is_ok() && check_name(user).is_ok()).then_some((share, user))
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
        let options = left.split(' ').nth(5).unwrap_or_default();
        let read_only = options.split(',').any(|o| o == "ro");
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
            read_only,
        };
        match parts.as_slice() {
            [crate::shares::USER_DIR, name] if fs.starts_with("fuse") => {
                out.push(root(format!("share/{name}"), (*name).to_string(), None));
            }
            [disk] if disk.starts_with("disk") && disk[4..].parse::<usize>().is_ok() => {
                let n = &disk[4..];
                out.push(root(format!("disk/{n}"), format!("Disk {n}"), None));
            }
            // Its snapshots, a folder for each time: read-only.
            ["snapshots", name] if fs.starts_with("fuse") => out.push(root(
                format!("snapshots/{name}"),
                format!("{name}: Snapshots"),
                None,
            )),
            [crate::remotes::REMOTES_DIR, name] if fs == "cifs" => {
                out.push(root(format!("remote/{name}"), (*name).to_string(), None));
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
        "snapshots" => 1,
        "disk" => 2,
        _ => 3,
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

/// The copies, moves and deletions: those going, and the last finished;
/// the uploads not finished; the disks mounted to browse. Kept in a file,
/// if given, across restarts.
#[derive(Debug, Default)]
pub struct FileJobs {
    next: AtomicU64,
    jobs: Mutex<Vec<(FileJob, Arc<AtomicBool>)>>,
    uploads: Mutex<Vec<PendingUpload>>,
    mounts: Mutex<Vec<String>>,
    file: Option<PathBuf>,
    /// In a process that does one of them for the server: how that is told.
    #[cfg(target_os = "linux")]
    wire: Option<crate::errands::Wire>,
}

/// An upload not finished, to resume.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingUpload {
    /// The place.
    pub place: String,
    /// Its hidden file, as the place's path.
    pub temp: String,
    /// When a part of it last came, in seconds since 1970.
    pub seen: u64,
}

/// What [`FileJobs`] keeps in its file.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Saved {
    #[serde(default)]
    jobs: Vec<FileJob>,
    #[serde(default)]
    uploads: Vec<PendingUpload>,
    #[serde(default)]
    mounts: Vec<String>,
}

/// How many finished jobs are kept to show.
const KEEP_FINISHED: usize = 20;

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

impl FileJobs {
    /// The jobs kept in `file` (none if it is `None` or missing); a job
    /// that was going when the server ended is marked stopped.
    pub fn new(file: Option<PathBuf>) -> FileJobs {
        let saved: Saved = file
            .as_deref()
            .and_then(crate::record::load)
            .unwrap_or_default();
        let mut jobs = saved.jobs;
        for j in &mut jobs {
            if j.state == JobState::Running {
                j.state = JobState::Failed;
                j.message = Some("stopped half way: the server ended".into());
                j.ended = Some(now());
                if !j.undo.is_empty() {
                    j.undo_until = Some(now() + UNDO_SECS);
                }
            }
        }
        let next = jobs.iter().map(|j| j.id).max().unwrap_or(0);
        FileJobs {
            next: AtomicU64::new(next),
            jobs: Mutex::new(
                jobs.into_iter()
                    .map(|j| (j, Arc::new(AtomicBool::new(false))))
                    .collect(),
            ),
            uploads: Mutex::new(saved.uploads),
            mounts: Mutex::new(saved.mounts),
            file,
            #[cfg(target_os = "linux")]
            wire: None,
        }
    }

    /// The one job that this process does for the server, told of on `wire`.
    #[cfg(target_os = "linux")]
    pub(crate) fn of_one(job: FileJob, wire: crate::errands::Wire) -> FileJobs {
        let jobs = FileJobs::new(None);
        let stop = Arc::new(AtomicBool::new(false));
        jobs.jobs.lock().unwrap().push((job, stop));
        FileJobs {
            wire: Some(wire),
            ..jobs
        }
    }

    /// Tells the server of job `id`, in a process that does it.
    fn tell(&self, id: u64, keep: bool) {
        #[cfg(target_os = "linux")]
        if let Some(wire) = &self.wire
            && let Some(job) = self.list().into_iter().find(|j| j.id == id)
        {
            wire.tell(job, keep);
        }
        #[cfg(not(target_os = "linux"))]
        let _ = (id, keep);
    }

    /// Writes the file, if there is one.
    fn save(&self) {
        let Some(file) = &self.file else { return };
        let saved = Saved {
            jobs: self.list().into_iter().rev().collect(),
            uploads: self.uploads.lock().unwrap().clone(),
            mounts: self.mounts.lock().unwrap().clone(),
        };
        let Ok(text) = serde_json::to_string_pretty(&saved) else {
            return;
        };
        let _rooted = crate::acting::rooted();
        let _ = crate::record::save(file, text.as_bytes());
    }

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

    /// Cancels every job that holds folders of the array, which is to stop,
    /// and waits until they have ended.
    pub fn end_all(&self, wait: std::time::Duration) {
        let asked = std::time::Instant::now();
        loop {
            let going = {
                let jobs = self.jobs.lock().unwrap();
                let all = jobs.iter().filter(|(j, _)| j.state == JobState::Running);
                all.map(|(_, stop)| stop.store(true, Ordering::SeqCst))
                    .count()
            };
            if going == 0 || asked.elapsed() > wait {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
    }

    /// Adds a job going: its number, and the flag that cancels it.
    pub fn start(&self, kind: OpKind, what: String) -> (u64, Arc<AtomicBool>) {
        let id = self.next.fetch_add(1, Ordering::SeqCst) + 1;
        let stop = Arc::new(AtomicBool::new(false));
        {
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
                    undo_until: None,
                    undo: Vec::new(),
                    trash: Vec::new(),
                    by: crate::acting::name(),
                },
                stop.clone(),
            ));
            // Finished ones beyond the last few go, but not those that can
            // still be undone (their trash is kept for them).
            let t = now();
            let goes =
                |j: &FileJob| j.state != JobState::Running && j.undo_until.is_none_or(|u| u <= t);
            let finished = jobs.iter().filter(|(j, _)| goes(j)).count();
            let mut extra = finished.saturating_sub(KEEP_FINISHED);
            jobs.retain(|(j, _)| {
                if extra > 0 && goes(j) {
                    extra -= 1;
                    return false;
                }
                true
            });
        }
        self.save();
        (id, stop)
    }

    /// Changes job `id`.
    pub fn update(&self, id: u64, change: impl FnOnce(&mut FileJob)) {
        self.change(id, change);
        self.tell(id, false);
    }

    fn change(&self, id: u64, change: impl FnOnce(&mut FileJob)) {
        let mut jobs = self.jobs.lock().unwrap();
        if let Some((j, _)) = jobs.iter_mut().find(|(j, _)| j.id == id) {
            change(j);
        }
    }

    /// Changes job `id`, and keeps the change in the file.
    pub fn update_saved(&self, id: u64, change: impl FnOnce(&mut FileJob)) {
        self.change(id, change);
        self.tell(id, true);
        self.save();
    }

    /// Ends job `id`; what it did can be undone for [`UNDO_SECS`] if it
    /// says how.
    pub fn end(&self, id: u64, state: JobState, message: String) {
        self.update_saved(id, |j| {
            j.state = state;
            j.message = Some(message);
            j.ended = Some(now());
            if !j.undo.is_empty() {
                j.undo_until = Some(now() + UNDO_SECS);
            }
        });
    }

    /// Lists a change made at once (a rename) as a finished job, to undo.
    pub fn record(&self, kind: OpKind, what: String, message: String, undo: Vec<UndoStep>) {
        let (id, _) = self.start(kind, what);
        self.update(id, |j| {
            j.items_done = 1;
            j.items_total = 1;
            j.undo = undo;
        });
        self.end(id, JobState::Done, message);
    }

    /// Takes job `id`'s steps to undo it, once: what it did and its name.
    pub fn take_undo(&self, id: u64) -> Result<(Vec<UndoStep>, String), String> {
        let taken = {
            let mut jobs = self.jobs.lock().unwrap();
            let (j, _) = jobs
                .iter_mut()
                .find(|(j, _)| j.id == id)
                .ok_or_else(|| format!("there is no job {id}"))?;
            if j.state == JobState::Running {
                return Err(format!("job {id} is still going: cancel it first"));
            }
            match j.undo_until {
                Some(until) if until >= now() && !j.undo.is_empty() => {}
                Some(_) if !j.undo.is_empty() => {
                    return Err(format!("job {id} can no longer be undone"));
                }
                _ => return Err(format!("job {id} cannot be undone")),
            }
            j.undo_until = None;
            (std::mem::take(&mut j.undo), j.what.clone())
        };
        self.save();
        Ok(taken)
    }

    /// The trash folders still wanted: of jobs going, or that can be
    /// undone.
    pub fn trash_kept(&self) -> Vec<Loc> {
        let t = now();
        self.jobs
            .lock()
            .unwrap()
            .iter()
            .filter(|(j, _)| j.state == JobState::Running || j.undo_until.is_some_and(|u| u >= t))
            .flat_map(|(j, _)| j.trash.clone())
            .collect()
    }

    /// Notes an upload begun or continued.
    pub fn upload_seen(&self, place: &str, temp: &str) {
        {
            let mut ups = self.uploads.lock().unwrap();
            ups.retain(|u| !(u.place == place && u.temp == temp));
            ups.push(PendingUpload {
                place: place.into(),
                temp: temp.into(),
                seen: now(),
            });
        }
        self.save();
    }

    /// Forgets an upload finished or removed.
    pub fn upload_ended(&self, place: &str, temp: &str) {
        self.uploads
            .lock()
            .unwrap()
            .retain(|u| !(u.place == place && u.temp == temp));
        self.save();
    }

    /// Takes the uploads not continued for [`UPLOAD_KEEP_SECS`].
    pub fn stale_uploads(&self) -> Vec<PendingUpload> {
        let t = now();
        let stale: Vec<PendingUpload> = {
            let mut ups = self.uploads.lock().unwrap();
            let (old, keep) = ups
                .drain(..)
                .partition(|u: &PendingUpload| u.seen + UPLOAD_KEEP_SECS < t);
            *ups = keep;
            old
        };
        if !stale.is_empty() {
            self.save();
        }
        stale
    }

    /// The filesystems (by UUID) mounted to browse, to mount again at the
    /// next start.
    pub fn mounts(&self) -> Vec<String> {
        self.mounts.lock().unwrap().clone()
    }

    /// Notes a filesystem mounted (`true`) or unmounted to browse.
    pub fn set_mounted(&self, uuid: &str, mounted: bool) {
        {
            let mut m = self.mounts.lock().unwrap();
            m.retain(|u| u != uuid);
            if mounted {
                m.push(uuid.into());
            }
        }
        self.save();
    }
}

/// The civil date and time (UTC) of `secs` since 1970: year, month, day,
/// hour, minute, second.
pub fn civil(secs: i64) -> (i64, u32, u32, u32, u32, u32) {
    let days = secs.div_euclid(86_400);
    let rest = secs.rem_euclid(86_400);
    // Howard Hinnant's days-to-civil.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = yoe + era * 400 + i64::from(month <= 2);
    (
        year,
        month,
        day,
        (rest / 3600) as u32,
        (rest / 60 % 60) as u32,
        (rest % 60) as u32,
    )
}

/// The name a URL's file is saved as: its path's last part, decoded, or
/// `download`.
pub fn url_name(url: &str) -> String {
    let path = url.split(['?', '#']).next().unwrap_or("");
    let path = path.split_once("://").map_or(path, |(_, rest)| rest);
    let last = path
        .split_once('/')
        .map_or("", |(_, p)| p)
        .rsplit('/')
        .next()
        .unwrap_or("");
    let bytes = last.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let hex = |b: u8| (b as char).to_digit(16);
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(a), Some(b)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                out.push((a * 16 + b) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    let name = String::from_utf8_lossy(&out).trim().to_string();
    if check_name(&name).is_ok() {
        name
    } else {
        "download".into()
    }
}

#[cfg(target_os = "linux")]
pub use sys::*;

#[cfg(target_os = "linux")]
mod sys {
    use super::*;
    use crate::errands::{self, Work};
    use std::ffi::{CStr, CString, OsStr};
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
    /// folder as `dir` itself. What is done for one person (see
    /// [`crate::acting`]) is theirs, as over SMB, and of the group of `dir`.
    fn fit(dir: BorrowedFd, name: &CStr, is_dir: bool) -> io::Result<()> {
        let parent = fstat(dir)?;
        let theirs = crate::acting::limited().is_some();
        let owner = if theirs { u32::MAX } else { parent.st_uid };
        let p = parent.st_mode & 0o7777;
        let mode = if is_dir {
            (p & 0o2777) | 0o700
        } else {
            (p & 0o666) | 0o600
        };
        // SAFETY: C strings; the descriptors are open.
        let given = check(unsafe {
            libc::fchownat(
                dir.as_raw_fd(),
                name.as_ptr(),
                owner,
                parent.st_gid,
                libc::AT_SYMLINK_NOFOLLOW,
            )
        });
        // They cannot give it a group they are not in: then it keeps theirs.
        if !theirs {
            given?;
        }
        chmod_in(dir, name, mode)
    }

    /// [`chmod_in`] for a path, whose last part is not followed.
    pub(crate) fn chmod_at(path: &Path, mode: libc::mode_t) -> io::Result<()> {
        // SAFETY: AT_FDCWD stands for the current folder in the calls it is
        // given to, and is never closed.
        let here = unsafe { BorrowedFd::borrow_raw(libc::AT_FDCWD) };
        chmod_in(here, &cstr(path)?, mode)
    }

    /// Sets the permissions of entry `name` of `dir`, never those of what a
    /// link leads to: whoever may write to `dir` could put one in its place
    /// meanwhile, and this runs as root.
    pub(crate) fn chmod_in(dir: BorrowedFd, name: &CStr, mode: libc::mode_t) -> io::Result<()> {
        let entry = open_in(dir, name, libc::O_PATH, 0)?;
        if fstat(entry.as_fd())?.st_mode & libc::S_IFMT == libc::S_IFLNK {
            return Err(io::Error::from_raw_os_error(libc::ELOOP));
        }
        // By the open file, wherever its name leads by now.
        let c = cstr(Path::new(&format!("/proc/self/fd/{}", entry.as_raw_fd())))?;
        // SAFETY: a valid C string.
        check(unsafe { libc::chmod(c.as_ptr(), mode) }).map(|_| ())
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
            // Another computer that is gone would hold all up: its size is asked
            // elsewhere (see `crate::remotes`).
            if r.place.starts_with("remote/") {
                continue;
            }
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
        /// The share it is in, and its folder there ("" for the whole share).
        share: Option<(String, PathBuf)>,
        fd: OwnedFd,
        mount_root: PathBuf,
    }

    fn open_place(mount_root: &Path, place: &str) -> Result<Place, String> {
        if let Some((share, user)) = own_folder(place) {
            return open_own(mount_root, place, share, user);
        }
        // For one person: the shares. The rest is the server's.
        if !place.starts_with("share/")
            && let Some(who) = crate::acting::limited()
        {
            return Err(format!("{place} is not for {}", who.name()));
        }
        // Reached through the first process's root, which root alone may;
        // what is in it is then opened with this thread's rights.
        let _rooted = crate::acting::rooted();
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
        let share = root.place.strip_prefix("share/");
        Ok(Place {
            share: share.map(|s| (s.to_string(), PathBuf::new())),
            root,
            // SAFETY: a new descriptor.
            fd: unsafe { OwnedFd::from_raw_fd(fd) },
            mount_root: mount_root.to_path_buf(),
        })
    }

    /// A user's own folder in `share`, open: for themself only.
    fn open_own(mount_root: &Path, place: &str, share: &str, user: &str) -> Result<Place, String> {
        if crate::acting::name().is_some_and(|who| who != user) {
            return Err(format!("{place} is for {user} only"));
        }
        let whole = open_place(mount_root, &format!("share/{share}"))?;
        let name = cstr(Path::new(user)).map_err(|e| e.to_string())?;
        let fd = open_in(
            whole.fd.as_fd(),
            &name,
            libc::O_DIRECTORY | libc::O_RDONLY,
            0,
        )
        .map_err(|e| whole.err(Path::new(user), e))?;
        Ok(Place {
            root: FileRoot {
                place: place.into(),
                label: user.into(),
                path: whole.root.path.join(user),
                ..whole.root
            },
            share: Some((share.into(), user.into())),
            fd,
            mount_root: whole.mount_root,
        })
    }

    /// The array's disks, open.
    fn array_disks(mount_root: &Path) -> Vec<Place> {
        roots_in(
            &std::fs::read_to_string("/proc/1/mountinfo").unwrap_or_default(),
            mount_root,
        )
        .into_iter()
        .filter(|r| r.place.starts_with("disk/"))
        .filter_map(|r| open_place(mount_root, &r.place).ok())
        .collect()
    }

    /// Whether `rel` is in `dir`'s filesystem tree: its kind, if so (not
    /// following a link at its end).
    /// Folder `path` of `place`: where it is, what it is called, and it,
    /// open. No link on the way leads out of the place.
    pub(crate) fn folder(
        mount_root: &Path,
        place: &str,
        path: &str,
    ) -> Result<(PathBuf, String, OwnedFd), String> {
        let rel = check_path(path)?;
        let p = open_place(mount_root, place)?;
        let fd = beneath(p.fd.as_fd(), &rel, libc::O_RDONLY | libc::O_DIRECTORY, 0)
            .map_err(|e| p.err(&rel, e))?;
        let label = if rel.as_os_str().is_empty() {
            p.root.label.clone()
        } else {
            format!("{}/{}", p.root.label, rel.display())
        };
        Ok((p.root.path.join(&rel), label, fd))
    }

    /// Has a file copied into `dir` from elsewhere, and the folders made
    /// for it on the way, belong as their surroundings do.
    pub(crate) fn fit_copied(dir: BorrowedFd, rel: &Path) {
        let Ok(mut at) = dir.try_clone_to_owned() else {
            return;
        };
        let parts: Vec<_> = rel.components().collect();
        for (n, part) in parts.iter().enumerate() {
            let std::path::Component::Normal(name) = part else {
                return;
            };
            let Ok(name) = CString::new(name.as_bytes()) else {
                return;
            };
            let (Ok(st), Ok(parent)) = (stat_in(at.as_fd(), &name), fstat(at.as_fd())) else {
                return;
            };
            let is_dir = kind_of(st.st_mode) == EntryKind::Dir;
            let last = n + 1 == parts.len();
            if last && kind_of(st.st_mode) != EntryKind::File {
                return;
            }
            if last || (st.st_uid, st.st_gid) != (parent.st_uid, parent.st_gid) {
                let _ = fit(at.as_fd(), &name, is_dir);
            }
            if !last {
                match open_in(at.as_fd(), &name, libc::O_DIRECTORY | libc::O_RDONLY, 0) {
                    Ok(fd) => at = fd,
                    Err(_) => return,
                }
            }
        }
    }

    /// The same for all that is under `rel`.
    pub(crate) fn fit_tree(dir: BorrowedFd, rel: &Path) {
        let Ok(name) = cstr(rel) else {
            return;
        };
        let Ok(st) = stat_in(dir, &name) else {
            return;
        };
        match kind_of(st.st_mode) {
            EntryKind::File => {
                let _ = fit(dir, &name, false);
            }
            EntryKind::Dir => {
                let _ = fit(dir, &name, true);
                if let Ok(sub) = open_in(dir, &name, libc::O_DIRECTORY | libc::O_RDONLY, 0) {
                    for n in names(sub.as_fd()).unwrap_or_default() {
                        fit_tree(
                            sub.as_fd(),
                            Path::new(std::ffi::OsStr::from_bytes(n.as_bytes())),
                        );
                    }
                }
            }
            _ => {}
        }
    }

    /// Removes the file `rel` in `dir`, which was cut short.
    pub(crate) fn remove_part(dir: BorrowedFd, rel: &Path) {
        let (Some(name), parent) = (rel.file_name(), rel.parent().unwrap_or(Path::new(""))) else {
            return;
        };
        let Ok(name) = CString::new(name.as_bytes()) else {
            return;
        };
        let flags = libc::O_DIRECTORY | libc::O_RDONLY;
        if let Ok(folder) = beneath(dir, parent, flags, 0)
            && stat_in(folder.as_fd(), &name).is_ok_and(|s| kind_of(s.st_mode) == EntryKind::File)
        {
            // SAFETY: a C string and an open descriptor.
            unsafe { libc::unlinkat(folder.as_raw_fd(), name.as_ptr(), 0) };
        }
    }

    fn kind_beneath(dir: BorrowedFd, rel: &Path) -> Option<EntryKind> {
        let fd = beneath(dir, rel, libc::O_PATH | libc::O_NOFOLLOW, 0).ok()?;
        fstat(fd.as_fd()).ok().map(|st| kind_of(st.st_mode))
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

        fn is_disk(&self) -> bool {
            self.root.place.starts_with("disk/")
        }

        /// Refuses putting something in folder `folder` of an array disk's
        /// top: each folder there is a share.
        fn may_hold(&self, folder: &Path) -> Result<(), String> {
            if self.is_disk() && folder.as_os_str().is_empty() {
                return Err(format!(
                    "the top of {} holds the shares' folders: open a share's folder \
                     (a share is made on the Shares page)",
                    self.root.label
                ));
            }
            Ok(())
        }

        /// For an array disk: another disk (not `except`) that has `name`
        /// in folder `folder` of the share, which the share would then show
        /// once. A folder there is fine for a folder made (`dir_ok`): the
        /// share shows the two as one.
        fn elsewhere(
            &self,
            folder: &Path,
            name: &str,
            dir_ok: bool,
            except: Option<&str>,
        ) -> Option<String> {
            if !self.is_disk() {
                return None;
            }
            let rel = folder.join(name);
            array_disks(&self.mount_root)
                .into_iter()
                .filter(|d| {
                    d.root.place != self.root.place && Some(d.root.place.as_str()) != except
                })
                .find(|d| match kind_beneath(d.fd.as_fd(), &rel) {
                    Some(EntryKind::Dir) => !dir_ok,
                    Some(_) => true,
                    None => false,
                })
                .map(|d| d.root.label)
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
            if text.starts_with(UPLOAD_PREFIX) || (rel.as_os_str().is_empty() && text == TRASH_DIR)
            {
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
        p.may_hold(&rel)?;
        if let Some(disk) = p.elsewhere(&rel, name, true, None) {
            return Err(format!(
                "{name}: {disk} has a file of that name in the same folder of the share"
            ));
        }
        let dir = p.dir(&rel)?;
        let c = cstr(Path::new(name)).map_err(|e| e.to_string())?;
        let target = rel.join(name);
        // SAFETY: a C string, an open descriptor.
        check(unsafe { libc::mkdirat(dir.as_raw_fd(), c.as_ptr(), 0o700) })
            .map_err(|e| p.err(&target, e))?;
        fit(dir.as_fd(), &c, true).map_err(|e| p.err(&target, e))?;
        Ok(format!("folder {name} made"))
    }

    /// Renames `path` to `name`, in the same folder; listed in `jobs` to
    /// undo.
    pub fn rename(
        mount_root: &Path,
        jobs: &FileJobs,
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
        let folder = rel.parent().unwrap_or(Path::new(""));
        if let Some(disk) = p.elsewhere(folder, name, false, None) {
            return Err(format!(
                "{name}: {disk} has that name in the same folder of the share"
            ));
        }
        rename_noreplace(dir.as_fd(), &old, dir.as_fd(), &new)
            .map_err(|e| p.err(&rel.with_file_name(name), e))?;
        let was = rel
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let message = format!("{was} renamed to {name}");
        jobs.record(
            OpKind::Rename,
            format!("Renaming {was} to {name}"),
            message.clone(),
            vec![UndoStep::Back {
                from: Loc {
                    place: place.into(),
                    path: rel.with_file_name(name).to_string_lossy().into_owned(),
                },
                to: Loc {
                    place: place.into(),
                    path: rel.to_string_lossy().into_owned(),
                },
            }],
        );
        Ok(message)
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
        p.may_hold(&rel)?;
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
        let _rooted = crate::acting::rooted();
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
            let renamed = match p.elsewhere(&folder, &candidate, false, None) {
                Some(disk) if conflict == Conflict::Refuse => {
                    // SAFETY: a C string, an open descriptor.
                    unsafe { libc::unlinkat(dir.as_raw_fd(), temp_c.as_ptr(), 0) };
                    return Err(format!(
                        "{candidate}: {disk} has that name in the same folder of the share"
                    ));
                }
                Some(_) => Err(io::Error::from_raw_os_error(libc::EEXIST)),
                None => rename_noreplace(dir.as_fd(), &temp_c, dir.as_fd(), &c),
            };
            match renamed {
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

    /// Opens an upload not finished (`temp`, from [`start_upload`]) to
    /// add to it: the file, at its end, and its size so far.
    pub fn resume_upload(
        mount_root: &Path,
        place: &str,
        temp: &str,
    ) -> Result<(OwnedFd, u64), String> {
        let rel = check_upload(temp)?;
        let p = open_place(mount_root, place)?;
        let fd = beneath(
            p.fd.as_fd(),
            &rel,
            libc::O_WRONLY | libc::O_APPEND | libc::O_NOFOLLOW,
            0,
        )
        .map_err(|e| match e.kind() {
            io::ErrorKind::NotFound => "the upload is gone (removed after a day unfinished, \
                                        or cancelled): start it again"
                .to_string(),
            _ => p.err(&rel, e),
        })?;
        let st = fstat(fd.as_fd()).map_err(|e| p.err(&rel, e))?;
        if st.st_mode & libc::S_IFMT != libc::S_IFREG {
            return Err("not an upload".into());
        }
        Ok((fd, st.st_size as u64))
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

    /// Clears the recycle bin of a share's folder on one disk, `folder`: of
    /// what was deleted before `before` (seconds since 1970), or of all, its
    /// folders too. As long as `go` says to go on. Gives how many files went,
    /// and the room they took.
    ///
    /// Works from open folders down, never by path: users of the share may
    /// change them meanwhile, and this runs as root.
    pub fn clear_bin(
        folder: &Path,
        before: Option<i64>,
        go: &dyn Fn() -> bool,
    ) -> io::Result<(u64, u64)> {
        let c = cstr(folder)?;
        // SAFETY: AT_FDCWD is never closed; the string is valid.
        let here = unsafe { BorrowedFd::borrow_raw(libc::AT_FDCWD) };
        let folder = open_in(here, &c, libc::O_DIRECTORY | libc::O_RDONLY, 0)?;
        let name = CString::new(crate::exports::BIN).expect("no NUL in it");
        let bin = match open_in(folder.as_fd(), &name, libc::O_DIRECTORY | libc::O_RDONLY, 0) {
            Ok(bin) => bin,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok((0, 0)),
            Err(e) => return Err(e),
        };
        let mut gone = (0, 0);
        clear_folder(bin.as_fd(), before, go, &mut gone)?;
        Ok(gone)
    }

    fn clear_folder(
        dir: BorrowedFd,
        before: Option<i64>,
        go: &dyn Fn() -> bool,
        gone: &mut (u64, u64),
    ) -> io::Result<()> {
        for name in names(dir)? {
            if !go() {
                return Ok(());
            }
            let st = match stat_in(dir, &name) {
                Ok(st) => st,
                // Put back meanwhile.
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e),
            };
            if kind_of(st.st_mode) == EntryKind::Dir {
                let sub = open_in(dir, &name, libc::O_DIRECTORY | libc::O_RDONLY, 0)?;
                clear_folder(sub.as_fd(), before, go, gone)?;
                // Empty folders stay unless all goes: Samba may be about to
                // move a file into one, and deletes what it cannot move.
                if before.is_none() {
                    // SAFETY: a C string, an open descriptor. One that is not
                    // empty (again) stays.
                    unsafe { libc::unlinkat(dir.as_raw_fd(), name.as_ptr(), libc::AT_REMOVEDIR) };
                }
                continue;
            }
            if before.is_some_and(|t| st.st_atime >= t) {
                continue;
            }
            // SAFETY: as above.
            match check(unsafe { libc::unlinkat(dir.as_raw_fd(), name.as_ptr(), 0) }) {
                Ok(_) => {
                    gone.0 += 1;
                    if st.st_nlink == 1 {
                        gone.1 += st.st_blocks as u64 * 512;
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    /// Puts `items` (paths in share `share`, in its recycle bin) back where
    /// they were deleted; a folder with all that is in it. What has a file of
    /// its name there again stays in the bin, and is named.
    pub fn put_back_recycled(
        mount_root: &Path,
        share: &str,
        items: &[String],
    ) -> Result<String, String> {
        let p = open_place(mount_root, &format!("share/{share}"))?;
        let (mut done, mut left) = (0, Vec::new());
        for item in items {
            let rel = check_path(item)?;
            let to = rel
                .strip_prefix(crate::exports::BIN)
                .ok()
                .filter(|to| !to.as_os_str().is_empty())
                .ok_or_else(|| format!("{item} is not in the recycle bin"))?;
            put_back_item(&p, &rel, to, &mut done, &mut left)?;
        }
        let back = match done {
            1 => "1 file put back".to_string(),
            n => format!("{n} files put back"),
        };
        match left.len() {
            0 => Ok(back),
            n => Err(format!(
                "{back}; {n} stayed in the recycle bin, as there is something of that name: {}",
                left.iter().take(5).cloned().collect::<Vec<_>>().join(", ")
            )),
        }
    }

    fn put_back_item(
        p: &Place,
        rel: &Path,
        to: &Path,
        done: &mut u64,
        left: &mut Vec<String>,
    ) -> Result<(), String> {
        let kind = kind_beneath(p.fd.as_fd(), rel)
            .ok_or_else(|| format!("{}: not found (moved or removed?)", rel.display()))?;
        let (dir, name) = p.parent(rel)?;
        if kind == EntryKind::Dir {
            for n in names(p.dir(rel)?.as_fd()).map_err(|e| p.err(rel, e))? {
                let n = Path::new(OsStr::from_bytes(n.as_bytes())).to_path_buf();
                put_back_item(p, &rel.join(&n), &to.join(&n), done, left)?;
            }
            // SAFETY: a C string, an open descriptor. Not if something stayed.
            unsafe { libc::unlinkat(dir.as_raw_fd(), name.as_ptr(), libc::AT_REMOVEDIR) };
            return Ok(());
        }
        let folder = make_dirs(p, to.parent().unwrap_or(Path::new("")))?;
        let new = cstr(Path::new(to.file_name().unwrap_or_default())).map_err(|e| p.err(to, e))?;
        match rename_noreplace(dir.as_fd(), &name, folder.as_fd(), &new) {
            Ok(()) => *done += 1,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                left.push(to.display().to_string());
            }
            Err(e) => return Err(p.err(rel, e)),
        }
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
        let what = prepare(mount_root, &op)?.what;
        let (id, stop) = jobs.start(op.kind, what.clone());
        errands::send(mount_root, jobs, id, stop, Work::Op(op))?;
        Ok(format!("{what} (job {id})"))
    }

    /// A job that has been looked at, ready to be done.
    struct Prepared {
        what: String,
        src: Place,
        items: Vec<PathBuf>,
        dest: Option<(Place, PathBuf)>,
    }

    fn prepare(mount_root: &Path, op: &FileOp) -> Result<Prepared, String> {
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
            OpKind::Rename | OpKind::Fetch | OpKind::Write | OpKind::Transfer | OpKind::Undo => {
                return Err("copy, move or delete only".into());
            }
            OpKind::Copy | OpKind::Move => {
                let to_place = op.to_place.clone().unwrap_or_else(|| op.place.clone());
                let to_rel = check_path(&op.to_path)?;
                let dst = open_place(mount_root, &to_place)?;
                dst.may_hold(&to_rel)?;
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
                    let except = (op.kind == OpKind::Move).then_some(op.place.as_str());
                    let taken: Vec<String> = items
                        .iter()
                        .filter_map(|rel| {
                            let name = rel.file_name()?;
                            let n = cstr(Path::new(name)).ok()?;
                            let text = name.to_string_lossy().into_owned();
                            if let Some(disk) = dst.elsewhere(&to_rel, &text, false, except) {
                                return Some(format!("{text} (on {disk})"));
                            }
                            exists_in(to_dir.as_fd(), &n).ok()?.then_some(text)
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
        Ok(Prepared {
            what,
            src,
            items,
            dest,
        })
    }

    /// Does `work`, job `id`, in the process made for it (see
    /// [`crate::errands`]).
    pub(crate) fn do_work(
        mount_root: &Path,
        jobs: &FileJobs,
        id: u64,
        stop: &AtomicBool,
        work: Work,
    ) {
        let ctl = Ctl {
            jobs,
            id,
            stop,
            durable: false,
        };
        let (state, message) = match work {
            Work::Op(op) => {
                let result = prepare(mount_root, &op)
                    .map_err(|e| (io::ErrorKind::Other, e))
                    .and_then(|p| {
                        let dest = p.dest.as_ref();
                        run_job(
                            &ctl,
                            op.kind,
                            &p.src,
                            &p.items,
                            dest,
                            op.conflict,
                            op.permanent,
                        )
                    });
                match result {
                    Ok(m) => (JobState::Done, m),
                    Err(e) if e.0 == io::ErrorKind::Interrupted => (JobState::Cancelled, e.1),
                    Err(e) => (JobState::Failed, e.1),
                }
            }
            Work::Undo(steps) => undo_steps(&ctl, mount_root, &steps),
            Work::Fetch {
                place,
                temp,
                url,
                name,
                conflict,
            } => {
                let result = resume_upload(mount_root, &place, &temp)
                    .and_then(|(file, _)| Ok((file, open_place(mount_root, &place)?)))
                    .and_then(|(file, p)| fetch(&ctl, &p, &url, std::fs::File::from(file)))
                    .and_then(|()| finish_upload(mount_root, &place, &temp, &name, conflict));
                match result {
                    Ok(got) => {
                        jobs.update(id, |j| j.items_done = j.items_total);
                        (JobState::Done, format!("{got} downloaded"))
                    }
                    Err(e) => {
                        let _ = abort_upload(mount_root, &place, &temp);
                        match stop.load(Ordering::SeqCst) {
                            true => (JobState::Cancelled, "cancelled".to_string()),
                            false => (JobState::Failed, e),
                        }
                    }
                }
            }
        };
        jobs.end(id, state, message);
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
        permanent: bool,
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
        let trash_name = {
            let mut random = [0u8; 4];
            let _ = getrandom::fill(&mut random);
            format!(
                "{}-{}-{:02x}{:02x}{:02x}{:02x}",
                now(),
                ctl.id,
                random[0],
                random[1],
                random[2],
                random[3]
            )
        };
        let undo = |step: UndoStep| ctl.jobs.update_saved(ctl.id, |j| j.undo.push(step));
        let loc = |p: &Place, rel: &Path| Loc {
            place: p.root.place.clone(),
            path: rel.to_string_lossy().into_owned(),
        };
        let except = (kind == OpKind::Move).then_some(src.root.place.as_str());
        for (k, rel) in items.iter().enumerate() {
            let (dir, name) = src.parent(rel).map_err(|e| (io::ErrorKind::Other, e))?;
            match (kind, dest) {
                (OpKind::Delete, _) if permanent => {
                    delete_item(ctl, dir.as_fd(), &name).map_err(|e| fail(rel, e))?;
                }
                (OpKind::Delete, _) => {
                    trash_item(ctl, src, rel, &trash_name, k).map_err(|e| fail(rel, e))?;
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
                        if !exists_in(to_dir.as_fd(), &c).map_err(|e| fail(rel, e))?
                            && dst.elsewhere(to_rel, &target, false, except).is_none()
                        {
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
                    let made = loc(dst, &to_rel.join(&target));
                    if kind == OpKind::Move {
                        match rename_noreplace(dir.as_fd(), &name, to_dir.as_fd(), &to_c) {
                            Ok(()) => {
                                undo(UndoStep::Back {
                                    from: made,
                                    to: loc(src, rel),
                                });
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
                        undo(UndoStep::Back {
                            from: made,
                            to: loc(src, rel),
                        });
                    } else {
                        let copied = copy_item(
                            ctl,
                            dir.as_fd(),
                            &name,
                            to_dir.as_fd(),
                            &to_c,
                            Path::new(&target),
                        );
                        // A folder copied in part is removed by undoing too.
                        if copied.is_ok() || exists_in(to_dir.as_fd(), &to_c).unwrap_or(false) {
                            undo(UndoStep::Remove { at: made });
                        }
                        copied.map_err(|e| fail(rel, e))?;
                    }
                }
                _ => unreachable!("a copy or move has a destination"),
            }
            done += 1;
        }
        let verb = match kind {
            OpKind::Copy => "copied",
            OpKind::Move => "moved",
            OpKind::Delete if permanent => "deleted",
            OpKind::Delete => "deleted (kept 10 minutes to undo)",
            _ => "done",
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

    /// Where `rel` in `src` really is: for a share, its path on each disk
    /// holding a part of it; otherwise itself.
    fn holders(src: &Place, rel: &Path) -> Vec<(Place, PathBuf)> {
        let Some((share, folder)) = &src.share else {
            return open_place(&src.mount_root, &src.root.place)
                .map(|p| vec![(p, rel.to_path_buf())])
                .unwrap_or_default();
        };
        let on_disk = Path::new(share).join(folder).join(rel);
        array_disks(&src.mount_root)
            .into_iter()
            .filter(|d| kind_beneath(d.fd.as_fd(), &on_disk).is_some())
            .map(|d| (d, on_disk.clone()))
            .collect()
    }

    /// Puts `rel` in `src` in the trash, on each disk holding it (in
    /// `<top>/.paritas-trash/<trash>/<k>/`), noting how to put it back.
    fn trash_item(ctl: &Ctl, src: &Place, rel: &Path, trash: &str, k: usize) -> io::Result<()> {
        ctl.stopped()?;
        let (dir, name) = src.parent(rel).map_err(io::Error::other)?;
        if let Some(who) = crate::acting::limited() {
            // The trash is the server's, so root moves it there: only what
            // they could take away themself. A folder must be theirs to
            // change too, as with any move out of where it is.
            let st = stat_in(dir.as_fd(), &name)?;
            let is_dir = kind_of(st.st_mode) == EntryKind::Dir;
            if !who.may_take(&fstat(dir.as_fd())?, &st) || (is_dir && !who.may_change(&st)) {
                return Err(io::Error::from_raw_os_error(libc::EACCES));
            }
        }
        let rooted = crate::acting::rooted();
        let holders = holders(src, rel);
        if holders.is_empty() {
            // Not on any disk mounted: deleted as it is seen.
            drop(rooted);
            return delete_item(ctl, dir.as_fd(), &name);
        }
        for (p, on_disk) in holders {
            let folder = Path::new(TRASH_DIR).join(trash);
            let kept = Loc {
                place: p.root.place.clone(),
                path: folder.to_string_lossy().into_owned(),
            };
            // Listed first, so the trash is never emptied under the job.
            ctl.jobs.update_saved(ctl.id, |j| {
                if !j.trash.contains(&kept) {
                    j.trash.push(kept.clone());
                }
            });
            let (dir, name) = p.parent(&on_disk).map_err(io::Error::other)?;
            let (items, _) = count(dir.as_fd(), &name)?;
            let bin = make_dirs(&p, &folder.join(k.to_string())).map_err(io::Error::other)?;
            match rename_noreplace(dir.as_fd(), &name, bin.as_fd(), &name) {
                Ok(()) => {
                    let from = folder
                        .join(k.to_string())
                        .join(Path::new(OsStr::from_bytes(name.to_bytes())));
                    ctl.jobs.update_saved(ctl.id, |j| {
                        j.items_done += items;
                        j.undo.push(UndoStep::Back {
                            from: Loc {
                                place: p.root.place.clone(),
                                path: from.to_string_lossy().into_owned(),
                            },
                            to: Loc {
                                place: p.root.place.clone(),
                                path: on_disk.to_string_lossy().into_owned(),
                            },
                        });
                    });
                }
                // Another filesystem mounted inside: deleted.
                Err(e) if e.raw_os_error() == Some(libc::EXDEV) => {
                    delete_item(ctl, dir.as_fd(), &name)?;
                }
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    /// Opens the folder holding `loc` and its name, without the checks
    /// for paths a person gives (the trash is reached so).
    fn open_loc(mount_root: &Path, loc: &Loc) -> Result<(Place, PathBuf), String> {
        let p = open_place(mount_root, &loc.place)?;
        let mut rel = PathBuf::new();
        for part in loc.path.split('/').filter(|x| !x.is_empty()) {
            if part == "." || part == ".." {
                return Err(format!("{}: not a path", loc.path));
            }
            rel.push(part);
        }
        Ok((p, rel))
    }

    /// Moves what is at `from` back to `to`, making `to`'s folders if they
    /// are gone; between filesystems, copied (to the disk) then removed.
    fn put_back(ctl: &Ctl, mount_root: &Path, from: &Loc, to: &Loc) -> Result<(), String> {
        let (fp, frel) = open_loc(mount_root, from)?;
        let (tp, trel) = open_loc(mount_root, to)?;
        let (fdir, fname) = fp.parent(&frel)?;
        let tdir = make_dirs(&tp, trel.parent().unwrap_or(Path::new("")))?;
        let tname =
            cstr(Path::new(trel.file_name().unwrap_or_default())).map_err(|e| e.to_string())?;
        let shown = format!("{}/{}", tp.root.label, trel.display());
        let (items, bytes) = count(fdir.as_fd(), &fname).map_err(|e| fp.err(&frel, e))?;
        ctl.jobs.update(ctl.id, |j| {
            j.items_total += items;
            j.bytes_total += bytes;
        });
        match rename_noreplace(fdir.as_fd(), &fname, tdir.as_fd(), &tname) {
            Ok(()) => {
                ctl.jobs.update(ctl.id, |j| j.items_done += items);
                return Ok(());
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                return Err(format!("{shown}: something has that name again"));
            }
            Err(e) if e.raw_os_error() == Some(libc::EXDEV) => {}
            Err(e) => return Err(format!("{shown}: {e}")),
        }
        let durable = Ctl {
            durable: true,
            ..*ctl
        };
        if let Err(e) = copy_item(&durable, fdir.as_fd(), &fname, tdir.as_fd(), &tname, &trel) {
            let _ = delete_item(
                &Ctl {
                    stop: &AtomicBool::new(false),
                    ..*ctl
                },
                tdir.as_fd(),
                &tname,
            );
            return Err(format!("{shown}: {e}"));
        }
        delete_item(
            &Ctl {
                stop: &AtomicBool::new(false),
                ..*ctl
            },
            fdir.as_fd(),
            &fname,
        )
        .map_err(|e| fp.err(&frel, e))
    }

    /// Undoes job `id` in the background, if it can still be: puts back
    /// what it deleted or moved, names back what it renamed, deletes what
    /// it copied. Returns what was started.
    pub fn undo_job(mount_root: &Path, jobs: &Arc<FileJobs>, id: u64) -> Result<String, String> {
        let by = jobs.list().into_iter().find(|j| j.id == id);
        let by = by.and_then(|j| j.by);
        if crate::acting::name().is_some_and(|who| by.as_deref() != Some(&who)) {
            return Err(format!("there is no job {id} of yours"));
        }
        let (steps, what) = jobs.take_undo(id)?;
        let what = format!("Undoing: {what}");
        let (undo_id, stop) = jobs.start(OpKind::Undo, what.clone());
        jobs.update_saved(undo_id, |j| j.by = by);
        errands::send(mount_root, jobs, undo_id, stop, Work::Undo(steps))?;
        Ok(format!("{what} (job {undo_id})"))
    }

    fn undo_steps(ctl: &Ctl, root: &Path, steps: &[UndoStep]) -> (JobState, String) {
        let mut failed = Vec::new();
        // Last done, first undone.
        for step in steps.iter().rev() {
            if ctl.stopped().is_err() {
                failed.push("cancelled before the end".to_string());
                break;
            }
            // From the trash, which is the server's: as it went there.
            let _rooted = step.from_trash().then(crate::acting::rooted);
            let result = match step {
                UndoStep::Back { from, to } => put_back(ctl, root, from, to),
                UndoStep::Remove { at } => open_loc(root, at).and_then(|(p, rel)| {
                    let (dir, name) = p.parent(&rel)?;
                    delete_item(ctl, dir.as_fd(), &name).map_err(|e| p.err(&rel, e))
                }),
            };
            if let Err(e) = result {
                failed.push(e);
            }
        }
        if failed.is_empty() {
            (JobState::Done, "undone".to_string())
        } else {
            let why = format!("undone in part: {}", failed.join("; "));
            (JobState::Failed, why)
        }
    }

    /// The array's disks holding `path` (in part, for a folder) of share
    /// `place`; for a disk, the disk itself.
    pub fn locate(mount_root: &Path, place: &str, path: &str) -> Result<Vec<FileRoot>, String> {
        let rel = check_path(path)?;
        let p = open_place(mount_root, place)?;
        kind_beneath(p.fd.as_fd(), &rel)
            .ok_or_else(|| p.err(&rel, io::ErrorKind::NotFound.into()))?;
        let places: Vec<String> = holders(&p, &rel)
            .into_iter()
            .map(|(d, _)| d.root.place)
            .collect();
        Ok(roots(mount_root)
            .into_iter()
            .filter(|r| places.contains(&r.place))
            .collect())
    }

    /// Opens a zip of `items` (paths in `place`, folders whole), made as
    /// it is read: the reading end of a pipe, and the zip's name. Files are
    /// stored, not compressed (no time spent, and most large files are
    /// compressed already).
    pub fn open_zip(
        mount_root: &Path,
        place: &str,
        items: &[String],
    ) -> Result<(OwnedFd, String), String> {
        if items.is_empty() {
            return Err("choose something first".into());
        }
        let p = open_place(mount_root, place)?;
        let mut rels = Vec::new();
        for item in items {
            let rel = check_path(item)?;
            if rel.as_os_str().is_empty() {
                return Err("choose what is in a folder".into());
            }
            kind_beneath(p.fd.as_fd(), &rel)
                .ok_or_else(|| p.err(&rel, io::ErrorKind::NotFound.into()))?;
            rels.push(rel);
        }
        let name = match rels.as_slice() {
            [one] => format!(
                "{}.zip",
                one.file_name().unwrap_or_default().to_string_lossy()
            ),
            many => {
                let folder = many[0].parent().and_then(|f| f.file_name());
                format!(
                    "{}.zip",
                    folder.map_or_else(
                        || p.root.label.clone(),
                        |f| f.to_string_lossy().into_owned()
                    )
                )
            }
        };
        let read = errands::zip(mount_root, place, items)
            .map_err(|e| format!("cannot start making the zip: {e}"))?;
        Ok((read, name))
    }

    /// Writes the zip to `out`, in the process made for it. If something
    /// cannot be read, it ends cut short: the browser's download fails.
    pub(crate) fn write_zip(
        mount_root: &Path,
        place: &str,
        items: &[String],
        out: std::fs::File,
    ) -> Result<(), String> {
        let p = open_place(mount_root, place)?;
        let mut zip = zip::ZipWriter::new_stream(out);
        for item in items {
            let rel = check_path(item)?;
            let Ok((dir, name)) = p.parent(&rel) else {
                continue;
            };
            let inside = PathBuf::from(rel.file_name().unwrap_or_default());
            if let Err(e) = zip_item(&mut zip, dir.as_fd(), &name, &inside) {
                // Dropped, it would write its end.
                std::mem::forget(zip);
                return Err(format!("zip: {}", p.err(&rel, e)));
            }
        }
        zip.finish()
            .map(drop)
            .map_err(|e| format!("zip of {}: {e}", p.root.label))
    }

    type Zip = zip::ZipWriter<zip::write::StreamWriter<std::fs::File>>;

    fn zip_options(st: &libc::stat, bytes: u64) -> zip::write::SimpleFileOptions {
        let (y, mo, d, h, mi, s) = civil(st.st_mtime);
        let time = zip::DateTime::from_date_and_time(
            y.clamp(1980, 2107) as u16,
            mo as u8,
            d as u8,
            h as u8,
            mi as u8,
            s as u8,
        )
        .unwrap_or_default();
        zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored)
            .last_modified_time(time)
            .unix_permissions(st.st_mode & 0o7777)
            .large_file(bytes >= u32::MAX as u64)
    }

    fn zip_item(zip: &mut Zip, dir: BorrowedFd, name: &CStr, inside: &Path) -> io::Result<()> {
        let st = stat_in(dir, name)?;
        let path = inside.to_string_lossy().into_owned();
        match kind_of(st.st_mode) {
            EntryKind::Dir => {
                zip.add_directory(format!("{path}/"), zip_options(&st, 0))
                    .map_err(io::Error::other)?;
                let sub = open_in(dir, name, libc::O_DIRECTORY | libc::O_RDONLY, 0)?;
                let mut names = names(sub.as_fd())?;
                names.sort();
                for n in names {
                    let text = n.to_string_lossy().into_owned();
                    if text.starts_with(UPLOAD_PREFIX) {
                        continue;
                    }
                    zip_item(zip, sub.as_fd(), &n, &inside.join(&text))?;
                }
            }
            EntryKind::File => {
                let file = open_in(dir, name, libc::O_RDONLY, 0)?;
                zip.start_file(path, zip_options(&st, st.st_size as u64))
                    .map_err(io::Error::other)?;
                io::copy(&mut std::fs::File::from(file), zip)?;
            }
            EntryKind::Link => {
                let mut buf = vec![0u8; 4096];
                // SAFETY: the buffer is as long as said.
                let n = unsafe {
                    libc::readlinkat(
                        dir.as_raw_fd(),
                        name.as_ptr(),
                        buf.as_mut_ptr().cast(),
                        buf.len(),
                    )
                };
                if n >= 0 {
                    buf.truncate(n as usize);
                    zip.add_symlink(path, String::from_utf8_lossy(&buf), zip_options(&st, 0))
                        .map_err(io::Error::other)?;
                }
            }
            EntryKind::Other => {}
        }
        Ok(())
    }

    /// Starts downloading `url` (http or https) into folder `path` of
    /// `place`, in the background, as a job: saved under its name in the
    /// URL, hidden until complete. Returns what was started.
    pub fn start_fetch(
        mount_root: &Path,
        jobs: &Arc<FileJobs>,
        place: &str,
        path: &str,
        url: &str,
        conflict: Conflict,
    ) -> Result<String, String> {
        let url = url.trim();
        let scheme_ok = ["http://", "https://"]
            .iter()
            .any(|s| url.len() > s.len() && url[..s.len()].eq_ignore_ascii_case(s));
        if !scheme_ok || url.len() > 8192 || url.chars().any(char::is_whitespace) {
            return Err("give an http:// or https:// address".into());
        }
        let name = url_name(url);
        let (_, temp) = start_upload(mount_root, place, path, &name, 0)?;
        let p = open_place(mount_root, place)?;
        let where_to = if path.trim_matches('/').is_empty() {
            p.root.label.clone()
        } else {
            format!("{}/{}", p.root.label, path.trim_matches('/'))
        };
        let what = format!("Downloading {name} to {where_to}");
        let (id, stop) = jobs.start(OpKind::Fetch, what.clone());
        let work = Work::Fetch {
            place: place.into(),
            temp: temp.clone(),
            url: url.into(),
            name,
            conflict,
        };
        errands::send(mount_root, jobs, id, stop, work).inspect_err(|_| {
            let _ = abort_upload(mount_root, place, &temp);
        })?;
        Ok(format!("{what} (job {id})"))
    }

    fn fetch(ctl: &Ctl, p: &Place, url: &str, mut file: std::fs::File) -> Result<(), String> {
        let mut resp = crate::download::agent()
            .get(url)
            .header("User-Agent", "Paritas")
            .call()
            .map_err(|e| format!("{url}: {e}"))?;
        let total = resp
            .headers()
            .get("content-length")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(0);
        let free = p_free(p);
        if total > 0 && total + (16 << 20) > free {
            return Err(format!(
                "{} has {} MiB free; the file has {} MiB",
                p.root.label,
                free >> 20,
                total >> 20
            ));
        }
        ctl.jobs.update(ctl.id, |j| {
            j.items_total = 1;
            j.bytes_total = total;
        });
        let mut body = resp.body_mut().with_config().limit(u64::MAX).reader();
        let mut buf = vec![0u8; 1 << 20];
        let mut done = 0u64;
        loop {
            ctl.stopped().map_err(|e| e.to_string())?;
            let n = body.read(&mut buf).map_err(|e| format!("{url}: {e}"))?;
            if n == 0 {
                break;
            }
            file.write_all(&buf[..n]).map_err(|e| e.to_string())?;
            done += n as u64;
            ctl.bytes(n as u64);
            // Stopped before the disk is full.
            if done % (256 << 20) < n as u64 && p_free(p) < (64 << 20) {
                return Err(format!(
                    "{} is nearly full: the download stopped",
                    p.root.label
                ));
            }
        }
        if total > 0 && done != total {
            return Err(format!("{url}: {done} bytes came of {total}"));
        }
        if total == 0 {
            ctl.jobs.update(ctl.id, |j| j.bytes_total = done);
        }
        file.sync_all().map_err(|e| e.to_string())
    }

    /// Starts writing file `path` of `place` (a disk image: `.iso`, `.img`)
    /// onto the whole of `disk`, `disk_bytes` long, in the background. The
    /// caller has checked the disk is neither the array's nor in use; it is
    /// opened exclusively, so nothing can mount it meanwhile.
    pub fn start_write(
        mount_root: &Path,
        jobs: &Arc<FileJobs>,
        place: &str,
        path: &str,
        disk: &Path,
        disk_bytes: u64,
    ) -> Result<String, String> {
        use std::os::unix::fs::OpenOptionsExt;
        let (image, name, bytes) = open_file(mount_root, place, path)?;
        if bytes == 0 {
            return Err(format!("{name} is empty"));
        }
        if bytes > disk_bytes {
            return Err(format!(
                "{name} ({} MiB) is larger than {} ({} MiB)",
                bytes >> 20,
                disk.display(),
                disk_bytes >> 20
            ));
        }
        let device = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_EXCL | libc::O_CLOEXEC)
            .open(disk)
            .map_err(|e| format!("{}: {e} (in use?)", disk.display()))?;
        let what = format!("Writing {name} to {}", disk.display());
        let (id, stop) = jobs.start(OpKind::Write, what.clone());
        jobs.update(id, |j| {
            j.items_total = 1;
            // Written, then read back.
            j.bytes_total = bytes * 2;
        });
        let jobs2 = jobs.clone();
        let shown = disk.display().to_string();
        std::thread::Builder::new()
            .name("paritas-write".into())
            .spawn(move || {
                let ctl = Ctl {
                    jobs: &jobs2,
                    id,
                    stop: &stop,
                    durable: false,
                };
                let mut from = std::fs::File::from(image);
                let mut to = device;
                let result = write_and_read_back(&mut from, &mut to, &mut |n| {
                    ctl.bytes(n);
                    ctl.stopped()
                });
                let (state, message) = match result {
                    Ok(None) => (
                        JobState::Done,
                        format!("{name} written to {shown}, and read back the same"),
                    ),
                    Ok(Some(at)) => (
                        JobState::Failed,
                        format!(
                            "{shown} does not hold what was written to it, from {} MiB on: it is \
                             failing, or smaller than it says. Do not use it",
                            at >> 20
                        ),
                    ),
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => (
                        JobState::Cancelled,
                        format!("cancelled: {shown} holds part of the image"),
                    ),
                    Err(e) => (
                        JobState::Failed,
                        format!("{shown}: {e}; it holds part of the image"),
                    ),
                };
                jobs2.update(id, |j| j.items_done = 1);
                jobs2.end(id, state, message);
            })
            .map_err(|e| format!("cannot start the job: {e}"))?;
        Ok(format!("{what} (job {id})"))
    }

    /// Writes all of `from` to the start of `to`, and reads it back from the
    /// disk itself. Returns where the first piece is that is not the same,
    /// if any. `step` hears of each piece, and may stop it.
    fn write_and_read_back(
        from: &mut std::fs::File,
        to: &mut std::fs::File,
        step: &mut dyn FnMut(u64) -> io::Result<()>,
    ) -> io::Result<Option<u64>> {
        use std::io::{Seek, SeekFrom};
        const PIECE: usize = 4 << 20;
        step(0)?;
        let mut buf = vec![0u8; PIECE];
        loop {
            let n = from.read(&mut buf)?;
            if n == 0 {
                break;
            }
            to.write_all(&buf[..n])?;
            step(n as u64)?;
        }
        to.sync_all()?;
        // Not from memory, where it is right whatever the disk does.
        // SAFETY: plain system call on an open descriptor.
        unsafe { libc::posix_fadvise(to.as_raw_fd(), 0, 0, libc::POSIX_FADV_DONTNEED) };
        from.seek(SeekFrom::Start(0))?;
        to.seek(SeekFrom::Start(0))?;
        first_difference(from, to, step)
    }

    /// Where the first piece of `there` is that is not as in `wanted`.
    fn first_difference(
        wanted: &mut dyn Read,
        there: &mut dyn Read,
        step: &mut dyn FnMut(u64) -> io::Result<()>,
    ) -> io::Result<Option<u64>> {
        let (mut a, mut b) = (vec![0u8; 1 << 20], vec![0u8; 1 << 20]);
        let mut at = 0;
        loop {
            let n = wanted.read(&mut a)?;
            if n == 0 {
                return Ok(None);
            }
            there.read_exact(&mut b[..n])?;
            if a[..n] != b[..n] {
                return Ok(Some(at));
            }
            at += n as u64;
            step(n as u64)?;
        }
    }

    /// Unmounts what is mounted on `point` at once, even in use (its disk
    /// is gone).
    fn unmount_gone(point: &Path) {
        let _ = crate::fs::unmount_lazy(point);
        let _ = std::fs::remove_dir(crate::shares::host_path(point));
    }

    /// The UUID of the filesystem on `device`, from `/dev/disk/by-uuid`.
    pub fn fs_uuid(device: &Path) -> Option<String> {
        let device = std::fs::canonicalize(device).ok()?;
        std::fs::read_dir("/dev/disk/by-uuid")
            .ok()?
            .flatten()
            .find(|e| std::fs::canonicalize(e.path()).ok().as_deref() == Some(device.as_path()))
            .map(|e| e.file_name().to_string_lossy().into_owned())
    }

    /// The device with filesystem `uuid`, if attached.
    pub fn by_uuid(uuid: &str) -> Option<PathBuf> {
        if uuid.contains('/') {
            return None;
        }
        std::fs::canonicalize(Path::new("/dev/disk/by-uuid").join(uuid)).ok()
    }

    /// Housekeeping, every little while: empties the trash of what can no
    /// longer be undone, removes uploads left a day unfinished, and
    /// unmounts the disks mounted to browse that were unplugged. Returns a
    /// line for each disk unplugged so.
    pub fn housekeeping(mount_root: &Path, jobs: &FileJobs) -> Vec<String> {
        tidy(mount_root, jobs, false);
        unplugged(mount_root)
    }

    /// The same in the shares of other computers: apart, as it waits for a
    /// computer that does not answer.
    pub fn far_housekeeping(mount_root: &Path, jobs: &FileJobs) {
        tidy(mount_root, jobs, true);
    }

    /// Removes what was left over, here or `far` away.
    fn tidy(mount_root: &Path, jobs: &FileJobs, far: bool) {
        let is_far = |place: &str| place.starts_with("remote/");
        let kept = jobs.trash_kept();
        let info = std::fs::read_to_string("/proc/1/mountinfo").unwrap_or_default();
        let quiet = AtomicBool::new(false);
        for root in roots_in(&info, mount_root) {
            if root.place.starts_with("share/") || is_far(&root.place) != far {
                continue;
            }
            let Ok(p) = open_place(mount_root, &root.place) else {
                continue;
            };
            let Ok(trash) = beneath(
                p.fd.as_fd(),
                Path::new(TRASH_DIR),
                libc::O_DIRECTORY | libc::O_RDONLY | libc::O_NOFOLLOW,
                0,
            ) else {
                continue;
            };
            let ctl = Ctl {
                jobs,
                id: 0,
                stop: &quiet,
                durable: false,
            };
            let mut left = 0;
            for name in names(trash.as_fd()).unwrap_or_default() {
                let at = Loc {
                    place: root.place.clone(),
                    path: format!("{TRASH_DIR}/{}", name.to_string_lossy()),
                };
                // Made a moment ago: its job may not be listed yet.
                let young = stat_in(trash.as_fd(), &name)
                    .is_ok_and(|st| (now() as i64) - st.st_mtime < 120);
                if kept.contains(&at) || young {
                    left += 1;
                    continue;
                }
                let _ = delete_item(&ctl, trash.as_fd(), &name);
            }
            if left == 0 {
                let c = cstr(Path::new(TRASH_DIR)).expect("no NUL");
                // SAFETY: a C string, an open descriptor.
                unsafe { libc::unlinkat(p.fd.as_raw_fd(), c.as_ptr(), libc::AT_REMOVEDIR) };
            }
        }
        for up in jobs.stale_uploads() {
            if is_far(&up.place) == far {
                let _ = abort_upload(mount_root, &up.place, &up.temp);
            }
        }
    }

    /// Takes off the unassigned disks that were unplugged while mounted, and
    /// says which.
    fn unplugged(mount_root: &Path) -> Vec<String> {
        let info = std::fs::read_to_string("/proc/1/mountinfo").unwrap_or_default();
        let mut gone = Vec::new();
        for line in info.lines() {
            let Some((left, right)) = line.split_once(" - ") else {
                continue;
            };
            let fields: Vec<&str> = left.split(' ').collect();
            let (Some(numbers), Some(point)) = (fields.get(2), fields.get(4)) else {
                continue;
            };
            let point = PathBuf::from(unescape(point));
            if point.parent() != Some(&mount_root.join(UNASSIGNED_DIR)) {
                continue;
            }
            let source = right.split(' ').nth(1).map(unescape).unwrap_or_default();
            let Some(dev_name) = Path::new(&source)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
            else {
                continue;
            };
            // Gone, or another disk under its name. (A btrfs mount shows
            // numbers of its own, not its device's.)
            let now_numbers = std::fs::read_to_string(format!("/sys/class/block/{dev_name}/dev"))
                .map(|s| s.trim().to_string())
                .ok();
            let gone_now = match now_numbers {
                None => true,
                Some(n) => !numbers.starts_with("0:") && n != *numbers,
            };
            if gone_now {
                unmount_gone(&point);
                gone.push(format!(
                    "{} ({source}) was unplugged while mounted to browse: it was unmounted. \
                     Files being written to it then may be incomplete.",
                    point.display()
                ));
            }
        }
        gone
    }

    /// Empties the trash at the top of `point` (an unassigned disk's
    /// mount, before it is unmounted).
    pub fn empty_trash(point: &Path) {
        let _ = std::fs::remove_dir_all(crate::shares::host_path(&point.join(TRASH_DIR)));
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

    #[cfg(test)]
    mod image_tests {
        use super::*;

        #[test]
        fn an_image_is_read_back() {
            let dir = std::env::temp_dir().join(format!("paritas-image-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let image: Vec<u8> = (0..5_000_001u32).map(|i| (i % 251) as u8).collect();
            std::fs::write(dir.join("a.img"), &image).unwrap();
            std::fs::write(dir.join("disk"), vec![9u8; 6_000_000]).unwrap();
            let mut from = std::fs::File::open(dir.join("a.img")).unwrap();
            let mut to = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(dir.join("disk"))
                .unwrap();
            let mut done = 0;
            let same = write_and_read_back(&mut from, &mut to, &mut |n| {
                done += n;
                Ok(())
            });
            assert_eq!(same.unwrap(), None);
            assert_eq!(done, 2 * image.len() as u64);
            let mut there = std::fs::read(dir.join("disk")).unwrap();
            assert!(
                there[..image.len()] == image[..] && there[image.len()..].iter().all(|b| *b == 9)
            );
            there[4_500_000] ^= 1;
            let at = first_difference(&mut &image[..], &mut &there[..], &mut |_| Ok(())).unwrap();
            assert_eq!(at, Some(4 << 20));
            // Stopped between two pieces.
            let mut pieces = 0;
            let ended = first_difference(&mut &image[..], &mut &image[..], &mut |_| {
                pieces += 1;
                Err(io::ErrorKind::Interrupted.into())
            });
            assert!(ended.is_err() && pieces == 1);
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A link put in a new file's place does not have what it leads to
    /// changed.
    #[cfg(target_os = "linux")]
    #[test]
    fn permissions_are_never_set_through_a_link() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("paritas-chmod-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("share")).unwrap();
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o7777;
        let secret = dir.join("secret");
        std::fs::write(&secret, "x").unwrap();
        std::fs::set_permissions(&secret, std::fs::Permissions::from_mode(0o600)).unwrap();
        std::os::unix::fs::symlink(&secret, dir.join("share/new")).unwrap();
        assert!(chmod_at(&dir.join("share/new"), 0o666).is_err());
        assert_eq!(mode(&secret), 0o600);
        std::fs::write(dir.join("share/file"), "x").unwrap();
        chmod_at(&dir.join("share/file"), 0o664).unwrap();
        assert_eq!(mode(&dir.join("share/file")), 0o664);
        chmod_at(&dir.join("share"), 0o2775).unwrap();
        assert_eq!(mode(&dir.join("share")), 0o2775);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The bin is cleared by when things were deleted, and links in it are
    /// removed, not followed.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_bin_is_cleared_by_age() {
        let dir = std::env::temp_dir().join(format!("paritas-bin-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let share = dir.join("media");
        std::fs::create_dir_all(&share).unwrap();
        assert_eq!(clear_bin(&share, None, &|| true).unwrap(), (0, 0), "no bin");
        std::fs::create_dir_all(share.join(".recycle/films/old")).unwrap();
        std::fs::create_dir_all(dir.join("outside")).unwrap();
        let day = 86_400;
        let t = now() as i64;
        let put = |rel: &str, days: i64| {
            let path = share.join(rel);
            std::fs::write(&path, "x").unwrap();
            let c = std::ffi::CString::new(path.to_str().unwrap()).unwrap();
            let at = libc::timespec {
                tv_sec: t - days * day,
                tv_nsec: 0,
            };
            // SAFETY: a valid C string and two times.
            let r = unsafe { libc::utimensat(libc::AT_FDCWD, c.as_ptr(), [at, at].as_ptr(), 0) };
            assert_eq!(r, 0);
        };
        put(".recycle/films/old/a", 40);
        put(".recycle/films/b", 10);
        put("kept", 400);
        std::fs::write(dir.join("outside/c"), "x").unwrap();
        std::os::unix::fs::symlink(dir.join("outside"), share.join(".recycle/link")).unwrap();
        let (files, _) = clear_bin(&share, Some(t - 30 * day), &|| true).unwrap();
        assert_eq!(files, 1);
        assert!(!share.join(".recycle/films/old/a").exists());
        assert!(share.join(".recycle/films/old").is_dir(), "folders stay");
        assert!(share.join(".recycle/films/b").exists());
        clear_bin(&share, None, &|| true).unwrap();
        assert_eq!(
            std::fs::read_dir(share.join(".recycle")).unwrap().count(),
            0
        );
        assert!(share.join("kept").exists() && dir.join("outside/c").exists());
        // A bin that is a link is not one.
        std::fs::remove_dir(share.join(".recycle")).unwrap();
        std::os::unix::fs::symlink(dir.join("outside"), share.join(".recycle")).unwrap();
        assert!(clear_bin(&share, None, &|| true).is_err());
        assert!(dir.join("outside/c").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_users_own_folder() {
        assert_eq!(own_folder("own/homes/anna"), Some(("homes", "anna")));
        for not in [
            "share/homes",
            "own/homes",
            "own/homes/",
            "own/homes/..",
            "own/../anna",
            "own/homes/anna/x",
        ] {
            assert_eq!(own_folder(not), None, "{not}");
        }
    }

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

    #[test]
    fn jobs_undone_once_and_kept() {
        let dir = std::env::temp_dir().join(format!("paritas-jobs-{}", std::process::id()));
        let file = dir.join("file-browser.json");
        let _ = std::fs::remove_dir_all(&dir);
        let jobs = FileJobs::new(Some(file.clone()));
        let at = |path: &str| Loc {
            place: "share/media".into(),
            path: path.into(),
        };
        jobs.record(
            OpKind::Rename,
            "Renaming a to b".into(),
            "a renamed to b".into(),
            vec![UndoStep::Back {
                from: at("b"),
                to: at("a"),
            }],
        );
        let (going, _) = jobs.start(OpKind::Delete, "Deleting c".into());
        jobs.update_saved(going, |j| {
            j.trash.push(Loc {
                place: "disk/1".into(),
                path: format!("{TRASH_DIR}/x"),
            })
        });
        jobs.upload_seen("share/media", ".paritas-upload-00");
        jobs.set_mounted("1234-ABCD", true);
        assert_eq!(jobs.trash_kept().len(), 1, "a job going keeps its trash");

        // Kept across a restart: a job going then is marked stopped.
        let again = FileJobs::new(Some(file.clone()));
        let list = again.list();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].state, JobState::Failed);
        assert_eq!(again.mounts(), ["1234-ABCD"]);
        assert!(again.stale_uploads().is_empty(), "seen a moment ago");
        let renamed = list[1].id;
        assert!(list[1].undo_until.is_some());
        let (steps, what) = again.take_undo(renamed).unwrap();
        assert_eq!((steps.len(), what.as_str()), (1, "Renaming a to b"));
        assert!(again.take_undo(renamed).is_err(), "once only");
        let (next, _) = again.start(OpKind::Copy, "Copying".into());
        assert!(next > renamed, "numbers go on after a restart");
        again.set_mounted("1234-ABCD", false);
        assert!(FileJobs::new(Some(file.clone())).mounts().is_empty());

        // Many jobs later, one that can still be undone is kept.
        again.record(
            OpKind::Rename,
            "Renaming d to e".into(),
            "d renamed to e".into(),
            vec![UndoStep::Back {
                from: at("e"),
                to: at("d"),
            }],
        );
        for n in 0..KEEP_FINISHED + 5 {
            again.record(
                OpKind::Rename,
                format!("job {n}"),
                "done".into(),
                Vec::new(),
            );
        }
        let list = again.list();
        assert!(list.iter().any(|j| j.what == "Renaming d to e"));
        assert!(!list.iter().any(|j| j.what == "job 0"), "the oldest go");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dates_and_url_names() {
        assert_eq!(civil(0), (1970, 1, 1, 0, 0, 0));
        assert_eq!(civil(1_765_000_000), (2025, 12, 6, 5, 46, 40));
        assert_eq!(civil(951_782_400), (2000, 2, 29, 0, 0, 0));
        assert_eq!(
            url_name("https://example.com/isos/debian%2013.iso?x=1#y"),
            "debian 13.iso"
        );
        assert_eq!(url_name("https://example.com/"), "download");
        assert_eq!(url_name("https://example.com"), "download");
        assert_eq!(url_name("http://example.com/a/..%2F..%2Fetc"), "download");
        assert_eq!(url_name("http://example.com/%zz"), "%zz");
        assert!(check_path(".paritas-trash/x").is_err());
        assert!(check_path("a/.paritas-trash").is_ok());
    }
}

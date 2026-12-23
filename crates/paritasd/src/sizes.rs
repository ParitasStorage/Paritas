//! How much each share holds, in all and on each disk: counted when asked
//! for, by a walk of the share's folder on one disk after another.
//!
//! What a folder holds is known to no filesystem: every file has to be looked
//! at. That takes from seconds to many minutes, and wakes disks that are spun
//! down, so it is never done unasked. It runs in the background, giving way
//! to everything else that uses the disks, and the last count is kept in
//! memory with its time.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// What a share holds in one place.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Held {
    /// The place: `disk 2`, or `cache`.
    pub place: String,
    /// Its files.
    pub files: u64,
    /// The room they take there, in bytes.
    pub bytes: u64,
}

/// What a share holds.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Size {
    /// When it was counted, in seconds since 1970.
    pub at: u64,
    /// Each place that has something of it.
    pub held: Vec<Held>,
    /// Folders that could not be read, so are left out.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub unread: u64,
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

impl Size {
    /// The room it takes in all, in bytes.
    pub fn bytes(&self) -> u64 {
        self.held.iter().map(|h| h.bytes).sum()
    }

    /// Its files in all.
    pub fn files(&self) -> u64 {
        self.held.iter().map(|h| h.files).sum()
    }
}

/// The counts, and the shares still to be counted.
#[derive(Debug, Default)]
pub struct Sizes(Mutex<State>);

#[derive(Debug, Default)]
struct State {
    /// The first is being counted.
    asked: VecDeque<String>,
    known: BTreeMap<String, Size>,
}

impl Sizes {
    /// Has `shares` counted, those not waiting for it already.
    pub fn ask(&self, shares: Vec<String>) {
        let mut state = self.0.lock().unwrap();
        for s in shares {
            if !state.asked.contains(&s) {
                state.asked.push_back(s);
            }
        }
    }

    /// The share to be counted next, if any was asked for.
    pub fn next(&self) -> Option<String> {
        self.0.lock().unwrap().asked.front().cloned()
    }

    /// Ends the count of `share`: with its size, or given up.
    pub fn end(&self, share: &str, size: Option<Size>) {
        let mut state = self.0.lock().unwrap();
        state.asked.retain(|s| s != share);
        if let Some(size) = size {
            state.known.insert(share.to_string(), size);
        }
    }

    /// Forgets the shares waiting to be counted: the array stops.
    pub fn give_up(&self) {
        self.0.lock().unwrap().asked.clear();
    }

    /// What `share` held when last counted, and whether it is being counted
    /// or waits for it.
    pub fn of(&self, share: &str) -> (Option<Size>, bool) {
        let state = self.0.lock().unwrap();
        (
            state.known.get(share).cloned(),
            state.asked.iter().any(|s| s == share),
        )
    }
}

/// Counts the files in the folder tree `root`, not following links nor
/// leaving its filesystem, as long as `go` says to go on. Gives the files,
/// the bytes they take on the disk and the folders that could not be read;
/// `None` if it was told to stop.
pub fn count(root: &Path, go: &dyn Fn() -> bool) -> Option<(u64, u64, u64)> {
    let (mut files, mut bytes, mut unread) = (0, 0, 0);
    let mut linked = HashSet::new();
    let device = std::fs::symlink_metadata(root).map(|m| place(&m).0).ok();
    let mut folders = vec![PathBuf::from(root)];
    while let Some(folder) = folders.pop() {
        let Ok(entries) = std::fs::read_dir(&folder) else {
            unread += 1;
            continue;
        };
        for entry in entries.flatten() {
            if !go() {
                return None;
            }
            // Of the entry itself, not of what a link points to. One that is
            // gone since is no part of it any more.
            let Ok(meta) = entry.metadata() else { continue };
            let (dev, inode, links, taken) = place(&meta);
            if meta.is_dir() {
                if Some(dev) == device {
                    folders.push(entry.path());
                }
                continue;
            }
            // A file with several names takes its room once.
            if links > 1 && !linked.insert(inode) {
                continue;
            }
            files += 1;
            bytes += taken;
        }
    }
    Some((files, bytes, unread))
}

/// A file's device, inode, number of names, and room on the disk.
#[cfg(unix)]
fn place(meta: &std::fs::Metadata) -> (u64, u64, u64, u64) {
    use std::os::unix::fs::MetadataExt;
    (meta.dev(), meta.ino(), meta.nlink(), meta.blocks() * 512)
}

#[cfg(not(unix))]
fn place(meta: &std::fs::Metadata) -> (u64, u64, u64, u64) {
    (0, 0, 1, meta.len())
}

/// Has this thread's reads wait for everyone else's, where the disk's
/// scheduler knows of it.
#[cfg(target_os = "linux")]
pub fn give_way() {
    const WHO_PROCESS: libc::c_long = 1;
    const CLASS_IDLE: libc::c_long = 3 << 13;
    // SAFETY: a plain system call on the calling thread (0).
    unsafe { libc::syscall(libc::SYS_ioprio_set, WHO_PROCESS, 0, CLASS_IDLE) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tree_is_counted() {
        let dir = std::env::temp_dir().join(format!("paritas-sizes-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("a/b")).unwrap();
        std::fs::write(dir.join("one"), vec![1; 100_000]).unwrap();
        std::fs::write(dir.join("a/b/two"), vec![2; 50_000]).unwrap();
        #[cfg(unix)]
        {
            // Another name, and a link to elsewhere.
            std::fs::hard_link(dir.join("one"), dir.join("a/again")).unwrap();
        }
        let (files, bytes, unread) = count(&dir, &|| true).unwrap();
        assert_eq!((files, unread), (2, 0));
        assert!((150_000..400_000).contains(&bytes), "{bytes}");
        assert_eq!(count(&dir, &|| false), None);
        assert_eq!(count(&dir.join("none"), &|| true), Some((0, 0, 1)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn asked_once_and_kept() {
        let sizes = Sizes::default();
        sizes.ask(vec!["media".into(), "backup".into()]);
        sizes.ask(vec!["media".into()]);
        assert_eq!(sizes.next().as_deref(), Some("media"));
        assert_eq!(sizes.of("media"), (None, true));
        let held = |place: &str, files, bytes| Held {
            place: place.into(),
            files,
            bytes,
        };
        let size = Size {
            at: 5,
            held: vec![held("disk 1", 2, 10), held("disk 2", 3, 20)],
            unread: 0,
        };
        assert_eq!((size.files(), size.bytes()), (5, 30));
        sizes.end("media", Some(size.clone()));
        assert_eq!(sizes.of("media"), (Some(size), false));
        assert_eq!(sizes.next().as_deref(), Some("backup"));
        sizes.give_up();
        assert_eq!(sizes.next(), None);
    }
}

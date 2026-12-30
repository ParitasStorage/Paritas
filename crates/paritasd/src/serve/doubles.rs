//! Files of a share that are on two data disks.
//!
//! Until 0.9.12 a power cut while the mover ran, or while a disk was emptied,
//! could leave a file in two places, and the next run put it on a third. The
//! share shows the one on the first disk, and changes go there: the other is
//! out of date from then on, and is what is left when the first disk is
//! gone. This looks for them, once by itself after the update to 0.9.13 and
//! whenever asked. Nothing is removed unless asked, as somebody may have put
//! a file on two disks on purpose; and then only what is the same to the
//! last byte.

use super::*;
use crate::control::DoublesInfo;
use crate::shares::host_path;
use std::collections::BTreeSet;
use std::ffi::OsString;

/// The most files named; the rest are counted.
const NAMED: usize = 1000;
/// Kept beside the shares once it was looked by itself.
const LOOKED: &str = "doubles-looked";

/// The names in the folder `rel` of `root`: its folders, and what else there
/// is. Nothing if it is not there.
fn names(root: &Path, rel: &Path) -> (BTreeSet<OsString>, BTreeSet<OsString>) {
    let (mut folders, mut files) = (BTreeSet::new(), BTreeSet::new());
    let Ok(folder) = crate::cache::Folder::open(root, rel) else {
        return (folders, files);
    };
    for e in std::fs::read_dir(folder.at("."))
        .into_iter()
        .flatten()
        .flatten()
    {
        match e.file_type() {
            Ok(t) if t.is_dir() => folders.insert(e.file_name()),
            _ => files.insert(e.file_name()),
        };
    }
    (folders, files)
}

/// Calls `found` with each file that several of `roots` have, and with which
/// of them; ends when it says `false`.
fn walk(roots: &[PathBuf], found: &mut dyn FnMut(&Path, &[usize]) -> bool) {
    let mut todo = vec![(PathBuf::new(), (0..roots.len()).collect::<Vec<_>>())];
    while let Some((rel, on)) = todo.pop() {
        let all: Vec<_> = on.iter().map(|n| (*n, names(&roots[*n], &rel))).collect();
        let mut folders: BTreeMap<&OsString, Vec<usize>> = BTreeMap::new();
        let mut files: BTreeMap<&OsString, Vec<usize>> = BTreeMap::new();
        for (n, (its_folders, its_files)) in &all {
            for name in its_folders {
                folders.entry(name).or_default().push(*n);
            }
            for name in its_files {
                files.entry(name).or_default().push(*n);
            }
        }
        for (name, on) in files.iter().filter(|(_, on)| on.len() > 1) {
            if !found(&rel.join(name), on) {
                return;
            }
        }
        // A folder that one disk only has cannot have any.
        for (name, on) in folders.into_iter().filter(|(_, on)| on.len() > 1) {
            if name != crate::exports::BIN {
                todo.push((rel.join(name), on));
            }
        }
    }
}

impl Shared<'_> {
    /// Answers [`Request::Doubles`].
    pub(super) fn doubles(&self, action: &str) -> Response {
        let mut info = self.doubles.lock().unwrap();
        match action {
            "find" | "clean" if info.running => Response::Error("it is looking already".into()),
            "find" | "clean" => {
                *info = DoublesInfo {
                    running: true,
                    cleaning: action == "clean",
                    ..DoublesInfo::default()
                };
                self.doubles_wanted.store(true, Ordering::SeqCst);
                Response::Doubles(info.clone())
            }
            "show" => Response::Doubles(info.clone()),
            other => Response::Error(format!("{other}: not known")),
        }
    }

    /// Looks for them, if asked to, or once by itself a while after a start.
    pub(super) fn look_for_doubles(&self, by_itself: bool) {
        let mark = self.shares_file.with_file_name(LOOKED);
        let asked = self.doubles_wanted.swap(false, Ordering::SeqCst);
        if !asked && (!by_itself || mark.exists() || self.emptying().is_some()) {
            return;
        }
        let clean = asked && self.doubles.lock().unwrap().cleaning;
        self.doubles.lock().unwrap().running = true;
        let whole = self.compare_disks(clean);
        let info = {
            let mut info = self.doubles.lock().unwrap();
            info.running = false;
            info.whole = whole;
            info.clone()
        };
        if asked || !whole {
            return;
        }
        if let Err(e) = std::fs::write(&mark, "looked\n") {
            eprintln!("paritasd: {}: {e}", mark.display());
        }
        if info.same + info.different > 0 {
            self.options.notifier.notify(
                crate::notify::Level::Warning,
                "Some files are on two disks".to_string(),
                format!(
                    "{} file(s) of the shares are on more than one data disk: {}. The cause may be \
                     a power cut while the mover ran, with a version before 0.9.13. No file is \
                     lost. The share shows the one on the first of the disks, and the other may \
                     be out of date. `paritas share doubles` lists them, and `paritas share \
                     doubles --clean` removes the second one where both are the same.",
                    info.same + info.different,
                    info.files
                        .iter()
                        .take(5)
                        .cloned()
                        .collect::<Vec<_>>()
                        .join("; ")
                ),
            );
        }
    }

    /// Goes over every share; whether it came to the end.
    fn compare_disks(&self, clean: bool) -> bool {
        let stop = || self.stop.load(Ordering::SeqCst) || self.finished.load(Ordering::SeqCst);
        for (share, _) in self.share_configs().unwrap_or_default() {
            // In the order in which the share looks for a file.
            let disks = self.mounted_disks();
            let roots: Vec<PathBuf> = disks
                .iter()
                .map(|(_, point)| host_path(&point.join(&share.name)))
                .collect();
            walk(&roots, &mut |rel, on| {
                if stop() {
                    return false;
                }
                for other in &on[1..] {
                    let (first, second) = (&roots[on[0]], &roots[*other]);
                    let ended = {
                        let _turn = self.moving.lock().unwrap();
                        crate::cache::end_double(first, second, rel, clean, &stop)
                    };
                    let name = |n: usize| member_name(Member::Data(disks[n].0));
                    let (a, b) = (name(on[0]), name(*other));
                    let at = format!("{}/{}", share.name, rel.display());
                    let mut info = self.doubles.lock().unwrap();
                    let (line, count) = match ended {
                        // Gone meanwhile: moved, or deleted.
                        Ok(None) => continue,
                        Ok(Some(crate::cache::Double::Removed(bytes))) => {
                            info.removed += 1;
                            info.freed += bytes;
                            continue;
                        }
                        Ok(Some(crate::cache::Double::Same)) => {
                            (format!("{at}: {a} and {b}, alike"), &mut info.same)
                        }
                        Ok(Some(crate::cache::Double::Different)) => (
                            format!("{at}: {a} (the one in the share) and {b}, different"),
                            &mut info.different,
                        ),
                        Ok(Some(crate::cache::Double::Later(why))) => {
                            (format!("{at}: {a} and {b}, {why}"), &mut info.same)
                        }
                        Err(e) => (format!("{at}: {a} and {b}: {e}"), &mut info.different),
                    };
                    *count += 1;
                    if info.files.len() < NAMED {
                        info.files.push(line);
                    }
                }
                true
            });
        }
        !stop()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_several_disks_have() {
        let dir = std::env::temp_dir().join(format!("paritas-doubles-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let roots: Vec<PathBuf> = (0..3).map(|n| dir.join(n.to_string())).collect();
        for (n, files) in [
            (0, &["a/x", "a/b/y", "only", ".recycle/r"][..]),
            (1, &["a/x", "a/z", ".recycle/r"][..]),
            (2, &["a/x", "a/b/y"][..]),
        ] {
            for f in files {
                let f = roots[n].join(f);
                std::fs::create_dir_all(f.parent().unwrap()).unwrap();
                std::fs::write(f, "").unwrap();
            }
        }
        let mut found = Vec::new();
        walk(&roots, &mut |rel, on| {
            found.push((rel.to_owned(), on.to_vec()));
            true
        });
        found.sort();
        assert_eq!(
            found,
            [
                (PathBuf::from("a/b/y"), vec![0, 2]),
                (PathBuf::from("a/x"), vec![0, 1, 2]),
            ]
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

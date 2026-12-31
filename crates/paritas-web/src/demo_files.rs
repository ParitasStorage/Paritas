//! The demo's files: a made-up tree in memory, for the file browser.
//! Folders can be made, renamed, copied, moved and deleted; files can be
//! downloaded (their contents made up) but not uploaded. What is deleted
//! goes to a hidden place, `trash`, to undo.

use paritasd::files::{
    Conflict, EntryKind, FileEntry, FileJob, FileJobs, FileOp, FileRoot, JobState, Loc, OpKind,
    TRASH_DIR, UndoStep, check_name, check_path, keep_both_name,
};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Mutex;

const GIB: u64 = 1 << 30;

/// A file's size, or a folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Node {
    Dir,
    File(u64),
}

/// The demo's places and their trees.
#[derive(Debug)]
pub struct DemoFiles {
    /// Every entry, by place and path ("share/media", "films/a.mkv").
    tree: Mutex<BTreeMap<(String, String), (Node, i64)>>,
    pub jobs: std::sync::Arc<FileJobs>,
    /// Whether the unassigned disk is mounted to browse.
    mounted: Mutex<bool>,
}

/// The demo's unassigned disk holding data.
pub const DEMO_DATA_DISK: &str = "/dev/sdi";

/// When the made-up files were last changed.
const WHEN: i64 = 1_765_000_000;

impl Default for DemoFiles {
    fn default() -> DemoFiles {
        let mut tree = BTreeMap::new();
        let mut add = |place: &str, path: &str, node: Node| {
            tree.insert((place.to_string(), path.to_string()), (node, WHEN));
        };
        for (place, entries) in [
            (
                "share/media",
                &[
                    ("films", Node::Dir),
                    (
                        "films/A Walk in the Hills (2019).mkv",
                        Node::File(4 * GIB + 210_000_000),
                    ),
                    ("films/Night Train.mp4", Node::File(2 * GIB + 70_000_000)),
                    ("music", Node::Dir),
                    ("music/Quartet in G.flac", Node::File(41_000_000)),
                    ("photos", Node::Dir),
                    ("photos/2024", Node::Dir),
                    ("photos/2024/harbour.jpg", Node::File(5_400_000)),
                    ("photos/2024/garden.jpg", Node::File(4_900_000)),
                    ("readme.txt", Node::File(1_200)),
                    (".recycle", Node::Dir),
                    (".recycle/photos", Node::Dir),
                    (".recycle/photos/2024", Node::Dir),
                    (".recycle/photos/2024/lake.jpg", Node::File(6_100_000)),
                    (".recycle/notes.txt", Node::File(800)),
                ][..],
            ),
            (
                "share/backup",
                &[
                    ("laptop", Node::Dir),
                    ("laptop/2026-12-01.tar", Node::File(38 * GIB)),
                    ("phone", Node::Dir),
                ][..],
            ),
            (
                "disk/1",
                &[
                    ("media", Node::Dir),
                    ("media/films", Node::Dir),
                    (
                        "media/films/Night Train.mp4",
                        Node::File(2 * GIB + 70_000_000),
                    ),
                    ("backup", Node::Dir),
                ][..],
            ),
            (
                "unassigned/OLD_LAPTOP",
                &[
                    ("Documents", Node::Dir),
                    ("Documents/taxes-2023.pdf", Node::File(310_000)),
                    ("Pictures", Node::Dir),
                ][..],
            ),
            (
                "remote/Old NAS Films",
                &[
                    ("Classics", Node::Dir),
                    ("Classics/Harbour Lights.mkv", Node::File(4 * GIB)),
                    ("list.txt", Node::File(2_300)),
                ][..],
            ),
        ] {
            for (path, node) in entries {
                add(place, path, *node);
            }
        }
        // The snapshots of media: as it is, and with what was deleted since.
        let mut then: Vec<(String, Node)> = tree
            .iter()
            .filter(|((place, path), _)| place == "share/media" && !path.starts_with(".recycle"))
            .map(|((_, path), (node, _))| (path.clone(), *node))
            .collect();
        then.push((
            "photos/2024/before-the-storm.jpg".into(),
            Node::File(6_100_000),
        ));
        for time in crate::demo_snapshots::times() {
            let at = paritasd::snapshots::name_of(time);
            let mut keep = |path: String, node| {
                let place = "snapshots/media".to_string();
                tree.insert((place, path), (node, WHEN));
            };
            keep(at.clone(), Node::Dir);
            for (path, node) in &then {
                keep(format!("{at}/{path}"), *node);
            }
        }
        DemoFiles {
            tree: Mutex::new(tree),
            jobs: std::sync::Arc::new(FileJobs::default()),
            mounted: Mutex::new(true),
        }
    }
}

fn parent_of(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(p, _)| p)
}

fn name_of(path: &str) -> &str {
    path.rsplit_once('/').map_or(path, |(_, n)| n)
}

fn join(dir: &str, name: &str) -> String {
    if dir.is_empty() {
        name.to_string()
    } else {
        format!("{dir}/{name}")
    }
}

impl DemoFiles {
    pub fn roots(&self) -> Vec<FileRoot> {
        let root = |place: &str, label: &str, fs: &str, bytes: u64, free: u64| FileRoot {
            place: place.into(),
            label: label.into(),
            path: PathBuf::from(match place.split_once('/') {
                Some(("share", n)) => format!("/mnt/user/{n}"),
                Some(("snapshots", n)) => format!("/mnt/snapshots/{n}"),
                Some(("disk", n)) => format!("/mnt/disk{n}"),
                Some(("remote", n)) => format!("/mnt/remotes/{n}"),
                Some((_, n)) => format!("/mnt/disks/{n}"),
                None => String::new(),
            }),
            fs: fs.into(),
            device: place
                .starts_with("unassigned/")
                .then(|| format!("{DEMO_DATA_DISK}1").into()),
            disk: place
                .starts_with("unassigned/")
                .then(|| DEMO_DATA_DISK.into()),
            bytes,
            free,
            read_only: place.starts_with("remote/"),
        };
        let mut out = vec![
            root(
                "share/backup",
                "backup",
                "fuse.mergerfs",
                16_000 * GIB,
                9_100 * GIB,
            ),
            root(
                "share/media",
                "media",
                "fuse.mergerfs",
                16_000 * GIB,
                9_100 * GIB,
            ),
            root(
                "snapshots/media",
                "media: Snapshots",
                "fuse.mergerfs",
                16_000 * GIB,
                9_100 * GIB,
            ),
            root("disk/1", "Disk 1", "xfs", 8_000 * GIB, 4_300 * GIB),
        ];
        if *self.mounted.lock().unwrap() {
            out.push(root(
                "unassigned/OLD_LAPTOP",
                "OLD_LAPTOP",
                "ntfs3",
                500 * GIB,
                120 * GIB,
            ));
        }
        out.push(root("remote/Old NAS Films", "Old NAS Films", "cifs", 0, 0));
        out
    }

    /// Mounts the demo's unassigned disk, or unmounts it.
    pub fn mount(&self, disk: &std::path::Path, on: bool) -> Result<String, String> {
        if disk != std::path::Path::new(DEMO_DATA_DISK) {
            return Err(format!("{}: nothing to browse on it", disk.display()));
        }
        let mut m = self.mounted.lock().unwrap();
        if *m == on {
            return Err(format!(
                "{} is {} already",
                disk.display(),
                if on { "mounted" } else { "not mounted" }
            ));
        }
        *m = on;
        Ok(if on {
            format!("{} mounted at /mnt/disks/OLD_LAPTOP", disk.display())
        } else {
            format!("{} unmounted", disk.display())
        })
    }

    fn place(&self, place: &str) -> Result<(), String> {
        if paritasd::files::own_folder(place).is_some()
            || self.roots().iter().any(|r| r.place == place)
        {
            Ok(())
        } else {
            Err(format!("{place} is not mounted"))
        }
    }

    fn is_dir(tree: &BTreeMap<(String, String), (Node, i64)>, place: &str, path: &str) -> bool {
        path.is_empty()
            || tree
                .get(&(place.into(), path.into()))
                .is_some_and(|(n, _)| *n == Node::Dir)
    }

    pub fn list(&self, place: &str, path: &str) -> Result<Vec<FileEntry>, String> {
        self.place(place)?;
        let rel = check_path(path)?.to_string_lossy().replace('\\', "/");
        let tree = self.tree.lock().unwrap();
        if !Self::is_dir(&tree, place, &rel) {
            return Err(format!("{rel}: not found (moved or removed?)"));
        }
        let mut out: Vec<FileEntry> = tree
            .iter()
            .filter(|((p, path), _)| p == place && parent_of(path) == rel && !path.is_empty())
            .map(|((_, path), (node, when))| FileEntry {
                name: name_of(path).into(),
                kind: if *node == Node::Dir {
                    EntryKind::Dir
                } else {
                    EntryKind::File
                },
                bytes: match node {
                    Node::File(b) => *b,
                    Node::Dir => 0,
                },
                modified: *when,
            })
            .collect();
        out.sort_by(|a, b| {
            (b.kind == EntryKind::Dir)
                .cmp(&(a.kind == EntryKind::Dir))
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        Ok(out)
    }

    pub fn make_folder(&self, place: &str, path: &str, name: &str) -> Result<String, String> {
        self.place(place)?;
        check_name(name)?;
        let rel = check_path(path)?.to_string_lossy().replace('\\', "/");
        let mut tree = self.tree.lock().unwrap();
        if !Self::is_dir(&tree, place, &rel) {
            return Err(format!("{rel}: not found"));
        }
        let key = (place.to_string(), join(&rel, name));
        if tree.contains_key(&key) {
            return Err(format!("{name}: something has that name already"));
        }
        tree.insert(key, (Node::Dir, now()));
        Ok(format!("folder {name} made"))
    }

    /// Moves `from` (and all under it) to `to`, both in `place`s.
    fn relocate(
        tree: &mut BTreeMap<(String, String), (Node, i64)>,
        from: (&str, &str),
        to: (&str, &str),
        keep: bool,
    ) -> u64 {
        let under: Vec<((String, String), (Node, i64))> = tree
            .iter()
            .filter(|((p, path), _)| {
                p == from.0 && (path == from.1 || path.starts_with(&format!("{}/", from.1)))
            })
            .map(|(k, v)| (k.clone(), *v))
            .collect();
        let mut items = 0;
        for ((_, path), v) in under {
            if !keep {
                tree.remove(&(from.0.to_string(), path.clone()));
            }
            let rest = &path[from.1.len()..];
            tree.insert((to.0.to_string(), format!("{}{rest}", to.1)), v);
            items += 1;
        }
        items
    }

    pub fn rename(
        &self,
        who: Option<&str>,
        place: &str,
        path: &str,
        name: &str,
    ) -> Result<String, String> {
        self.place(place)?;
        check_name(name)?;
        let rel = check_path(path)?.to_string_lossy().replace('\\', "/");
        if rel.is_empty() {
            return Err("this place itself cannot be renamed".into());
        }
        let mut tree = self.tree.lock().unwrap();
        if !tree.contains_key(&(place.into(), rel.clone())) {
            return Err(format!("{rel}: not found"));
        }
        let to = join(parent_of(&rel), name);
        if tree.contains_key(&(place.into(), to.clone())) {
            return Err(format!("{name}: something has that name already"));
        }
        Self::relocate(&mut tree, (place, &rel), (place, &to), false);
        let message = format!("{} renamed to {name}", name_of(&rel));
        drop(tree);
        let loc = |path: &str| Loc {
            place: place.into(),
            path: path.into(),
        };
        self.jobs.record(
            OpKind::Rename,
            format!("Renaming {} to {name}", name_of(&rel)),
            message.clone(),
            vec![UndoStep::Back {
                from: loc(&to),
                to: loc(&rel),
            }],
        );
        let id = self.jobs.list().first().map_or(0, |j| j.id);
        self.jobs.update(id, |j| j.by = who.map(String::from));
        Ok(message)
    }

    /// Undoes job `id`.
    /// Puts `items` of share `share`'s recycle bin back.
    pub fn put_back(&self, share: &str, items: &[String]) -> Result<String, String> {
        let place = format!("share/{share}");
        let bin = format!("{}/", paritasd::exports::BIN);
        let mut tree = self.tree.lock().unwrap();
        let mut back = 0;
        for item in items {
            if !item.starts_with(&bin) {
                return Err(format!("{item} is not in the recycle bin"));
            }
            let under = format!("{item}/");
            let found: Vec<(String, (Node, i64))> = tree
                .iter()
                .filter(|((p, path), _)| *p == place && (path == item || path.starts_with(&under)))
                .map(|((_, path), node)| (path.clone(), *node))
                .collect();
            for (path, node) in found {
                let to = path[bin.len()..].to_string();
                back += u32::from(node.0 != Node::Dir);
                tree.remove(&(place.clone(), path));
                tree.entry((place.clone(), to)).or_insert(node);
            }
        }
        Ok(format!("{back} file(s) put back"))
    }

    /// Empties share `share`'s recycle bin.
    pub fn empty_bin(&self, share: &str) -> Result<String, String> {
        let place = format!("share/{share}");
        let bin = format!("{}/", paritasd::exports::BIN);
        let mut tree = self.tree.lock().unwrap();
        let before = tree.len();
        tree.retain(|(p, path), _| *p != place || !path.starts_with(&bin));
        Ok(format!(
            "the recycle bin of {share} is empty: {} given back",
            before - tree.len()
        ))
    }

    /// Undoes job `id`.
    pub fn undo(&self, who: Option<&str>, id: u64) -> Result<String, String> {
        let (steps, what) = self.jobs.take_undo(id)?;
        let what = format!("Undoing: {what}");
        let (undo_id, _) = self.jobs.start(OpKind::Undo, what.clone());
        self.jobs.update(undo_id, |j| j.by = who.map(String::from));
        let mut tree = self.tree.lock().unwrap();
        let mut failed = Vec::new();
        let mut done = 0;
        for step in steps.iter().rev() {
            match step {
                UndoStep::Back { from, to } => {
                    if tree.contains_key(&(to.place.clone(), to.path.clone())) {
                        failed.push(format!("{}: something has that name again", to.path));
                    } else {
                        done += Self::relocate(
                            &mut tree,
                            (&from.place, &from.path),
                            (&to.place, &to.path),
                            false,
                        );
                    }
                }
                UndoStep::Remove { at } => {
                    let keys: Vec<_> = tree
                        .keys()
                        .filter(|(p, path)| {
                            p == &at.place
                                && (path == &at.path || path.starts_with(&format!("{}/", at.path)))
                        })
                        .cloned()
                        .collect();
                    done += keys.len() as u64;
                    for k in keys {
                        tree.remove(&k);
                    }
                }
            }
        }
        self.jobs.update(undo_id, |j| {
            j.items_done = done;
            j.items_total = done;
        });
        if failed.is_empty() {
            self.jobs.end(undo_id, JobState::Done, "undone".into());
        } else {
            self.jobs.end(
                undo_id,
                JobState::Failed,
                format!("undone in part: {}", failed.join("; ")),
            );
        }
        Ok(format!("{what} (job {undo_id})"))
    }

    /// The disks holding `path` of `place`: in the demo, Disk 1 for what
    /// it has, and a Disk 2 made up for the rest.
    pub fn locate(&self, place: &str, path: &str) -> Result<Vec<FileRoot>, String> {
        let rel = check_path(path)?.to_string_lossy().replace('\\', "/");
        let tree = self.tree.lock().unwrap();
        if !tree.contains_key(&(place.to_string(), rel.clone())) {
            return Err(format!("{rel}: not found"));
        }
        let Some(share) = place.strip_prefix("share/") else {
            return Ok(self
                .roots()
                .into_iter()
                .filter(|r| r.place == place)
                .collect());
        };
        let on_disk1 = tree.contains_key(&("disk/1".to_string(), join(share, &rel)));
        let mut out: Vec<FileRoot> = self
            .roots()
            .into_iter()
            .filter(|r| r.place == "disk/1" && on_disk1)
            .collect();
        let has_others = tree
            .get(&(place.to_string(), rel.clone()))
            .is_some_and(|(n, _)| *n == Node::Dir)
            || !on_disk1;
        if has_others {
            out.push(FileRoot {
                place: "disk/2".into(),
                label: "Disk 2".into(),
                path: "/mnt/disk2".into(),
                fs: "xfs".into(),
                device: None,
                disk: None,
                bytes: 8_000 * GIB,
                free: 4_800 * GIB,
                read_only: false,
            });
        }
        Ok(out)
    }

    pub fn op(&self, who: Option<&str>, op: FileOp) -> Result<String, String> {
        self.place(&op.place)?;
        if op.items.is_empty() {
            return Err("choose something first".into());
        }
        let to_place = op.to_place.clone().unwrap_or_else(|| op.place.clone());
        let to_rel = check_path(&op.to_path)?
            .to_string_lossy()
            .replace('\\', "/");
        let mut tree = self.tree.lock().unwrap();
        let mut items = Vec::new();
        for item in &op.items {
            let rel = check_path(item)?.to_string_lossy().replace('\\', "/");
            if !tree.contains_key(&(op.place.clone(), rel.clone())) {
                return Err(format!("{rel}: not found"));
            }
            items.push(rel);
        }
        if op.kind != OpKind::Delete {
            self.place(&to_place)?;
            if !Self::is_dir(&tree, &to_place, &to_rel) {
                return Err(format!("{to_rel}: not found"));
            }
            if op.conflict == Conflict::Refuse {
                let taken: Vec<&str> = items
                    .iter()
                    .map(|r| name_of(r))
                    .filter(|n| tree.contains_key(&(to_place.clone(), join(&to_rel, n))))
                    .collect();
                if !taken.is_empty() {
                    return Err(format!("taken where they go: {}", taken.join(", ")));
                }
            }
        }
        let verb = match op.kind {
            OpKind::Copy => "Copying",
            OpKind::Move => "Moving",
            OpKind::Delete => "Deleting",
            _ => return Err("copy, move or delete only".into()),
        };
        let to = match op.kind {
            OpKind::Delete => String::new(),
            _ => format!(
                " to {}{}",
                to_place.split_once('/').map_or(&*to_place, |(_, n)| n),
                if to_rel.is_empty() {
                    String::new()
                } else {
                    format!("/{to_rel}")
                }
            ),
        };
        let what = format!(
            "{verb} {}{to}",
            if items.len() == 1 {
                name_of(&items[0]).to_string()
            } else {
                format!("{} items", items.len())
            }
        );
        let (id, _) = self.jobs.start(op.kind, what.clone());
        self.jobs.update(id, |j| j.by = who.map(String::from));
        let mut skipped = Vec::new();
        let mut done = 0;
        let mut undo = Vec::new();
        let loc = |place: &str, path: &str| Loc {
            place: place.into(),
            path: path.into(),
        };
        for (k, rel) in items.iter().enumerate() {
            match op.kind {
                OpKind::Delete if !op.permanent => {
                    let kept = format!("{TRASH_DIR}/{id}/{k}");
                    done += Self::relocate(&mut tree, (&op.place, rel), ("trash", &kept), false);
                    undo.push(UndoStep::Back {
                        from: loc("trash", &kept),
                        to: loc(&op.place, rel),
                    });
                }
                OpKind::Delete => {
                    let keys: Vec<_> = tree
                        .keys()
                        .filter(|(p, path)| {
                            p == &op.place && (path == rel || path.starts_with(&format!("{rel}/")))
                        })
                        .cloned()
                        .collect();
                    done += keys.len() as u64;
                    for k in keys {
                        tree.remove(&k);
                    }
                }
                OpKind::Copy | OpKind::Move => {
                    let base = name_of(rel).to_string();
                    let mut target = base.clone();
                    let mut n = 0;
                    while tree.contains_key(&(to_place.clone(), join(&to_rel, &target))) {
                        if op.conflict == Conflict::Skip {
                            skipped.push(format!("{base} (the name is taken there)"));
                            target.clear();
                            break;
                        }
                        n += 1;
                        target = keep_both_name(&base, n);
                    }
                    if target.is_empty() {
                        continue;
                    }
                    let made = join(&to_rel, &target);
                    done += Self::relocate(
                        &mut tree,
                        (&op.place, rel),
                        (&to_place, &made),
                        op.kind == OpKind::Copy,
                    );
                    undo.push(if op.kind == OpKind::Copy {
                        UndoStep::Remove {
                            at: loc(&to_place, &made),
                        }
                    } else {
                        UndoStep::Back {
                            from: loc(&to_place, &made),
                            to: loc(&op.place, rel),
                        }
                    });
                }
                _ => {}
            }
        }
        self.jobs.update(id, |j: &mut FileJob| {
            j.items_total = done;
            j.items_done = done;
            j.skipped = skipped;
            j.undo = undo;
        });
        self.jobs.end(
            id,
            JobState::Done,
            format!("{done} item(s) done (demo: nothing on a disk changed)"),
        );
        Ok(format!("{what} (job {id})"))
    }

    pub fn jobs(&self) -> Vec<FileJob> {
        self.jobs.list()
    }

    pub fn cancel(&self, id: u64) -> Result<String, String> {
        self.jobs.cancel(id)
    }

    /// A file's made-up contents: its name, said again up to its size (at
    /// most a MiB).
    pub fn contents(&self, place: &str, path: &str) -> Result<(String, Vec<u8>), String> {
        let rel = check_path(path)?.to_string_lossy().replace('\\', "/");
        let tree = self.tree.lock().unwrap();
        match tree.get(&(place.to_string(), rel.clone())) {
            Some((Node::File(size), _)) => {
                let line = format!("A made-up file in the Paritas demo: {rel}\n");
                let want = (*size).min(1 << 20) as usize;
                let body: Vec<u8> = line.bytes().cycle().take(want).collect();
                Ok((name_of(&rel).to_string(), body))
            }
            Some(_) => Err(format!("{rel}: not a file")),
            None => Err(format!("{rel}: not found")),
        }
    }
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bin_gives_back() {
        let f = DemoFiles::default();
        assert!(f.put_back("media", &["films".into()]).is_err());
        let back = f.put_back("media", &[".recycle/photos".into()]).unwrap();
        assert!(back.starts_with("1 file"), "{back}");
        let year = f.list("share/media", "photos/2024").unwrap();
        assert!(year.iter().any(|e| e.name == "lake.jpg") && year.len() == 3);
        f.empty_bin("media").unwrap();
        assert!(f.list("share/media", ".recycle").unwrap().is_empty());
    }

    #[test]
    fn a_made_up_tree() {
        let f = DemoFiles::default();
        let top = f.list("share/media", "").unwrap();
        assert_eq!(top[0].name, ".recycle");
        assert_eq!(top[1].name, "films");
        assert_eq!(top.last().unwrap().name, "readme.txt");
        f.make_folder("share/media", "", "new").unwrap();
        assert!(f.make_folder("share/media", "", "new").is_err());
        f.rename(None, "share/media", "new", "newer").unwrap();
        let op = |kind, items: &[&str], to: &str, conflict| FileOp {
            kind,
            place: "share/media".into(),
            items: items.iter().map(|s| s.to_string()).collect(),
            to_place: None,
            to_path: to.into(),
            conflict,
            permanent: false,
        };
        f.op(
            None,
            op(OpKind::Copy, &["readme.txt"], "newer", Conflict::Refuse),
        )
        .unwrap();
        assert!(
            f.op(
                None,
                op(OpKind::Copy, &["readme.txt"], "newer", Conflict::Refuse)
            )
            .is_err()
        );
        f.op(
            None,
            op(OpKind::Copy, &["readme.txt"], "newer", Conflict::KeepBoth),
        )
        .unwrap();
        let names: Vec<String> = f
            .list("share/media", "newer")
            .unwrap()
            .into_iter()
            .map(|e| e.name)
            .collect();
        assert_eq!(names, ["readme (1).txt", "readme.txt"]);
        f.op(
            None,
            op(OpKind::Move, &["photos"], "newer", Conflict::Refuse),
        )
        .unwrap();
        assert_eq!(f.list("share/media", "newer/photos/2024").unwrap().len(), 2);
        f.op(None, op(OpKind::Delete, &["newer"], "", Conflict::Refuse))
            .unwrap();
        assert!(f.list("share/media", "newer").is_err());
        // The rename and the four jobs; the deletion is undone.
        let jobs = f.jobs();
        assert_eq!(jobs.len(), 5);
        assert!(jobs.iter().all(|j| j.undo_until.is_some()));
        f.undo(None, jobs[0].id).unwrap();
        assert_eq!(f.list("share/media", "newer/photos/2024").unwrap().len(), 2);
        assert!(f.undo(None, jobs[0].id).is_err(), "undone once only");
        // The move undone: the photos are back.
        f.undo(None, jobs[1].id).unwrap();
        assert_eq!(f.list("share/media", "photos/2024").unwrap().len(), 2);
        let disks = f.locate("share/media", "films/Night Train.mp4").unwrap();
        assert_eq!(disks[0].place, "disk/1");
        assert!(f.contents("share/media", "readme.txt").unwrap().1.len() == 1200);
        assert!(f.list("share/nothing", "").is_err());
    }
}

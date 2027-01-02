//! Which files lie where a disk's bytes are lost or wrong: what makes a
//! position on a disk mean something to people.

use crate::check::Found;
use crate::docker::Programs;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// The most files named, and the most looked for.
const MOST_FILES: usize = 100;
const MOST_INODES: usize = 1000;

/// A file where parity disagreed with the data.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileAt {
    /// Where it is: `/mnt/disk2/photos/a.jpg`.
    pub path: String,
    /// Its disk, by name.
    pub disk: String,
    /// Whether it is the file that was found wrong: otherwise it is one of
    /// several on the disks there, or parity is wrong and none of them.
    pub sure: bool,
}

/// The files where a check found mismatches.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Files {
    /// They, those found wrong first.
    pub files: Vec<FileAt>,
    /// Whether there are more.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub more: bool,
    /// The disks whose files could not be looked up, with why.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unknown: Vec<String>,
}

/// The files of the filesystem mounted at `mount` (XFS or ext4) that use any
/// of `ranges`, bytes of its device: found with `xfs_io`'s fsmap, which
/// needs XFS's reverse map, there by default.
pub fn files_using(mount: &Path, ranges: &[[u64; 2]]) -> Result<Vec<PathBuf>, String> {
    files_with(&*crate::docker::system_programs(), mount, ranges)
}

/// Whether what is mounted at `mount` is a disk that is encrypted.
fn is_encrypted(mount: &Path) -> bool {
    let mounts = std::fs::read_to_string("/proc/1/mountinfo").unwrap_or_default();
    mounts.lines().any(|line| {
        let Some((before, after)) = line.split_once(" - ") else {
            return false;
        };
        let point = before.split(' ').nth(4).map(crate::fs::unescape);
        let from = after.split(' ').nth(1).unwrap_or_default();
        let from = crate::crypt::named(Path::new(from));
        let from = from.strip_prefix("/dev/mapper").ok().and_then(Path::to_str);
        point.is_some_and(|p| Path::new(&p) == mount) && from.is_some_and(crate::crypt::is_ours)
    })
}

fn files_with(
    programs: &dyn Programs,
    mount: &Path,
    ranges: &[[u64; 2]],
) -> Result<Vec<PathBuf>, String> {
    let at = mount.to_string_lossy();
    let mut inodes = BTreeSet::new();
    // On an encrypted disk, the filesystem begins after the header.
    let before = match is_encrypted(mount) {
        true => crate::crypt::DATA_OFFSET,
        false => 0,
    };
    for [a, b] in ranges {
        let (a, b) = (a.saturating_sub(before), b.saturating_sub(before));
        if a == b {
            continue;
        }
        // In 512-byte units, both ends included.
        let query = format!("fsmap -d {} {}", a / 512, (b - 1) / 512);
        let out = programs.run("xfs_io", &["-r", "-c", &query, &at])?;
        inodes.extend(fsmap_inodes(&out));
        if inodes.len() >= MOST_INODES {
            break;
        }
    }
    if inodes.is_empty() {
        return Ok(Vec::new());
    }
    // One walk of the disk for all of them.
    let mut args = vec![at.to_string(), "-xdev".into(), "(".into()];
    for (n, ino) in inodes.iter().take(MOST_INODES).enumerate() {
        if n > 0 {
            args.push("-o".into());
        }
        args.extend(["-inum".into(), ino.to_string()]);
    }
    args.extend([")", "-print0"].map(String::from));
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let out = programs.run("find", &args)?;
    Ok(out
        .split('\0')
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .collect())
}

/// The inode numbers in `xfs_io`'s fsmap output ("… inode 131 data …").
fn fsmap_inodes(text: &str) -> Vec<u64> {
    text.lines()
        .filter_map(|l| {
            let mut words = l.split_whitespace();
            words.by_ref().find(|w| *w == "inode")?;
            words.next()?.parse().ok()
        })
        .collect()
}

/// The files at the places a check found, on the data disks `mounts` (each
/// by its name, with where it is mounted, if it is).
pub fn files_at(found: &Found, mounts: &[(String, Option<PathBuf>)]) -> Files {
    files_at_with(&*crate::docker::system_programs(), found, mounts)
}

fn files_at_with(
    programs: &dyn Programs,
    found: &Found,
    mounts: &[(String, Option<PathBuf>)],
) -> Files {
    let mut out = Files {
        more: found.more_places,
        ..Files::default()
    };
    // Where parity itself was found wrong, no file is.
    for sure in [true, false] {
        for (name, mount) in mounts {
            let ranges: Vec<[u64; 2]> = found
                .places
                .iter()
                .filter(|p| match &p.disk {
                    Some(d) => sure && d == name,
                    None => !sure,
                })
                .map(|p| [p.from, p.to])
                .collect();
            if ranges.is_empty() {
                continue;
            }
            let files = mount
                .as_deref()
                .ok_or_else(|| "its filesystem is not mounted".to_string())
                .and_then(|m| files_with(programs, m, &ranges));
            match files {
                Err(e) => out.unknown.push(format!("{name}: {e}")),
                Ok(files) => {
                    for f in files {
                        if out.files.len() >= MOST_FILES {
                            out.more = true;
                            break;
                        }
                        out.files.push(FileAt {
                            path: f.to_string_lossy().into_owned(),
                            disk: name.clone(),
                            sure,
                        });
                    }
                }
            }
        }
    }
    out
}

impl Files {
    /// What a notification says of them.
    pub fn told(&self) -> String {
        const NAMED: usize = 8;
        let names = |sure: bool| {
            let all: Vec<&str> = self
                .files
                .iter()
                .filter(|f| f.sure == sure)
                .map(|f| f.path.as_str())
                .collect();
            let more = all.len().saturating_sub(NAMED);
            let mut text = all[..all.len().min(NAMED)].join(", ");
            if more > 0 {
                text += &format!(", and {more} more");
            }
            (!all.is_empty()).then_some(text)
        };
        let mut out = Vec::new();
        if let Some(n) = names(true) {
            out.push(format!("Damaged files: {n}."));
        }
        if let Some(n) = names(false) {
            out.push(format!(
                "Files at those places, one of which may be damaged (or parity alone is wrong): \
                 {n}."
            ));
        }
        if !out.is_empty() {
            out.push("Compare them with a backup.".into());
        } else if self.unknown.is_empty() {
            out.push(
                "No file uses those places: it is free space, the filesystem's own, or parity \
                 alone."
                    .into(),
            );
        }
        if !self.unknown.is_empty() {
            out.push(format!(
                "Which files lie there is not known on {}.",
                self.unknown.join("; ")
            ));
        }
        if self.more {
            out.push("There are more places than were kept.".into());
        }
        out.join(" ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::check::Place;

    /// A disk whose fsmap names inodes, and the files `find` gives for them.
    struct Fake;

    impl Programs for Fake {
        fn run(&self, program: &str, args: &[&str]) -> Result<String, String> {
            match (program, args) {
                ("xfs_io", [_, _, _, "/mnt/disk3"]) => Err("fsmap: not supported".into()),
                ("xfs_io", [_, _, "fsmap -d 8 15", "/mnt/disk2"]) => Ok(
                    " EXT: DEV    BLOCK-RANGE    OWNER              FILE-OFFSET  TOTAL\n   0: 8:0  \
                     [8..15]:       inode 131 data     0..7         8\n   1: 8:0  [16..23]:  \
                     per-AG metadata   8\n"
                        .into(),
                ),
                ("xfs_io", _) => Ok("   0: 8:0  [0..7]:  static fs metadata  8\n".into()),
                ("find", [at, "-xdev", "(", "-inum", "131", ")", "-print0"]) => {
                    Ok(format!("{at}/photos/a b.jpg\0{at}/photos/link\0"))
                }
                other => panic!("{other:?}"),
            }
        }
        fn write(&self, _: &Path, _: &str) -> Result<(), String> {
            Ok(())
        }
        fn mounted(&self, _: &Path) -> bool {
            true
        }
        fn free(&self, _: &Path) -> Option<u64> {
            None
        }
    }

    fn at(disk: Option<&str>, from: u64) -> Place {
        Place {
            disk: disk.map(str::to_string),
            from,
            to: from + 10,
        }
    }

    #[test]
    fn mismatches_name_files() {
        let mounts: Vec<(String, Option<PathBuf>)> = [
            ("disk 1", Some("/mnt/disk1")),
            ("disk 2", Some("/mnt/disk2")),
            ("disk 3", Some("/mnt/disk3")),
            ("disk 4", None),
        ]
        .map(|(n, m)| (n.to_string(), m.map(PathBuf::from)))
        .to_vec();
        let look = |places: Vec<Place>| {
            let found = Found {
                places,
                ..Found::default()
            };
            files_at_with(&Fake, &found, &mounts)
        };
        // Put down to a disk: that one's files only.
        let f = look(vec![Place {
            disk: Some("disk 2".into()),
            from: 4096,
            to: 8192,
        }]);
        assert_eq!(f.files.len(), 2);
        assert!(f.files[0].sure && f.files[0].path == "/mnt/disk2/photos/a b.jpg");
        assert!(
            f.told()
                .starts_with("Damaged files: /mnt/disk2/photos/a b.jpg")
        );
        // Not put down to one: all of them, and what is not known is said.
        let f = look(vec![Place {
            disk: None,
            from: 4096,
            to: 8192,
        }]);
        assert!(f.files.iter().all(|f| !f.sure && f.disk == "disk 2"));
        assert_eq!(f.unknown.len(), 2);
        assert!(f.told().contains("may be damaged") && f.told().contains("not mounted"));
        // Parity alone, or free space.
        for place in [at(Some("parity P"), 4096), at(Some("disk 1"), 0)] {
            let f = look(vec![place]);
            assert!(
                f.files.is_empty() && f.told().starts_with("No file"),
                "{f:?}"
            );
        }
    }

    #[test]
    fn fsmap_output() {
        let out = " EXT: DEV    BLOCK-RANGE    OWNER              FILE-OFFSET      AG AG-OFFSET\n   0: 8:16 [0..7]:        static fs metadata                                  0  (0..7)\n   1: 8:16 [8..23]:       inode 131 data     0..15                     0  (8..23)\n   2: 8:16 [24..31]:      inode 4242 attr fork 0..7\n";
        assert_eq!(fsmap_inodes(out), [131, 4242]);
    }
}

//! A first copy in parts. What a run sent that was stopped is not sent again,
//! but it is read again, all of it, as nothing says yet what was in it: a copy
//! of many terabytes would get slower each night, and never end (measured
//! 2026-12-25). So the first copy is made part by part, each a version of its
//! own that has all of the ones before.
//!
//! A part is the share up to some place in it, in the order of its names, with
//! what comes after left out. That is few names, as whole folders are left
//! out by theirs: restic compares each name with each file.

use std::ffi::OsString;
use std::fs::DirEntry;
use std::io;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

/// The most names that are left out of one folder, one by one. A part takes
/// the rest of such a folder in: 10,000 names cost a minute for 200,000 files.
const MOST_NAMES: usize = 5_000;

/// How much of a share a part has.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Part {
    /// The last thing in it, from the top of the share.
    pub upto: PathBuf,
    /// What comes after that, from the top of the share.
    pub without: Vec<PathBuf>,
}

/// The entries of a folder, in the order of their names.
fn entries(folder: &Path) -> io::Result<Vec<DirEntry>> {
    let mut all = std::fs::read_dir(folder)?.collect::<io::Result<Vec<_>>>()?;
    all.sort_by_key(DirEntry::file_name);
    Ok(all)
}

/// The room what is at `path` takes, stopping once it is more than `most`.
fn size_of(path: &Path, most: u64) -> io::Result<u64> {
    let meta = std::fs::symlink_metadata(path)?;
    if !meta.is_dir() {
        return Ok(meta.blocks() * 512);
    }
    let mut size = 0;
    for e in std::fs::read_dir(path)? {
        size += size_of(&e?.path(), most.saturating_sub(size))?;
        if size > most {
            break;
        }
    }
    Ok(size)
}

/// Goes on in `folder` (`rel` from the top of the share) after `from`, for
/// `left` bytes. Returns the place it came to, if the bytes were used up
/// before the end of the folder.
fn go_on(
    folder: &Path,
    rel: &Path,
    from: Option<&Path>,
    left: &mut u64,
) -> io::Result<Option<PathBuf>> {
    let mut from = from.map(Path::components);
    let first = from.as_mut().and_then(Iterator::next);
    let first = first.map(|c| c.as_os_str().to_os_string());
    let all = entries(folder)?;
    for (n, e) in all.iter().enumerate() {
        let (name, path) = (e.file_name(), e.path());
        let here = rel.join(&name);
        let mut inside = None;
        if let Some(first) = &first {
            if name < *first {
                continue;
            }
            if name == *first {
                let rest = from.as_ref().map(|c| c.as_path()).unwrap_or(Path::new(""));
                // Up to it, with all that is in it.
                if rest.as_os_str().is_empty() {
                    continue;
                }
                inside = Some(rest.to_path_buf());
            }
        }
        let folder_here = e.file_type()?.is_dir();
        let size = size_of(&path, *left)?;
        if folder_here && (size > *left || inside.is_some()) {
            if let Some(at) = go_on(&path, &here, inside.as_deref(), left)? {
                return Ok(Some(at));
            }
        } else {
            *left = left.saturating_sub(size);
        }
        // With too many names after it, the folder is taken to its end.
        if *left == 0 && n + 1 < all.len() && all.len() - n - 1 <= MOST_NAMES {
            return Ok(Some(here));
        }
    }
    Ok(None)
}

/// What comes after `upto` in the share at `top`.
fn after(top: &Path, upto: &Path) -> io::Result<Vec<PathBuf>> {
    let mut without = Vec::new();
    let mut rel = PathBuf::new();
    for part in upto.components() {
        let name = part.as_os_str();
        for e in entries(&top.join(&rel))? {
            if e.file_name().as_os_str() > name {
                without.push(rel.join(e.file_name()));
            }
        }
        rel.push(name);
    }
    Ok(without)
}

/// The next part of the share at `top`, which has `bytes` more than the one up
/// to `from`, if there was one. `None`: what is left is no more than that, and
/// the whole share can be sent.
pub fn next(top: &Path, from: Option<&Path>, bytes: u64) -> io::Result<Option<Part>> {
    let mut left = bytes.max(1);
    // What was the last may be gone since, and what it was in: then it is what
    // comes after its name.
    let Some(upto) = go_on(top, Path::new(""), from, &mut left)? else {
        return Ok(None);
    };
    let without = after(top, &upto)?;
    Ok(Some(Part { upto, without }))
}

/// The length of the space `name` ends in, if it does. The rest of the name
/// need not be text.
fn space_at_end(name: &[u8]) -> usize {
    // The longest of them has three bytes.
    let is_space = |n: &usize| {
        let end = name.len().checked_sub(*n).map(|at| &name[at..]);
        let c = end.and_then(|e| std::str::from_utf8(e).ok()?.chars().next());
        c.is_some_and(|c| c.len_utf8() == *n && c.is_whitespace() && !matches!(c, '\n' | '\r'))
    };
    (1..=3).find(is_space).unwrap_or(0)
}

/// A line of the file that tells restic what to leave out, for `path` in the
/// folder `share`: its signs for others are taken as they are.
fn line(share: &str, path: &Path) -> OsString {
    let mut out = share.as_bytes().to_vec();
    out.push(b'/');
    let bytes = path.as_os_str().as_bytes();
    // A space of any kind at the end of a line is taken off, if it is not told
    // to be one of the name.
    let (bytes, end) = bytes.split_at(bytes.len() - space_at_end(bytes));
    for b in bytes {
        match b {
            b'*' | b'?' | b'[' | b']' | b'\\' => out.extend([b'\\', *b]),
            // It puts variables in, and `$$` is a `$`.
            b'$' => out.extend(b"$$"),
            // It cannot be written in a line: any sign stands for it. At
            // worst a neighbour comes with the last part.
            b'\n' | b'\r' => out.push(b'?'),
            _ => out.push(*b),
        }
    }
    if !end.is_empty() {
        out.push(b'[');
        out.extend(end);
        out.push(b']');
    }
    OsString::from_vec(out)
}

/// The file that tells restic what to leave out.
pub fn exclude_file(share: &str, without: &[PathBuf]) -> Vec<u8> {
    let mut out = Vec::new();
    for w in without {
        out.extend(line(share, w).as_bytes());
        out.push(b'\n');
    }
    out
}

/// A path as text that is kept, whatever is in it.
pub fn kept(path: &Path) -> String {
    super::hex(path.as_os_str().as_bytes())
}

/// The path of what [`kept`] wrote.
pub fn read(text: &str) -> Option<PathBuf> {
    let digits = text.as_bytes();
    if digits.is_empty() || digits.len() % 2 != 0 {
        return None;
    }
    let byte = |two: &[u8]| u8::from_str_radix(std::str::from_utf8(two).ok()?, 16).ok();
    let bytes: Option<Vec<u8>> = digits.chunks(2).map(byte).collect();
    Some(PathBuf::from(OsString::from_vec(bytes?)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    struct Dir(PathBuf);

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn share(name: &str, files: &[(&str, usize)]) -> Dir {
        let at = std::env::temp_dir().join(format!("paritas-parts-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&at);
        for (f, kib) in files {
            let f = at.join(f);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, vec![7; kib << 10]).unwrap();
        }
        Dir(at)
    }

    /// The files a part has: all but those left out, and what is in those.
    fn has(top: &Path, part: &Part) -> BTreeSet<String> {
        fn walk(top: &Path, rel: &Path, without: &[PathBuf], out: &mut BTreeSet<String>) {
            for e in std::fs::read_dir(top.join(rel)).unwrap().flatten() {
                let here = rel.join(e.file_name());
                if without.contains(&here) {
                    continue;
                }
                if e.file_type().unwrap().is_dir() {
                    walk(top, &here, without, out);
                } else {
                    out.insert(here.to_string_lossy().into_owned());
                }
            }
        }
        let mut out = BTreeSet::new();
        walk(top, Path::new(""), &part.without, &mut out);
        out
    }

    const FILES: [(&str, usize); 9] = [
        ("a/1", 64),
        ("a/2", 64),
        ("b/deep/er/1", 64),
        ("b/deep/er/2", 64),
        ("b/deep/zz", 64),
        ("b/x", 64),
        // Sorted by names in each folder, not by the whole path.
        ("b.txt", 64),
        ("c/1", 64),
        ("z", 64),
    ];

    #[test]
    fn each_part_has_the_ones_before_and_some_more() {
        let d = share("grow", &FILES);
        let mut from: Option<PathBuf> = None;
        let mut before = BTreeSet::new();
        let mut parts = 0;
        while let Some(part) = next(&d.0, from.as_deref(), 128 << 10).unwrap() {
            let now = has(&d.0, &part);
            assert!(now.is_superset(&before), "{now:?} {before:?}");
            assert!(now.len() > before.len(), "{part:?}");
            // About as much as was asked for.
            assert!(
                now.len() - before.len() <= 3,
                "{:?}",
                now.difference(&before)
            );
            (before, from) = (now, Some(part.upto));
            parts += 1;
            assert!(parts < 10);
        }
        assert!(parts >= 3, "{parts}");
        // What is left is a part's worth.
        assert!(FILES.len() - before.len() <= 3);
        // A small share is sent at once.
        assert_eq!(next(&d.0, None, 1 << 30).unwrap(), None);
    }

    #[test]
    fn a_share_that_changes_meanwhile() {
        let d = share("change", &FILES);
        let part = next(&d.0, None, 200 << 10).unwrap().unwrap();
        // What it came to is gone, with the folder it was in.
        std::fs::remove_dir_all(d.0.join("b")).unwrap();
        let more = next(&d.0, Some(&part.upto), 1).unwrap().unwrap();
        assert!(
            more.upto > part.upto || part.upto.starts_with("a"),
            "{part:?} {more:?}"
        );
        // A file that is larger than a part is one.
        let d = share("large", &[("1", 512), ("2", 4), ("3", 4)]);
        let part = next(&d.0, None, 64 << 10).unwrap().unwrap();
        assert_eq!(part.upto, Path::new("1"));
        assert_eq!(part.without, [Path::new("2"), Path::new("3")]);
    }

    #[test]
    fn a_folder_of_very_many_is_not_cut() {
        let names: Vec<String> = (0..MOST_NAMES + 50).map(|n| format!("m/{n:06}")).collect();
        let mut files: Vec<(&str, usize)> = names.iter().map(|n| (n.as_str(), 4)).collect();
        files.push(("n", 4));
        let d = share("many", &files);
        // Cut where few enough are left of it, or after it.
        let part = next(&d.0, None, 40 << 10).unwrap().unwrap();
        assert!(
            part.without.len() <= MOST_NAMES + 1,
            "{}",
            part.without.len()
        );
        assert!(has(&d.0, &part).len() >= 49);
    }

    /// For a check with the real restic: the lines for the paths in the file
    /// `PARITAS_NAMES`, each ended by a zero byte, are put in `PARITAS_LINES`.
    #[test]
    #[ignore = "writes a file for a check with the real restic"]
    fn lines_for_the_real_restic() {
        let var = |name| std::env::var(name).unwrap();
        let names = std::fs::read(var("PARITAS_NAMES")).unwrap();
        let mut out = Vec::new();
        for n in names.split(|b| *b == 0).filter(|n| !n.is_empty()) {
            let path = PathBuf::from(OsString::from_vec(n.to_vec()));
            out.extend(exclude_file(&var("PARITAS_SHARE"), &[path]));
            out.push(0);
        }
        std::fs::write(var("PARITAS_LINES"), out).unwrap();
    }

    #[test]
    fn names_as_restic_reads_them() {
        let l = |p: &str| line("/share", Path::new(p)).into_string().unwrap();
        assert_eq!(l("a b/c"), "/share/a b/c");
        assert_eq!(l("we[i]rd*?\\"), "/share/we\\[i\\]rd\\*\\?\\\\");
        assert_eq!(l("$HOME"), "/share/$$HOME");
        assert_eq!(l("ends "), "/share/ends[ ]");
        assert_eq!(l("two  "), "/share/two [ ]");
        assert_eq!(l("wide\u{3000}"), "/share/wide[\u{3000}]");
        assert_eq!(l("no break\u{a0}"), "/share/no break[\u{a0}]");
        assert_eq!(l("break\n"), "/share/break?");
        assert_eq!(l("two\nlines"), "/share/two?lines");
        // Also where a name on the way is no text.
        let odd = PathBuf::from(OsString::from_vec(b"caf\xe9/ends ".to_vec()));
        assert_eq!(line("/share", &odd).as_bytes(), b"/share/caf\xe9/ends[ ]");
        let file = exclude_file("/share", &["a".into(), "#b".into()]);
        assert_eq!(file, b"/share/a\n/share/#b\n");
        // And as they are kept, also what is no text.
        let odd = PathBuf::from(OsString::from_vec(vec![b'a', 0xff, b'/', b'\n']));
        assert_eq!(read(&kept(&odd)), Some(odd));
        assert_eq!((read(""), read("zz"), read("abc")), (None, None, None));
    }
}

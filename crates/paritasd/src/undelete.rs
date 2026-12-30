//! Getting deleted files back from a disk (`paritas undelete`): what the
//! filesystem still knows of them, read from the device, which is only read.
//!
//! Parity does not help here, as it follows what is deleted. What does is
//! that a filesystem forgets a file by giving its room free: the data stays
//! until something else is written there.

pub mod xfs;

use std::io::{self, Read, Seek, SeekFrom, Write};

use serde::{Deserialize, Serialize};

/// What is left of a deleted file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Deleted {
    /// The filesystem's number for it.
    pub inode: u64,
    /// Its name with the folders it was in, as far as known.
    pub path: Option<String>,
    /// What its first bytes say that it is: `mkv`, `jpg`.
    pub kind: Option<String>,
    /// Its size, if that is known.
    pub size: Option<u64>,
    /// The room it had, in whole blocks.
    pub bytes: u64,
    /// How much of that was given to other files since.
    pub overwritten: u64,
    /// Whether more of it may have been elsewhere: a file in very many pieces.
    pub cut: bool,
    /// Its pieces.
    #[serde(skip)]
    pub pieces: Vec<Piece>,
}

impl Deleted {
    /// Its path, or a name made of its number and kind.
    pub fn shown(&self) -> String {
        match (&self.path, &self.kind) {
            (Some(path), _) => path.clone(),
            (None, Some(kind)) => format!("Without a Name/{}.{kind}", self.inode),
            (None, None) => format!("Without a Name/{}", self.inode),
        }
    }
}

/// What is asked for.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "what", rename_all = "snake_case")]
pub enum Act {
    /// Look for deleted files.
    Find {
        /// On this disk, `disk1`.
        disk: String,
        /// Through all free room, too.
        #[serde(default)]
        thorough: bool,
    },
    /// Bring files back.
    Restore {
        /// Their numbers; all that match if there are none.
        #[serde(default)]
        inodes: Vec<u64>,
        /// Words that are in their paths.
        #[serde(default)]
        filter: String,
        /// To this share.
        share: String,
        /// Those too that were written over in part.
        #[serde(default)]
        damaged: bool,
    },
    /// End what is under way.
    Stop,
    /// Forget what was found.
    Forget,
}

/// How far it is, and what came of it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UndeleteInfo {
    /// `search` or `restore`, while it runs.
    pub running: Option<String>,
    /// The disk.
    pub disk: Option<String>,
    /// Whether all free room is looked through.
    pub thorough: bool,
    /// Of 100.
    pub percent: u8,
    /// How many files were found.
    pub found: u64,
    /// How many of them are whole, as far as known.
    pub whole: u64,
    /// How large they are together.
    pub bytes: u64,
    /// How many were brought back.
    pub restored: u64,
    /// Where to.
    pub to: Option<String>,
    /// The first of those that could not be, and why.
    pub failed: Vec<String>,
    /// Why it ended early.
    pub error: Option<String>,
}

/// That, and the first of the files that match.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UndeletePage {
    /// How far it is.
    pub info: UndeleteInfo,
    /// How many match.
    pub matching: u64,
    /// The first of them, by path.
    pub files: Vec<Deleted>,
}

/// A piece of a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Piece {
    /// Where in the file, in bytes.
    pub at: u64,
    /// Where on the device.
    pub from: u64,
    /// How long it is.
    pub bytes: u64,
    /// Room that was set aside and never written: it reads as zeros.
    pub unwritten: bool,
}

/// Reads `buf.len()` bytes at `at`.
pub(crate) fn read_at(disk: &mut (impl Read + Seek), at: u64, buf: &mut [u8]) -> io::Result<()> {
    disk.seek(SeekFrom::Start(at))?;
    disk.read_exact(buf)
}

/// What the first bytes of a file say that it is.
pub fn kind_of(head: &[u8]) -> Option<&'static str> {
    let at = |offset: usize, magic: &[u8]| head.get(offset..).is_some_and(|h| h.starts_with(magic));
    let known: &[(usize, &[u8], &str)] = &[
        (0, b"\xff\xd8\xff", "jpg"),
        (0, b"\x89PNG\r\n", "png"),
        (0, b"GIF8", "gif"),
        (0, b"%PDF-", "pdf"),
        (0, b"\x1aE\xdf\xa3", "mkv"),
        (4, b"ftypqt", "mov"),
        (4, b"ftyphei", "heic"),
        (4, b"ftypM4A", "m4a"),
        (4, b"ftyp", "mp4"),
        (8, b"AVI ", "avi"),
        (8, b"WAVE", "wav"),
        (8, b"WEBP", "webp"),
        (0, b"ID3", "mp3"),
        (0, b"fLaC", "flac"),
        (0, b"OggS", "ogg"),
        (0, b"PK\x03\x04", "zip"),
        (0, b"7z\xbc\xaf\x27\x1c", "7z"),
        (0, b"Rar!\x1a\x07", "rar"),
        (0, b"\x1f\x8b\x08", "gz"),
        (0, b"\xfd7zXZ\0", "xz"),
        (0, b"\x28\xb5\x2f\xfd", "zst"),
        (0, b"SQLite format 3\0", "sqlite"),
        (0, b"QFI\xfb", "qcow2"),
        (0, b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1", "doc"),
        (257, b"ustar", "tar"),
        (0x8001, b"CD001", "iso"),
    ];
    let found = known.iter().find(|(offset, magic, _)| at(*offset, magic));
    found.map(|(_, _, kind)| *kind)
}

/// Writes what is left of `file` to `out`, which is empty. Where its size is
/// not known, the zeros at the end are left off. How long it is then. `go_on`
/// is asked between two pieces, and may end it.
pub fn copy_out(
    disk: &mut (impl Read + Seek),
    file: &Deleted,
    out: &mut (impl Write + Seek),
    go_on: &mut dyn FnMut() -> io::Result<()>,
) -> io::Result<u64> {
    let mut buf = vec![0; 1 << 20];
    // The end of the last data that is not zeros.
    let mut end = 0;
    let written = file.pieces.iter().filter(|p| !p.unwritten);
    for piece in written {
        let mut done = 0;
        while done < piece.bytes {
            let n = buf.len().min((piece.bytes - done) as usize);
            let within = file
                .size
                .map_or(u64::MAX, |s| s.saturating_sub(piece.at + done));
            let n = n.min(within.try_into().unwrap_or(usize::MAX));
            if n == 0 {
                break;
            }
            go_on()?;
            read_at(disk, piece.from + done, &mut buf[..n])?;
            if let Some(last) = buf[..n].iter().rposition(|b| *b != 0) {
                out.seek(SeekFrom::Start(piece.at + done))?;
                out.write_all(&buf[..=last])?;
                end = piece.at + done + last as u64 + 1;
            }
            done += n as u64;
        }
    }
    match file.size {
        // The rest are zeros.
        Some(size) if size > end => {
            out.seek(SeekFrom::Start(size - 1))?;
            out.write_all(&[0])?;
            Ok(size)
        }
        _ => Ok(end),
    }
}

/// The folder made in the share that files are brought back to.
pub const FOLDER: &str = "Recovered Files";

/// Copies `file` into [`FOLDER`] in the share's folder `top`, below the
/// folders it was in; beside one that is there.
#[cfg(target_os = "linux")]
pub fn bring_back(
    disk: &mut std::fs::File,
    file: &Deleted,
    top: &std::path::Path,
    go_on: &mut dyn FnMut() -> io::Result<()>,
) -> io::Result<()> {
    use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
    let users = crate::exports::lookup_id("/etc/group", "users");
    let shown = file.shown();
    let mut parts: Vec<&str> = std::iter::once(FOLDER).chain(shown.split('/')).collect();
    let name = parts.pop().unwrap_or("file");
    if parts
        .iter()
        .chain([&name])
        .any(|p| matches!(*p, "" | "." | ".."))
    {
        return Err(io::Error::from(io::ErrorKind::InvalidInput));
    }
    // Each folder is opened without following a link, as others may write
    // to the share.
    let mut rel = std::path::PathBuf::new();
    for part in parts {
        let folder = crate::cache::Folder::open(top, &rel)?;
        match std::fs::create_dir(folder.at(part)) {
            Ok(()) => {
                std::os::unix::fs::lchown(folder.at(part), Some(0), users)?;
                rel.push(part);
                let new = crate::cache::Folder::open(top, &rel)?;
                let mode = std::fs::Permissions::from_mode(0o2775);
                std::fs::set_permissions(new.at("."), mode)?;
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => rel.push(part),
            Err(e) => return Err(e),
        }
    }
    let folder = crate::cache::Folder::open(top, &rel)?;
    let mut n = 0;
    let (mut out, at) = loop {
        let name = match n {
            0 => name.to_owned(),
            n => crate::files::keep_both_name(name, n),
        };
        let at = folder.at(&name);
        let new = std::fs::File::options()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&at);
        match new {
            Ok(out) => break (out, at),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists && n < 1000 => n += 1,
            Err(e) => return Err(e),
        }
    };
    let copied = copy_out(disk, file, &mut out, go_on).and_then(|_| {
        out.flush()?;
        std::os::unix::fs::fchown(&out, Some(0), users)?;
        out.set_permissions(std::fs::Permissions::from_mode(0o664))?;
        out.sync_all()
    });
    if copied.is_err() {
        let _ = std::fs::remove_file(at);
    }
    copied
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn a_file_in_pieces_is_put_together() {
        let mut disk = vec![0u8; 64];
        disk[8..12].copy_from_slice(b"tail");
        disk[32..40].copy_from_slice(b"headhead");
        let piece = |at, from, unwritten| Piece {
            at,
            from,
            bytes: 8,
            unwritten,
        };
        let mut file = Deleted {
            inode: 1,
            path: None,
            kind: None,
            size: None,
            bytes: 24,
            overwritten: 0,
            cut: false,
            pieces: vec![piece(0, 32, false), piece(8, 40, true), piece(16, 8, false)],
        };
        let mut disk = Cursor::new(disk);
        let mut back = |file: &Deleted| {
            let mut out = Cursor::new(Vec::new());
            let long = copy_out(&mut disk, file, &mut out, &mut || Ok(())).unwrap();
            assert_eq!(long, out.get_ref().len() as u64);
            out.into_inner()
        };
        assert_eq!(back(&file), b"headhead\0\0\0\0\0\0\0\0tail");
        file.size = Some(18);
        assert_eq!(back(&file), b"headhead\0\0\0\0\0\0\0\0ta");
        file.size = Some(22);
        assert_eq!(back(&file), b"headhead\0\0\0\0\0\0\0\0tail\0\0");
    }

    #[test]
    fn what_it_is() {
        assert_eq!(kind_of(b"\0\0\0\x18ftypisom"), Some("mp4"));
        assert_eq!(kind_of(b"RIFF\0\0\0\0WAVE"), Some("wav"));
        assert_eq!(kind_of(b"hello"), None);
        assert_eq!(kind_of(b""), None);
    }
}

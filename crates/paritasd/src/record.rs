//! Small records the server keeps (the parity check books, notifications,
//! the web page's settings), so that a power cut never loses one.
//!
//! On Paritas OS they live on the USB stick, a FAT file system, which has
//! no atomic replace: renaming a new copy over a file frees the old copy's
//! clusters, and the power going before the folder entry follows leaves
//! neither (the next boot's repair truncates the file and saves its
//! clusters as `FSCK0000.REC`). So nothing is renamed or deleted: a record
//! is written whole to `NAME.tmp` and flushed, then written over `NAME` in
//! place and flushed. A cut can only spoil the one being written, while
//! the other is whole; [`load`] reads `NAME`, or `NAME.tmp` if `NAME` is
//! broken. A record that is gone is gone: removing `NAME` (to start
//! afresh) does not bring back the copy left beside it.
//!
//! Every setting on the stick is kept so, also what other programs read, which
//! know of no copy: at a start after a power cut, the Paritas OS puts the copy in
//! the place of a file that was cut, before anything reads it
//! (`os/overlay/usr/local/lib/paritas/flash` in ParitasOS).

use std::io::Write;
use std::path::{Path, PathBuf};

/// Where the copy of `path`'s record is kept: written first, each time.
pub fn tmp_of(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".tmp");
    path.with_file_name(name)
}

/// Writes `bytes` as the record at `path`, readable by its owner only,
/// making its folder if needed. Returns once it is on the disk.
pub fn save(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let dir = path.parent().filter(|d| !d.as_os_str().is_empty());
    if let Some(dir) = dir {
        std::fs::create_dir_all(dir)?;
    }
    // A new file's folder entry is on the disk only once the folder is
    // flushed. Windows cannot open a folder to flush it.
    let flush_folder = || {
        #[cfg(unix)]
        if let Ok(d) = std::fs::File::open(dir.unwrap_or(Path::new("."))) {
            let _ = d.sync_all();
        }
    };
    write_synced(&tmp_of(path), bytes)?;
    flush_folder();
    let old = std::fs::read(path).ok();
    let done = write_synced(path, bytes);
    if done.is_err() {
        // No room for more, as a rule: there was for the old one, which stays
        // what counts, as the caller says that nothing was changed.
        let _ = match &old {
            Some(old) => write_synced(path, old),
            None => std::fs::remove_file(path),
        };
    }
    if old.is_none() {
        flush_folder();
    }
    done
}

/// Renames `from` to `to`, a file or a folder in the same folder, and returns
/// once that is on the disk. It is for what is too large to be written twice.
///
/// On FAT, a new name is at first one without contents: where they are is
/// written with the file or folder itself, up to half a minute later. Flushing
/// only the folder that both names are in leaves a power cut that long to lose
/// everything in it.
pub fn rename(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::rename(from, to)?;
    #[cfg(unix)]
    {
        let folder = to.parent().filter(|d| !d.as_os_str().is_empty());
        // The old name goes first: two for the same contents are taken for
        // damage by a repair.
        std::fs::File::open(folder.unwrap_or(Path::new(".")))?.sync_all()?;
        std::fs::File::open(to)?.sync_all()?;
    }
    Ok(())
}

/// Removes the record at `path`, and its copy before it: whether it was there.
pub fn remove(path: &Path) -> std::io::Result<bool> {
    for file in [tmp_of(path), path.to_path_buf()] {
        match std::fs::remove_file(&file) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if file == path {
                    return Ok(false);
                }
            }
            done => done?,
        }
    }
    Ok(true)
}

/// Replaces the contents of `path` with `bytes` in place and flushes them.
fn write_synced(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

/// The time, in seconds since 1970.
pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Reads the record at `path`: `None` if there is none, or none that
/// parses. If `path` is there but broken (cut short by a power cut, or
/// emptied by the repair after one), its copy `NAME.tmp` is read.
pub fn load<T: serde::de::DeserializeOwned>(path: &Path) -> Option<T> {
    let bytes = std::fs::read(path).ok()?;
    serde_json::from_slice(&bytes).ok().or_else(|| {
        std::fs::read(tmp_of(path))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_record_is_removed_with_its_copy() {
        let dir = std::env::temp_dir().join(format!("paritas-remove-{}", std::process::id()));
        let file = dir.join("key.pem");
        save(&file, b"secret").unwrap();
        assert!(remove(&file).unwrap());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        assert!(!remove(&file).unwrap());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Needs a small file system that can be filled: `PARITAS_SMALL_DISK` is a
    /// folder on one.
    #[test]
    #[ignore = "needs a small disk to fill"]
    fn a_full_disk_keeps_the_old_one() {
        let dir = PathBuf::from(std::env::var_os("PARITAS_SMALL_DISK").unwrap());
        let (file, new) = (dir.join("passwd"), dir.join("new"));
        let old = vec![b'a'; 4000];
        save(&file, &old).unwrap();
        // All room but for a copy of the next one is taken.
        let next = vec![b'b'; 400_000];
        std::fs::write(dir.join("room"), &next).unwrap();
        let mut fill = std::fs::File::create(dir.join("fill")).unwrap();
        while fill.write_all(&[0; 512]).is_ok() {}
        drop(fill);
        std::fs::remove_file(dir.join("room")).unwrap();
        assert!(save(&file, &next).is_err());
        assert_eq!(std::fs::read(&file).unwrap(), old);
        std::fs::remove_file(tmp_of(&file)).unwrap();
        assert!(save(&new, &next).is_err() && !new.exists());
    }

    #[test]
    fn a_record_survives_a_cut_replace() {
        let dir = std::env::temp_dir().join(format!("paritas-record-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let file = dir.join("state").join("books.json");
        assert_eq!(load::<Vec<u32>>(&file), None);
        save(&file, b"[1,2]").unwrap();
        assert_eq!(load::<Vec<u32>>(&file), Some(vec![1, 2]));
        assert_eq!(tmp_of(&file), dir.join("state").join("books.json.tmp"));
        assert_eq!(std::fs::read(tmp_of(&file)).unwrap(), b"[1,2]");

        // Cut while the copy was written: the old record is read.
        std::fs::write(tmp_of(&file), b"[3").unwrap();
        assert_eq!(load::<Vec<u32>>(&file), Some(vec![1, 2]));
        // Cut while the record itself was written (left broken, or
        // truncated away by the repair): the copy is read.
        std::fs::write(tmp_of(&file), b"[3]").unwrap();
        std::fs::write(&file, b"[1,").unwrap();
        assert_eq!(load::<Vec<u32>>(&file), Some(vec![3]));
        std::fs::write(&file, b"").unwrap();
        assert_eq!(load::<Vec<u32>>(&file), Some(vec![3]));
        // Both broken: nothing.
        std::fs::write(tmp_of(&file), b"[3").unwrap();
        assert_eq!(load::<Vec<u32>>(&file), None);
        // Removed, to start afresh: the copy left beside it is not read.
        std::fs::write(tmp_of(&file), b"[3]").unwrap();
        std::fs::remove_file(&file).unwrap();
        assert_eq!(load::<Vec<u32>>(&file), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

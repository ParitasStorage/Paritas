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
    write_synced(&tmp_of(path), bytes)?;
    // A new file's folder entry is on the disk only once the folder is
    // flushed. Windows cannot open a folder to flush it.
    #[cfg(unix)]
    if let Ok(d) = std::fs::File::open(dir.unwrap_or(Path::new("."))) {
        let _ = d.sync_all();
    }
    write_synced(path, bytes)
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

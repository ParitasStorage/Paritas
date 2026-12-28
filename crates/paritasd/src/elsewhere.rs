//! Noticing a data disk written to elsewhere while the array was stopped.
//!
//! A data disk holds a plain filesystem, so it can be taken to another
//! computer and mounted there; whatever is written then leaves parity
//! wrong in places nothing records, and a rebuild of another disk would
//! later use it. Mounting writes the filesystem's superblock (XFS's free
//! counts and log position, ext4's mount count and write times, Btrfs's
//! generation), and a read-only mount writes nothing, which leaves parity
//! right too. So at a clean stop, the filesystems unmounted, each data
//! disk's superblock is hashed and kept ([`Signatures::keep`]); at the next
//! start, before mounting, one that differs was written to elsewhere
//! ([`Signatures::changed`]), and parity is rewritten from the data.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Where each filesystem's superblock is, by the magic found there:
/// (offset of the magic, the magic, the superblock's bytes to hash).
const SUPERBLOCKS: [(u64, &[u8], std::ops::Range<u64>); 3] = [
    (0, b"XFSB", 0..512),
    (1080, &[0x53, 0xef], 1024..2048),
    (65536 + 64, b"_BHRfS_M", 65536..69632),
];

/// The SHA-256 of the filesystem superblock on `device` (XFS, ext4 or
/// Btrfs), as hex; `None` if none is found or it cannot be read.
pub fn signature(device: &Path) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(device).ok()?;
    let mut read = |at: std::ops::Range<u64>| -> Option<Vec<u8>> {
        let mut buf = vec![0; (at.end - at.start) as usize];
        file.seek(SeekFrom::Start(at.start)).ok()?;
        file.read_exact(&mut buf).ok()?;
        Some(buf)
    };
    for (at, magic, block) in SUPERBLOCKS {
        if read(at..at + magic.len() as u64).as_deref() == Some(magic) {
            let bytes = read(block)?;
            let digest = ring::digest::digest(&ring::digest::SHA256, &bytes);
            return Some(digest.as_ref().iter().map(|b| format!("{b:02x}")).collect());
        }
    }
    None
}

/// The signatures kept at the last clean stop, in the state folder.
#[derive(Debug, Default)]
pub struct Signatures {
    file: Option<PathBuf>,
}

#[derive(serde::Serialize, serde::Deserialize, Default)]
struct Kept {
    /// The array's UUID.
    array: String,
    /// Each data slot's signature.
    slots: BTreeMap<usize, String>,
}

impl Signatures {
    /// Kept in `file` (nothing kept if `None`, as in tests).
    pub fn new(file: Option<PathBuf>) -> Signatures {
        Signatures { file }
    }

    /// Those of an array that is stopped by itself, while others go on: in a
    /// file of their own.
    pub fn beside(&self, array: &str) -> Signatures {
        let name = format!("filesystems-{array}.json");
        Signatures::new(self.file.as_ref().map(|f| f.with_file_name(name)))
    }

    /// Keeps the signatures of the data devices (slot, device) of `array`,
    /// at a clean stop.
    pub fn keep(&self, array: &str, devices: &[(usize, PathBuf)]) {
        let Some(file) = &self.file else {
            return;
        };
        let kept = Kept {
            array: array.to_string(),
            slots: devices
                .iter()
                .filter_map(|(slot, dev)| Some((*slot, signature(dev)?)))
                .collect(),
        };
        let text = serde_json::to_vec_pretty(&kept).expect("serialises");
        if let Err(e) = crate::record::save(file, &text) {
            eprintln!("paritasd: {}: {e}", file.display());
        }
    }

    /// At a start, before mounting: the slots of `array` whose filesystem
    /// changed since the last clean stop. What was kept is forgotten, so
    /// that only the stop just before counts.
    pub fn changed(&self, array: &str, devices: &[(usize, PathBuf)]) -> Vec<usize> {
        let Some(file) = &self.file else {
            return Vec::new();
        };
        let kept: Option<Kept> = crate::record::load(file);
        let _ = std::fs::remove_file(file);
        let Some(kept) = kept.filter(|k| k.array == array) else {
            return Vec::new();
        };
        devices
            .iter()
            .filter(|(slot, dev)| {
                kept.slots
                    .get(slot)
                    .is_some_and(|was| signature(dev).as_ref() != Some(was))
            })
            .map(|(slot, _)| *slot)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(dir: &Path, name: &str, at: u64, magic: &[u8]) -> PathBuf {
        let path = dir.join(name);
        let mut bytes = vec![0u8; 70000];
        bytes[at as usize..at as usize + magic.len()].copy_from_slice(magic);
        std::fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn a_superblock_written_is_noticed() {
        let dir = std::env::temp_dir().join(format!("paritas-elsewhere-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let xfs = image(&dir, "xfs", 0, b"XFSB");
        let ext4 = image(&dir, "ext4", 1080, &[0x53, 0xef]);
        let btrfs = image(&dir, "btrfs", 65536 + 64, b"_BHRfS_M");
        let none = image(&dir, "none", 0, b"none");
        assert!(signature(&xfs).is_some() && signature(&ext4).is_some());
        assert!(signature(&btrfs).is_some());
        assert_eq!(signature(&none), None);
        assert_ne!(signature(&xfs), signature(&ext4));

        let devices = vec![(1, xfs.clone()), (2, ext4.clone()), (3, btrfs), (4, none)];
        let s = Signatures::new(Some(dir.join("filesystems.json")));
        s.keep("array-a", &devices);
        assert!(s.changed("array-b", &devices).is_empty(), "another array's");
        s.keep("array-a", &devices);
        assert!(s.changed("array-a", &devices).is_empty(), "nothing changed");

        s.keep("array-a", &devices);
        // A mount elsewhere: ext4's mount count, beyond its magic.
        let mut bytes = std::fs::read(&ext4).unwrap();
        bytes[1024 + 0x34] += 1;
        std::fs::write(&ext4, bytes).unwrap();
        // Outside XFS's superblock: not looked at.
        let mut bytes = std::fs::read(&xfs).unwrap();
        bytes[4096] = 1;
        std::fs::write(&xfs, bytes).unwrap();
        assert_eq!(s.changed("array-a", &devices), [2]);
        assert!(
            s.changed("array-a", &devices).is_empty(),
            "forgotten once read"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}

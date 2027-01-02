//! Encrypting an array that has files (docs/adr/0010-encryption.md): one data
//! disk after the other is emptied onto the others ([`crate::empty`]),
//! encrypted, and used again. Nothing is encrypted in place, where a power cut
//! in the middle would cost the disk.
//!
//! Here is what is kept of it, so that it goes on after a restart, and which
//! disk is next. The work is in `serve/converting.rs`.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// What is done to the disk that is under way. Each is kept before it is begun,
/// so after a power cut it is begun again, or gone on with.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", tag = "step")]
pub enum Step {
    /// Its files are moved to the other disks.
    #[default]
    Emptying,
    /// It was found empty, and gets its keys: what is on it is not looked at any
    /// more.
    Encrypting,
    /// What was on it is overwritten, up to `at` bytes by now.
    Overwriting {
        /// How far it is.
        at: u64,
    },
    /// It gets its filesystem.
    Formatting,
}

/// A disk that is under way.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Current {
    /// Its slot.
    pub slot: usize,
    /// The filesystem that it had, and gets again.
    pub filesystem: String,
    /// What is done to it.
    #[serde(flatten)]
    pub step: Step,
}

/// An array that is being encrypted.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Converting {
    /// Its UUID.
    pub array: String,
    /// Whether what was on a disk is overwritten before it is used again:
    /// otherwise old files can still be found on it, in the clear.
    #[serde(default)]
    pub overwrite: bool,
    /// The disk that is under way.
    #[serde(default)]
    pub current: Option<Current>,
    /// Why it does not go on until it is asked to.
    #[serde(default)]
    pub problem: Option<String>,
}

/// Where it is kept, in the folder `encryption`.
pub fn file_in(folder: &Path) -> PathBuf {
    folder.join("converting.json")
}

/// What is under way, if anything.
pub fn load(file: &Path) -> Option<Converting> {
    crate::record::load(file)
}

/// Keeps it; `None` once it is over.
pub fn save(file: &Path, what: Option<&Converting>) -> Result<(), String> {
    let failed = |e: std::io::Error| format!("{}: {e}", file.display());
    let Some(what) = what else {
        return crate::record::remove(file).map(drop).map_err(failed);
    };
    if let Some(folder) = file.parent() {
        std::fs::create_dir_all(folder).map_err(failed)?;
    }
    let text = serde_json::to_vec_pretty(what).expect("serialises");
    crate::record::save(file, &text).map_err(failed)
}

/// It, as shown.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConvertingStatus {
    /// What the array is called, if it has a name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub array: Option<String>,
    /// The disk that is under way.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disk: Option<String>,
    /// What is being done, in words.
    pub doing: String,
    /// How much of that is done, in percent, if it can be told.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub percent: Option<u8>,
    /// Why it does not go on until it is asked to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
    /// The disks that are encrypted.
    pub done: Vec<String>,
    /// Those that are still to be.
    pub left: Vec<String>,
}

/// A data disk, as it is looked at to choose the next one.
#[derive(Clone, Copy, Debug)]
pub struct Candidate {
    /// Its slot.
    pub slot: usize,
    /// The bytes of its files.
    pub used: u64,
    /// The bytes free on it.
    pub free: u64,
    /// Its size.
    pub bytes: u64,
    /// Whether it is encrypted.
    pub encrypted: bool,
}

/// The disk to encrypt next, and where its files go: the encrypted ones alone, if
/// they have room, so that no file is moved there and back; else all others
/// (none named). Without room anywhere, it is said by the plan of the emptying.
pub fn next(disks: &[Candidate]) -> Option<(usize, Vec<usize>)> {
    let plain = || disks.iter().filter(|d| !d.encrypted);
    // As much is kept free on each as the emptying keeps.
    let room: u64 = disks
        .iter()
        .filter(|d| d.encrypted)
        .map(|d| d.free.saturating_sub(d.bytes / 50))
        .sum();
    // The fullest that fits: what is left needs the fewest moves.
    if let Some(d) = plain().filter(|d| d.used <= room).max_by_key(|d| d.used) {
        let to = disks.iter().filter(|o| o.encrypted).map(|o| o.slot);
        let to: Vec<usize> = to.collect();
        return Some((d.slot, to));
    }
    plain().min_by_key(|d| d.used).map(|d| (d.slot, Vec::new()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn disk(slot: usize, used: u64, encrypted: bool) -> Candidate {
        Candidate {
            slot,
            used,
            free: 1000 - used,
            bytes: 1000,
            encrypted,
        }
    }

    #[test]
    fn the_emptiest_goes_first_and_then_what_fits_on_the_encrypted_ones() {
        let all = [
            disk(0, 600, false),
            disk(1, 200, false),
            disk(2, 500, false),
        ];
        assert_eq!(next(&all), Some((1, vec![])));
        let one = [disk(0, 700, false), disk(1, 0, true), disk(2, 600, false)];
        assert_eq!(next(&one), Some((0, vec![1])));
        // No room on the encrypted one alone.
        let full = [disk(0, 700, false), disk(1, 900, true), disk(2, 600, false)];
        assert_eq!(next(&full), Some((2, vec![])));
        assert_eq!(next(&[disk(0, 700, true)]), None);
        // One without files needs no room.
        let empty = [disk(0, 0, false), disk(1, 990, true)];
        assert_eq!(next(&empty), Some((0, vec![1])));
    }

    #[test]
    fn what_is_kept_is_read_again() {
        let dir = std::env::temp_dir().join(format!("paritas-converting-{}", std::process::id()));
        let file = file_in(&dir);
        assert_eq!(load(&file), None);
        let what = Converting {
            array: "a".into(),
            overwrite: true,
            current: Some(Current {
                slot: 3,
                filesystem: "xfs".into(),
                step: Step::Overwriting { at: 1 << 30 },
            }),
            problem: None,
        };
        save(&file, Some(&what)).unwrap();
        assert_eq!(load(&file), Some(what));
        save(&file, None).unwrap();
        assert_eq!(load(&file), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

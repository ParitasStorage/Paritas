//! Several arrays on one machine (ADR 0008): which there are, what they are
//! called, and which numbers their disks have.
//!
//! Data disks are numbered through the whole machine: with disks 1 to 5 in
//! one array, the next array's begin with disk 6. These numbers are the slots
//! in the arrays' superblocks, so nothing on the disks is new, and `disk 6`,
//! `/mnt/disk6` and the rest mean one disk only.
//!
//! What an array is called is kept with the settings, in `arrays.json`
//! beside `shares.json`, and with it the numbers of its disks: they stay its
//! own while its disks are not connected.

use crate::scan::Probe;
use paritas_core::coefficients::MAX_DATA_SLOTS;
use paritas_core::format::Uuid;
use paritas_core::format::superblock::Superblock;
use paritas_core::recovery::Member;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// The longest name of an array, in characters.
const LONGEST_NAME: usize = 32;

/// An array found on the connected disks.
#[derive(Clone, Debug)]
pub struct FoundArray {
    /// Its newest superblock.
    pub superblock: Superblock,
    /// Its disks that are connected, whether it still names them or not.
    pub disks: Vec<PathBuf>,
}

/// The slots of an array's data disks.
pub fn slots(sb: &Superblock) -> BTreeSet<usize> {
    let slot = |m: Member| match m {
        Member::Data(s) => Some(s),
        Member::Parity(_) => None,
    };
    sb.members.iter().filter_map(|e| slot(e.member)).collect()
}

/// The arrays among `probes`, by the first number of their disks.
pub fn found(probes: &[(PathBuf, Probe)]) -> Vec<FoundArray> {
    let mut arrays: BTreeMap<Uuid, FoundArray> = BTreeMap::new();
    for (path, probe) in probes {
        let Probe::Member { superblock, .. } = probe else {
            continue;
        };
        let array = arrays
            .entry(superblock.array_uuid)
            .or_insert_with(|| FoundArray {
                superblock: superblock.clone(),
                disks: Vec::new(),
            });
        if superblock.generation > array.superblock.generation {
            array.superblock = superblock.clone();
        }
        array.disks.push(path.clone());
    }
    let mut arrays: Vec<FoundArray> = arrays.into_values().collect();
    arrays.sort_by_key(|a| {
        (
            slots(&a.superblock).first().copied(),
            a.superblock.array_uuid,
        )
    });
    arrays
}

/// The numbers for `count` new data disks where those in `taken` are in use:
/// after the highest of them, so that a gap stays what it was, a disk taken
/// out; the gaps only if there are not enough left. `None` if there are not
/// enough at all.
pub fn free(taken: &BTreeSet<usize>, count: usize) -> Option<Vec<usize>> {
    let next = taken.last().map_or(0, |s| s + 1);
    if next + count <= MAX_DATA_SLOTS {
        return Some((next..next + count).collect());
    }
    let gaps: Vec<usize> = (0..MAX_DATA_SLOTS)
        .filter(|s| !taken.contains(s))
        .take(count)
        .collect();
    (gaps.len() == count).then_some(gaps)
}

/// What is remembered of an array.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Known {
    /// Its UUID, as its disks have it.
    pub uuid: String,
    /// What it is called.
    pub name: String,
    /// The numbers of its data disks, as they are shown: from 1.
    #[serde(default)]
    pub disks: BTreeSet<usize>,
}

/// `arrays.json`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArraysFile {
    /// The arrays, the first one first.
    #[serde(default)]
    pub arrays: Vec<Known>,
}

/// Where `arrays.json` is, given where `shares.json` is.
pub fn file_beside(shares_file: &Path) -> PathBuf {
    shares_file.with_file_name("arrays.json")
}

impl ArraysFile {
    /// Reads the file; without one, no array is known.
    pub fn load(path: &Path) -> Result<ArraysFile, String> {
        match std::fs::read(path) {
            Ok(bytes) => {
                serde_json::from_slice(&bytes).map_err(|e| format!("{}: {e}", path.display()))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(ArraysFile::default()),
            Err(e) => Err(format!("{}: {e}", path.display())),
        }
    }

    /// Writes the file, whole or not at all.
    pub fn save(&self, path: &Path) -> Result<(), String> {
        let bytes = serde_json::to_vec_pretty(self).map_err(|e| e.to_string())?;
        crate::record::save(path, &bytes).map_err(|e| format!("{}: {e}", path.display()))
    }

    /// The name of an array, if it is known.
    pub fn name(&self, uuid: Uuid) -> Option<&str> {
        let uuid = uuid.to_string();
        let known = self.arrays.iter().find(|a| a.uuid == uuid)?;
        Some(&known.name)
    }

    /// Remembers the array that is served with the disks it has now, and
    /// gives a new one a name. Whether anything changed. One that had a number
    /// of its is forgotten: it was there before, or cannot be served beside it.
    pub fn remember(&mut self, sb: &Superblock) -> bool {
        let uuid = sb.array_uuid.to_string();
        let disks: BTreeSet<usize> = slots(sb).iter().map(|s| s + 1).collect();
        let before = self.arrays.len();
        self.arrays
            .retain(|a| a.uuid == uuid || a.disks.is_disjoint(&disks));
        let forgot = self.arrays.len() != before;
        if let Some(known) = self.arrays.iter_mut().find(|a| a.uuid == uuid) {
            let changed = forgot || known.disks != disks;
            known.disks = disks;
            return changed;
        }
        let name = std::iter::once("Main".to_owned())
            .chain((2..).map(|n| format!("Array {n}")))
            .find(|n| !self.has_name(n))
            .unwrap_or_default();
        self.arrays.push(Known { uuid, name, disks });
        true
    }

    /// Forgets an array: its name, and that its numbers are taken. Whether it
    /// was known.
    pub fn forget(&mut self, uuid: Uuid) -> bool {
        let (before, uuid) = (self.arrays.len(), uuid.to_string());
        self.arrays.retain(|a| a.uuid != uuid);
        self.arrays.len() != before
    }

    /// Gives an array another name.
    pub fn rename(&mut self, uuid: Uuid, name: &str) -> Result<(), String> {
        let (name, uuid) = (name.trim(), uuid.to_string());
        if name.is_empty() || name.chars().count() > LONGEST_NAME {
            return Err(format!("a name has 1 to {LONGEST_NAME} characters"));
        }
        if name.chars().any(char::is_control) {
            return Err("a name is one line of text".into());
        }
        let same = |a: &Known| a.name.to_lowercase() == name.to_lowercase();
        if self.arrays.iter().any(|a| a.uuid != uuid && same(a)) {
            return Err(format!("another array is called {name}"));
        }
        let known = self.arrays.iter_mut().find(|a| a.uuid == uuid);
        known.ok_or("there is no such array")?.name = name.to_owned();
        Ok(())
    }

    fn has_name(&self, name: &str) -> bool {
        let name = name.to_lowercase();
        self.arrays.iter().any(|a| a.name.to_lowercase() == name)
    }

    /// The slots that arrays other than `but` have: those of `found`, and
    /// those of the known ones that are not connected. With none connected,
    /// the latter do not count: the only array of a machine begins with
    /// disk 1, whatever was there before.
    pub fn taken(&self, found: &[FoundArray], but: Option<Uuid>) -> BTreeSet<usize> {
        let here: BTreeSet<String> = found
            .iter()
            .map(|a| a.superblock.array_uuid.to_string())
            .collect();
        let mut taken: BTreeSet<usize> = found
            .iter()
            .filter(|a| Some(a.superblock.array_uuid) != but)
            .flat_map(|a| slots(&a.superblock))
            .collect();
        if !found.is_empty() {
            let but = but.map(|b| b.to_string());
            let away = self
                .arrays
                .iter()
                .filter(|a| !here.contains(&a.uuid) && Some(&a.uuid) != but.as_ref());
            taken.extend(away.flat_map(|a| a.disks.iter().filter_map(|n| n.checked_sub(1))));
        }
        taken
    }
}

/// Remembers the array that is served, with the disks it has now.
pub fn remember(shares_file: &Path, sb: &Superblock) -> Result<(), String> {
    let path = file_beside(shares_file);
    let mut file = ArraysFile::load(&path)?;
    if file.remember(sb) {
        file.save(&path)?;
    }
    Ok(())
}

/// The slots that arrays other than `but` have, as the disks and the settings
/// beside `shares_file` say now. Every connected disk counts, also where a
/// command was given only some, but for those in `erased`, which are about to be
/// made anew: an array that has no others is gone.
///
/// With `PARITAS_TEST_ALONE` in the environment there are no others: for tests
/// that run beside an array of the machine they run on.
pub fn taken_now(
    shares_file: &Path,
    but: Option<Uuid>,
    erased: &[PathBuf],
) -> Result<BTreeSet<usize>, String> {
    if std::env::var_os("PARITAS_TEST_ALONE").is_some() {
        return Ok(BTreeSet::new());
    }
    let known = ArraysFile::load(&file_beside(shares_file))?;
    let real = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let erased: Vec<PathBuf> = erased.iter().map(|p| real(p)).collect();
    // Where disks cannot be listed (not on Linux), there are none.
    let mut disks = crate::scan::candidates().unwrap_or_default();
    disks.retain(|p| !erased.contains(&real(p)));
    Ok(known.taken(&found(&crate::scan::probe_all(&disks)), but))
}

/// The numbers, from 1, that two arrays both have: they cannot be served
/// together.
pub fn clash(a: &Superblock, b: &Superblock) -> Vec<usize> {
    let (a, b) = (slots(a), slots(b));
    a.intersection(&b).map(|s| s + 1).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use paritas_core::format::superblock::{CopyStatus, MemberEntry, MemberState};

    fn sb(array: u8, generation: u64, slots: &[usize]) -> Superblock {
        let members: Vec<MemberEntry> = std::iter::once(Member::Parity(0))
            .chain(slots.iter().map(|&s| Member::Data(s)))
            .enumerate()
            .map(|(i, member)| MemberEntry {
                uuid: Uuid([array.wrapping_add(i as u8 + 1); 16]),
                member,
                state: MemberState::Active,
                data_region_bytes: 1 << 20,
                checkpoint: 0,
            })
            .collect();
        Superblock {
            array_uuid: Uuid([array; 16]),
            member_uuid: members[0].uuid,
            generation,
            region_size: 1 << 20,
            clean: true,
            block_size: 4096,
            members,
        }
    }

    fn probe(name: &str, superblock: Superblock) -> (PathBuf, Probe) {
        let copies = CopyStatus::BothCurrent;
        (
            PathBuf::from(name),
            Probe::Member {
                superblock,
                copies,
                gpt_needs_repair: false,
            },
        )
    }

    fn set(v: &[usize]) -> BTreeSet<usize> {
        v.iter().copied().collect()
    }

    #[test]
    fn arrays_are_found_apart() {
        let probes = vec![
            probe("/dev/a", sb(0x90, 3, &[5, 6])),
            probe("/dev/b", sb(0x10, 7, &[0, 1])),
            ("/dev/c".into(), Probe::NotMember),
            probe("/dev/d", sb(0x10, 8, &[0, 1, 2])),
        ];
        let f = found(&probes);
        assert_eq!(f.len(), 2);
        // By their numbers, and with the newest of what their disks say.
        assert_eq!(f[0].superblock.array_uuid, Uuid([0x10; 16]));
        assert_eq!(slots(&f[0].superblock), set(&[0, 1, 2]));
        assert_eq!(f[0].disks.len(), 2);
        assert_eq!(slots(&f[1].superblock), set(&[5, 6]));
        assert!(clash(&f[0].superblock, &f[1].superblock).is_empty());
        assert_eq!(clash(&sb(1, 1, &[0, 3]), &sb(2, 1, &[3, 4])), vec![4]);
    }

    #[test]
    fn free_numbers() {
        assert_eq!(free(&set(&[]), 3), Some(vec![0, 1, 2]));
        // Not into the gap of a disk that was taken out.
        assert_eq!(free(&set(&[0, 1, 4]), 2), Some(vec![5, 6]));
        // Unless there is no other room.
        let most = MAX_DATA_SLOTS;
        assert_eq!(free(&set(&[0, most - 1]), 2), Some(vec![1, 2]));
        let all: BTreeSet<usize> = (0..most).collect();
        assert_eq!(free(&all, 1), None);
        assert_eq!(free(&all, 0), Some(vec![]));
    }

    #[test]
    fn numbers_of_an_array_that_is_away() {
        let (first, second) = (sb(0x10, 1, &[0, 1]), sb(0x90, 1, &[2, 3]));
        let mut file = ArraysFile::default();
        assert!(file.remember(&first) && file.remember(&second));
        assert!(!file.remember(&second), "nothing new");
        assert_eq!(file.name(first.array_uuid), Some("Main"));
        assert_eq!(file.name(second.array_uuid), Some("Array 2"));

        let here = found(&[probe("/dev/a", first.clone())]);
        assert_eq!(file.taken(&here, None), set(&[0, 1, 2, 3]));
        assert_eq!(file.taken(&here, Some(first.array_uuid)), set(&[2, 3]));
        // The only array of a machine begins with disk 1.
        assert_eq!(file.taken(&[], None), set(&[]));
        assert!(file.forget(second.array_uuid) && !file.forget(second.array_uuid));
        assert_eq!(file.taken(&here, None), set(&[0, 1]));
    }

    #[test]
    fn an_array_made_anew() {
        let mut file = ArraysFile::default();
        file.remember(&sb(0x10, 1, &[0, 1, 2, 3, 4]));
        // Its disks are used for another, which is the only one now.
        let anew = sb(0x20, 1, &[0, 1]);
        assert!(file.remember(&anew));
        assert_eq!(file.arrays.len(), 1);
        assert_eq!(file.name(anew.array_uuid), Some("Main"));
        let here = found(&[probe("/dev/a", anew.clone())]);
        assert!(file.taken(&here, Some(anew.array_uuid)).is_empty());
    }

    #[test]
    fn names() {
        let (first, second) = (sb(0x10, 1, &[0]), sb(0x90, 1, &[1]));
        let mut file = ArraysFile::default();
        file.remember(&first);
        file.remember(&second);
        file.rename(second.array_uuid, " Fast ").unwrap();
        assert_eq!(file.name(second.array_uuid), Some("Fast"));
        for bad in ["", "  ", "main", "two\nlines", &"x".repeat(33)] {
            assert!(file.rename(second.array_uuid, bad).is_err(), "{bad:?}");
        }
        file.rename(second.array_uuid, "FAST").unwrap();
        assert!(file.rename(Uuid([5; 16]), "Other").is_err());

        let dir = std::env::temp_dir().join(format!("paritas-arrays-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = file_beside(&dir.join("shares.json"));
        assert_eq!(ArraysFile::load(&path).unwrap(), ArraysFile::default());
        file.save(&path).unwrap();
        assert_eq!(ArraysFile::load(&path).unwrap(), file);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

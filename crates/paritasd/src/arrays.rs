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

/// The same as they are shown: from 1.
fn numbers(sb: &Superblock) -> BTreeSet<usize> {
    slots(sb).iter().map(|s| s + 1).collect()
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

/// Which of the arrays on the connected disks is the first one, that is served
/// with whatever has no array of its own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum First {
    /// Nothing is known that would say: the only one there is.
    Any,
    /// This one.
    This(Uuid),
    /// It is not there, though others that are served beside it are: none of
    /// them takes its place, as its shares would go to them.
    Away {
        /// What it is called.
        name: String,
        /// What those that are there are called.
        others: Vec<String>,
    },
}

impl First {
    /// The array to start, `None` for the only one there is; or why none is.
    pub fn choose(self) -> Result<Option<Uuid>, String> {
        match self {
            First::Any => Ok(None),
            First::This(uuid) => Ok(Some(uuid)),
            First::Away { name, others } => Err(format!(
                "the disks of {name}, the first array, are not there. Those of {} are, which starts \
                 only beside it: connect the disks of {name}. If it is gone for good, forget it \
                 (paritas array forget \"{name}\"), and {} is the first",
                crate::names::list(&others),
                others.first().map_or("the next one", String::as_str),
            )),
        }
    }
}

/// Where the daemon finds the array.
#[derive(Clone, Debug, Default)]
pub struct Find {
    /// Which array, if disks from several are present.
    pub array: Option<Uuid>,
    /// The disks to look at; every disk if empty.
    pub devices: Vec<PathBuf>,
    /// Where the shares' settings are: the arrays' names beside them say which
    /// is the first, if none is asked for.
    pub shares_file: Option<PathBuf>,
}

/// What is waited for at the boot, beside the disks of the first array.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Awaited {
    /// Disks that are to come: the others of their array are there.
    pub disks: Vec<String>,
    /// The first array, if nothing of it is there.
    pub first: Option<String>,
    /// Others of which nothing is there: they may have been taken out.
    pub arrays: Vec<String>,
}

impl Find {
    fn known(&self) -> ArraysFile {
        let file = self.shares_file.as_deref().map(file_beside);
        match file.map(|f| ArraysFile::load(&f)) {
            Some(Ok(known)) => known,
            Some(Err(e)) => {
                eprintln!("paritasd: which array is the first is not known: {e}");
                Default::default()
            }
            None => Default::default(),
        }
    }

    /// Which array is meant, among those on the disks: `None` for the only one.
    pub fn choose(&self, probes: &[(PathBuf, Probe)]) -> Result<Option<Uuid>, String> {
        match self.array {
            Some(array) => Ok(Some(array)),
            None => self.known().first(&found(probes)).choose(),
        }
    }

    /// The known arrays that are not all there, but for the first one if its
    /// disks are: those are looked for by themselves.
    pub fn awaited(&self, probes: &[(PathBuf, Probe)]) -> Awaited {
        let mut awaited = Awaited::default();
        if self.array.is_some() {
            return awaited;
        }
        let known = self.known();
        let found = found(probes);
        for (i, known) in known.arrays.iter().enumerate() {
            let is = |a: &&FoundArray| a.superblock.array_uuid.to_string() == known.uuid;
            let Some(array) = found.iter().find(is) else {
                match i {
                    0 => awaited.first = Some(known.name.clone()),
                    _ => awaited.arrays.push(known.name.clone()),
                }
                continue;
            };
            if i == 0 {
                continue;
            }
            let uuid = array.superblock.array_uuid;
            let its = crate::scan::probe_all(&array.disks);
            if let Ok(i) = crate::array::inspect(its, Some(uuid)).0 {
                let gone = i.newly_missing().into_iter();
                let name = |m| format!("{} of {}", crate::names::member_name(m), known.name);
                awaited.disks.extend(gone.map(name));
            }
        }
        awaited
    }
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
        let disks = numbers(sb);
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

    /// Which of those `found` is the first one.
    pub fn first(&self, found: &[FoundArray]) -> First {
        let here = |k: &&Known| {
            let of = |a: &&FoundArray| a.superblock.array_uuid.to_string() == k.uuid;
            found.iter().find(of).map(|a| a.superblock.array_uuid)
        };
        let Some(first) = self.arrays.first() else {
            return First::Any;
        };
        if let Some(uuid) = here(&first) {
            return First::This(uuid);
        }
        let others = self.arrays.iter().filter(|k| here(k).is_some());
        let others: Vec<String> = others.map(|k| k.name.clone()).collect();
        // One that is not known was put in its place, or made anew.
        if others.is_empty() {
            return First::Any;
        }
        First::Away {
            name: first.name.clone(),
            others,
        }
    }

    /// What those are called that are known and of which no disk is among those
    /// `found`, but for `served`.
    pub fn away(&self, found: &[FoundArray], served: Uuid) -> Vec<String> {
        let served = served.to_string();
        let here = |k: &Known| {
            let mut found = found.iter().map(|a| a.superblock.array_uuid.to_string());
            k.uuid == served || found.any(|uuid| uuid == k.uuid)
        };
        let away = self.arrays.iter().filter(|k| !here(k));
        away.map(|k| k.name.clone()).collect()
    }

    /// Makes an array the first one. Whether it was not.
    pub fn put_first(&mut self, uuid: Uuid) -> bool {
        let uuid = uuid.to_string();
        let at = self.arrays.iter().position(|a| a.uuid == uuid);
        let Some(at) = at.filter(|at| *at > 0) else {
            return false;
        };
        let known = self.arrays.remove(at);
        self.arrays.insert(0, known);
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
        self.rename_known(&uuid.to_string(), name)
    }

    fn rename_known(&mut self, uuid: &str, name: &str) -> Result<(), String> {
        let name = name.trim();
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

    /// Lets `array` be served (`add`), or no longer (`forget`), or names it
    /// (`rename`). Says what was done.
    fn act(
        &mut self,
        found: &[FoundArray],
        action: &str,
        array: &str,
        name: Option<&str>,
    ) -> Result<String, String> {
        let known = |a: &&Known| a.uuid == array || a.name.eq_ignore_ascii_case(array);
        let known = self.arrays.iter().find(known).cloned();
        let none = || format!("no array called {array} is known (paritas array)");
        match action {
            "add" => {
                if let Some(k) = known {
                    return Err(format!("{} is known already", k.name));
                }
                let is = |a: &&FoundArray| a.superblock.array_uuid.to_string() == array;
                let new = found
                    .iter()
                    .find(is)
                    .ok_or("no connected disk belongs to that array")?;
                let its = numbers(&new.superblock);
                if let Some(k) = self.arrays.iter().find(|k| !k.disks.is_disjoint(&its)) {
                    return Err(format!(
                        "it has a disk of the same number as {}: the two cannot be served \
                         together",
                        k.name
                    ));
                }
                self.remember(&new.superblock);
                if let Some(name) = name {
                    self.rename(new.superblock.array_uuid, name)?;
                }
                let name = self.name(new.superblock.array_uuid).unwrap_or_default();
                Ok(format!("{name} is served from the next start on"))
            }
            "forget" => {
                let known = known.ok_or_else(none)?;
                let here = found
                    .iter()
                    .any(|a| a.superblock.array_uuid.to_string() == known.uuid);
                let first = self.arrays.first() == Some(&known);
                if first && here {
                    return Err(format!(
                        "{} is the first array, and its disks are there: it stays",
                        known.name
                    ));
                }
                self.arrays.retain(|a| *a != known);
                if let Some(next) = self.arrays.first().filter(|_| first) {
                    return Ok(format!(
                        "{} is forgotten, and {} is the first array now: what has no array of its \
                         own, such as a share, is that one's",
                        known.name, next.name
                    ));
                }
                Ok(format!(
                    "{} is forgotten, and not served any more; its disks keep what is on them",
                    known.name
                ))
            }
            "rename" => {
                let known = known.ok_or_else(none)?;
                let name = name.ok_or("say what it is to be called")?;
                self.rename_known(&known.uuid, name)?;
                Ok(format!("{} is called {} now", known.name, name.trim()))
            }
            "start" | "stop" => {
                Err("the arrays are stopped: start them first (paritas start)".into())
            }
            other => Err(format!(
                "{other:?} is not one of add, forget, rename, start and stop"
            )),
        }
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

/// Notes that the array `sb` is the first one from now on.
pub fn is_first(shares_file: &Path, sb: &Superblock) -> Result<(), String> {
    let path = file_beside(shares_file);
    let mut file = ArraysFile::load(&path)?;
    let changed = file.remember(sb);
    if file.put_first(sb.array_uuid) || changed {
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

/// An array, as it is listed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArrayInfo {
    /// Its UUID.
    pub uuid: String,
    /// What it is called; `None` if the server does not know it, and does not
    /// serve it.
    #[serde(default)]
    pub name: Option<String>,
    /// The numbers of its data disks, from 1.
    pub disks: BTreeSet<usize>,
    /// How many of its disks are connected, and how many it has.
    pub connected: usize,
    /// The same, of all of them; 0 if none is connected.
    pub members: usize,
    /// Whether it is started now.
    #[serde(default)]
    pub served: bool,
    /// Its disks that are connected.
    #[serde(default)]
    pub devices: Vec<PathBuf>,
}

/// The arrays that `known` names, in its order, then the others of `found`.
fn list(known: &ArraysFile, found: &[FoundArray]) -> Vec<ArrayInfo> {
    let of = |uuid: &str| {
        let is = |a: &&FoundArray| a.superblock.array_uuid.to_string() == uuid;
        found.iter().find(is)
    };
    let info = |uuid: String, name: Option<String>, disks: BTreeSet<usize>| {
        let here = of(&uuid);
        ArrayInfo {
            served: false,
            devices: here.map_or_else(Vec::new, |a| a.disks.clone()),
            connected: here.map_or(0, |a| a.disks.len()),
            members: here.map_or(0, |a| a.superblock.members.len()),
            disks: here.map_or(disks, |a| numbers(&a.superblock)),
            name,
            uuid,
        }
    };
    let mut all: Vec<ArrayInfo> = known
        .arrays
        .iter()
        .map(|k| info(k.uuid.clone(), Some(k.name.clone()), k.disks.clone()))
        .collect();
    for a in found {
        let uuid = a.superblock.array_uuid.to_string();
        if !all.iter().any(|k| k.uuid == uuid) {
            all.push(info(uuid, None, BTreeSet::new()));
        }
    }
    all
}

/// Answers what is asked of the arrays; hands back any other request.
pub fn answer(
    shares_file: &Path,
    req: crate::control::Request,
) -> Result<crate::control::Response, Box<crate::control::Request>> {
    use crate::control::{Request, Response};
    let look = || {
        let known = ArraysFile::load(&file_beside(shares_file))?;
        let disks = crate::scan::candidates().map_err(|e| e.to_string())?;
        Ok::<_, String>((known, found(&crate::scan::probe_all(&disks))))
    };
    let done = match req {
        Request::Arrays => {
            return Ok(match look() {
                Ok((known, found)) => Response::Arrays(list(&known, &found)),
                Err(e) => Response::Error(e),
            });
        }
        Request::ActOnArray {
            action,
            array,
            name,
        } => look().and_then(|(mut known, found)| {
            let said = known.act(&found, &action, &array, name.as_deref())?;
            known.save(&file_beside(shares_file))?;
            Ok(said)
        }),
        other => return Err(Box::new(other)),
    };
    Ok(match done {
        Ok(said) => Response::Done(said),
        Err(e) => Response::Error(e),
    })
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
    fn let_in_named_and_forgotten() {
        let (first, second, other) = (
            sb(0x10, 1, &[0, 1]),
            sb(0x90, 1, &[2, 3]),
            sb(0x50, 1, &[1]),
        );
        let here = found(&[
            probe("/dev/a", first.clone()),
            probe("/dev/b", second.clone()),
            probe("/dev/c", second.clone()),
            probe("/dev/d", other.clone()),
        ]);
        let mut file = ArraysFile::default();
        file.remember(&first);
        let names = |file: &ArraysFile| -> Vec<Option<String>> {
            list(file, &here).into_iter().map(|a| a.name).collect()
        };
        assert_eq!(names(&file), [Some("Main".into()), None, None]);
        let id = second.array_uuid.to_string();
        file.act(&here, "add", &id, Some("Fast")).unwrap();
        let said = file.act(&here, "add", &id, None).unwrap_err();
        assert!(said.contains("known already"), "{said}");
        let said = file.act(&here, "add", &other.array_uuid.to_string(), None);
        assert!(said.unwrap_err().contains("same number as Main"));
        let listed = list(&file, &here);
        assert_eq!(listed[1].name.as_deref(), Some("Fast"));
        assert_eq!((listed[1].connected, listed[1].members), (2, 3));
        assert_eq!(listed[1].disks, set(&[3, 4]));
        // Also one that is not connected.
        file.act(&[], "rename", "fast", Some("Quick")).unwrap();
        assert_eq!(list(&file, &[])[1].name.as_deref(), Some("Quick"));
        assert!(file.act(&here, "forget", "Main", None).is_err());
        file.act(&here, "forget", "Quick", None).unwrap();
        assert_eq!(names(&file), [Some("Main".into()), None, None]);
        assert!(file.act(&here, "forget", "Quick", None).is_err());
        assert!(file.act(&here, "rename", "Main", None).is_err());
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
    fn which_is_the_first() {
        let (main, fast, new) = (
            sb(0x90, 1, &[0, 1]),
            sb(0x10, 1, &[2, 3]),
            sb(0x50, 1, &[7]),
        );
        let on = |sbs: &[&Superblock]| {
            let probes = sbs.iter().enumerate();
            let probes = probes.map(|(i, sb)| probe(&format!("/dev/{i}"), (*sb).clone()));
            found(&probes.collect::<Vec<_>>())
        };
        let mut file = ArraysFile::default();
        // Nothing is known: the only one, whichever that is.
        assert_eq!(file.first(&on(&[&fast])), First::Any);
        file.remember(&main);
        file.remember(&fast);
        // The first by the settings, not by the disks' numbers or UUIDs.
        let both = on(&[&fast, &main]);
        assert_eq!(file.first(&both).choose(), Ok(Some(main.array_uuid)));
        assert!(file.away(&both, main.array_uuid).is_empty());
        assert_eq!(file.away(&[], main.array_uuid), ["Array 2"]);
        // One let in, or not, starts nothing in its place.
        let why = file.first(&on(&[&fast, &new])).choose().unwrap_err();
        assert!(
            why.contains("Main, the first array") && why.contains("Array 2"),
            "{why}"
        );
        // Nothing of it is there, but one that nobody knows: made anew, say.
        assert_eq!(file.first(&on(&[&new])), First::Any);
        assert_eq!(file.first(&[]), First::Any);
        file.remember(&new);
        assert!(file.put_first(new.array_uuid) && !file.put_first(new.array_uuid));
        assert_eq!(file.arrays[0].name, "Array 3");
        // Gone for good: the next one is the first, once that is said.
        assert!(file.put_first(main.array_uuid));
        assert!(file.act(&both, "forget", "main", None).is_err());
        let said = file.act(&on(&[&fast]), "forget", "main", None).unwrap();
        assert!(said.contains("Array 3 is the first array now"), "{said}");
        assert_eq!(file.first(&on(&[&new])), First::This(new.array_uuid));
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

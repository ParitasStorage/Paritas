//! Creating an array, and inspecting one from the disks found.

use crate::device::BlockDevice;
use crate::member::{Copy, MemberDisk, Role};
use crate::names::member_name;
use crate::random::uuid_v4;
use crate::scan::Probe;
use crate::{Error, Result};
use paritas_core::coefficients::{MAX_DATA_SLOTS, MAX_PARITY};
use paritas_core::engine::assembly::{Assembly, Found, assemble};
use paritas_core::format::bitmap::DirtyBitmap;
use paritas_core::format::superblock::{CopyStatus, MemberEntry, MemberState, Superblock};
use paritas_core::format::{Uuid, check_region_size};
use paritas_core::recovery::Member;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// What to create.
#[derive(Clone, Debug)]
pub struct CreateSpec {
    /// Parity disks, in row order (P, Q, …).
    pub parity: Vec<PathBuf>,
    /// Data disks, in slot order.
    pub data: Vec<PathBuf>,
    /// Region size for dirty tracking and checkpoints.
    pub region_size: u64,
}

/// Writes a superblock to every given disk, durably: copy A everywhere, a
/// flush, then copy B everywhere and a flush, so a crash at any point leaves
/// every disk with at least one valid copy. Each disk gets its own
/// `member_uuid`.
pub fn write_superblocks(disks: &[(&MemberDisk, Uuid)], sb: &Superblock) -> Result<()> {
    for copy in [Copy::A, Copy::B] {
        for (disk, uuid) in disks {
            let mine = Superblock {
                member_uuid: *uuid,
                ..sb.clone()
            };
            disk.write_superblock(&mine, copy)?;
        }
        crate::member::flush_parallel(disks.iter().map(|(d, _)| *d))?;
    }
    Ok(())
}

/// Creates a new array, destroying the contents of every disk. A data
/// disk larger than the smallest parity disk is used only as far as that
/// (see [`unused`]). Without parity disks, nothing protects the data disks
/// until one is added.
///
/// The data disks start `active` and empty of any filesystem; the parity
/// disks start `rebuilding` from zero, so the first start computes parity
/// (design doc §7.6). Until that finishes, the array is unprotected.
pub fn create(spec: &CreateSpec) -> Result<Superblock> {
    create_beside(spec, &BTreeSet::new())
}

/// [`create`], where other arrays have data disks in the slots `taken`: the
/// new one's get others (see [`crate::arrays::free`]).
pub fn create_beside(spec: &CreateSpec, taken: &BTreeSet<usize>) -> Result<Superblock> {
    check_region_size(spec.region_size).map_err(|e| Error::Invalid(e.to_string()))?;
    if spec.parity.len() > MAX_PARITY {
        return Err(Error::Invalid(format!("at most {MAX_PARITY} parity disks")));
    }
    if spec.data.is_empty() || spec.data.len() > MAX_DATA_SLOTS {
        return Err(Error::Invalid(format!(
            "need 1 to {MAX_DATA_SLOTS} data disks"
        )));
    }
    let slots = crate::arrays::free(taken, spec.data.len()).ok_or_else(|| {
        Error::Invalid(format!(
            "all arrays together have at most {MAX_DATA_SLOTS} data disks: {} are in use",
            taken.len()
        ))
    })?;

    // Open everything (exclusively) and check sizes before writing anything.
    let mut planned = Vec::new();
    let mut seen_paths = BTreeSet::new();
    let mut seen_devices = BTreeSet::new();
    let roles = spec
        .parity
        .iter()
        .enumerate()
        .map(|(row, p)| (Member::Parity(row), p))
        .chain(
            slots
                .iter()
                .zip(&spec.data)
                .map(|(&slot, p)| (Member::Data(slot), p)),
        );
    for (member, path) in roles {
        let canonical = path
            .canonicalize()
            .map_err(Error::io(path, "resolve path"))?;
        if !seen_paths.insert(canonical) {
            return Err(Error::Invalid(format!("{} is named twice", path.display())));
        }
        let dev = BlockDevice::open(path, true)?;
        if let Some(number) = dev.device_number() {
            if !seen_devices.insert(number) {
                return Err(Error::Invalid(format!("{} is named twice", path.display())));
            }
        }
        let layout =
            crate::member::Layout::plan(dev.size(), dev.logical_block_size(), Role::of(member))
                .ok_or_else(|| Error::Invalid(format!("{}: disk too small", path.display())))?;
        planned.push((member, dev, layout.data_bytes));
    }
    // A data disk larger than the smallest parity disk is used only as
    // far as that: a parity disk must be at least as large as every data
    // disk (ADR 0002, rule 4). The rest of it is left unpartitioned.
    let smallest_parity = planned
        .iter()
        .filter(|(m, ..)| matches!(m, Member::Parity(_)))
        .map(|(.., bytes)| *bytes)
        .min()
        .unwrap_or(u64::MAX);
    for (member, _, bytes) in planned.iter_mut() {
        if matches!(member, Member::Data(_)) {
            *bytes = (*bytes).min(smallest_parity);
        }
    }
    let largest_parity = planned
        .iter()
        .filter(|(m, ..)| matches!(m, Member::Parity(_)))
        .map(|(.., bytes)| *bytes)
        .max()
        .unwrap_or(0);

    let array_uuid = uuid_v4();
    let mut bitmap = DirtyBitmap::new(array_uuid, spec.region_size, largest_parity)
        .map_err(|e| Error::Invalid(e.to_string()))?;
    let mut members = Vec::new();
    let mut disks = Vec::new();
    for (member, dev, data_bytes) in planned {
        let disk = MemberDisk::initialise_sized(dev, Role::of(member), Some(data_bytes))?;
        let uuid = uuid_v4();
        let parity = matches!(member, Member::Parity(_));
        members.push(MemberEntry {
            uuid,
            member,
            state: if parity {
                MemberState::Rebuilding
            } else {
                MemberState::Active
            },
            data_region_bytes: data_bytes,
            checkpoint: 0,
        });
        disks.push((disk, uuid));
    }
    let sb = Superblock {
        array_uuid,
        member_uuid: members[0].uuid,
        generation: 1,
        region_size: spec.region_size,
        clean: true,
        block_size: 4096,
        members,
    };
    sb.validate().map_err(|e| Error::Invalid(e.to_string()))?;

    let (slot, bytes) = bitmap.encode_next();
    for (disk, _) in disks
        .iter()
        .filter(|(d, _)| d.layout().data_type == Role::Parity.partition_type())
    {
        disk.write_bitmap(slot, &bytes)?;
    }
    let refs: Vec<(&MemberDisk, Uuid)> = disks.iter().map(|(d, u)| (d, *u)).collect();
    write_superblocks(&refs, &sb)?;
    for (disk, _) in &disks {
        disk.reread_partitions()?;
    }
    Ok(sb)
}

/// The data disks of `sb` that it uses only in part, as they are larger
/// than its smallest parity disk: each with its whole disk's data bytes and
/// those used. `data` are the data disks in slot order, as given to
/// [`create`].
pub fn unused(sb: &Superblock, data: &[PathBuf]) -> Vec<(PathBuf, u64, u64)> {
    crate::arrays::slots(sb)
        .into_iter()
        .zip(data)
        .filter_map(|(slot, path)| {
            let used = sb
                .members
                .iter()
                .find(|e| e.member == Member::Data(slot))?
                .data_region_bytes;
            let dev = BlockDevice::open(path, false).ok()?;
            let whole =
                crate::member::Layout::plan(dev.size(), dev.logical_block_size(), Role::Data)?
                    .data_bytes;
            (whole > used).then(|| (path.clone(), whole, used))
        })
        .collect()
}

/// How a disk used only in part is told: "/dev/sdc uses 2.0 TB of its
/// 4.0 TB".
pub fn unused_words(path: &Path, whole: u64, used: u64) -> String {
    format!(
        "{} uses {} of its {} (no more than the smallest parity disk; \
         the rest is unused until parity is on larger disks)",
        path.display(),
        crate::notify::human_bytes(used),
        crate::notify::human_bytes(whole)
    )
}

/// Whether a disk's first and last MiB are all zeros: no partition table,
/// filesystem signature or array metadata.
pub fn is_blank(path: &Path) -> Result<bool> {
    let dev = BlockDevice::open(path, false)?;
    let chunk = (1u64 << 20).min(dev.size() / 2);
    let chunk = chunk - chunk % 4096;
    let mut buf = vec![0u8; chunk as usize];
    let end = dev.size() - dev.size() % 4096;
    for offset in [0, end - chunk] {
        dev.read_at(&mut buf, offset)?;
        if buf.iter().any(|&b| b != 0) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Checks that `disk` may replace `member` of array `array_uuid` without
/// being forced: it must be blank, or that member's own (stale) disk.
pub fn check_replacement_disk(disk: &Path, array_uuid: Uuid, member: Member) -> Result<()> {
    if is_blank(disk)? {
        return Ok(());
    }
    let what = match crate::scan::probe(disk) {
        Probe::Member { superblock, .. }
            if superblock.array_uuid == array_uuid && superblock.this_member().member == member =>
        {
            return Ok(());
        }
        Probe::Member { superblock, .. } => format!(
            "{} of array {}",
            member_name(superblock.this_member().member),
            superblock.array_uuid
        ),
        _ => "not blank (it has a partition table or other data)".into(),
    };
    Err(Error::State(format!(
        "{} is {what}; pass --force to destroy its contents",
        disk.display()
    )))
}

/// An array as found on the disks, without changing anything.
#[derive(Debug)]
pub struct Inspection {
    /// The assembled array.
    pub assembly: Assembly<PathBuf>,
    /// Disks with a superblock copy, or primary GPT, that needs rewriting.
    pub needs_repair: Vec<(PathBuf, String)>,
}

impl Inspection {
    /// Members not found that were in use at the last stop: missing now,
    /// rather than already known missing (those are not waited for, nor
    /// asked about). A disk being rebuilt counts: its rebuild needs it.
    pub fn newly_missing(&self) -> Vec<Member> {
        let a = &self.assembly;
        a.missing
            .iter()
            .copied()
            .filter(|&m| {
                a.superblock.members.iter().any(|e| {
                    e.member == m
                        && !matches!(
                            e.state,
                            MemberState::Missing
                                | MemberState::MissingFoldingIn
                                | MemberState::MissingFoldingOut
                        )
                })
            })
            .collect()
    }
}

/// Assembles the array from probe results. Disks that are not members are
/// ignored; unusable members are returned with their errors.
pub fn inspect(
    probes: Vec<(PathBuf, Probe)>,
    array: Option<Uuid>,
) -> (Result<Inspection>, Vec<(PathBuf, Error)>) {
    let mut found = Vec::new();
    let mut unusable = Vec::new();
    let mut needs_repair = Vec::new();
    for (path, probe) in probes {
        match probe {
            Probe::NotMember | Probe::Filling(_) => {}
            Probe::Unusable(e) => unusable.push((path, e)),
            Probe::Member {
                superblock,
                copies,
                gpt_needs_repair,
            } => {
                if array.is_none_or(|a| a == superblock.array_uuid) {
                    match copies {
                        CopyStatus::BothCurrent => {}
                        CopyStatus::RepairA => {
                            needs_repair.push((path.clone(), "superblock copy A".into()))
                        }
                        CopyStatus::RepairB => {
                            needs_repair.push((path.clone(), "superblock copy B".into()))
                        }
                    }
                    if gpt_needs_repair {
                        needs_repair.push((path.clone(), "primary GPT".into()));
                    }
                }
                found.push(Found {
                    disk: path,
                    superblock,
                });
            }
        }
    }
    let result = assemble(found, array)
        .map(|assembly| Inspection {
            assembly,
            needs_repair,
        })
        .map_err(Error::from);
    (result, unusable)
}

/// Accepts stale data disks as they are, and recomputes parity: the way
/// back when more disks dropped out than parity covers, but the disks are
/// fine (a cable, a hub or a controller failed, and they came back).
///
/// Each of `members` must be a data disk marked missing whose own disk is
/// present (stale). It becomes active with its contents as they are, so
/// what was written to it while it was missing (emulated from parity, or
/// lost) is gone. Every parity row whose disk is present is rebuilt from
/// zero at the next start, from all the data disks; until then the array
/// is unprotected. With the array stopped only.
///
/// Refused if a data disk would still be missing (parity cannot be
/// computed without it), or a data disk is being rebuilt or folded.
pub fn trust(
    probes: Vec<(PathBuf, Probe)>,
    array: Option<Uuid>,
    members: &[Member],
) -> Result<Superblock> {
    let (inspection, _) = inspect(probes, array);
    let a = inspection?.assembly;
    if members.is_empty() {
        return Err(Error::Invalid("name the data disks to accept".into()));
    }
    for &m in members {
        let name = member_name(m);
        if !matches!(m, Member::Data(_)) {
            return Err(Error::Invalid(format!(
                "{name} is parity: parity is recomputed, not accepted"
            )));
        }
        if a.present.contains_key(&m) {
            return Err(Error::Invalid(format!("{name} is not out of date")));
        }
        if !a.stale.contains_key(&m) {
            return Err(Error::Invalid(format!(
                "{name} is not found: put its disk back first"
            )));
        }
    }
    let mut sb = a.superblock.clone();
    sb.generation += 1;
    sb.clean = true;
    for e in &mut sb.members {
        let found = a.present.contains_key(&e.member) || a.stale.contains_key(&e.member);
        match e.member {
            Member::Data(_) if members.contains(&e.member) => {
                e.state = MemberState::Active;
                e.checkpoint = 0;
            }
            Member::Data(_) => match e.state {
                MemberState::Active if found => {}
                MemberState::Active | MemberState::Missing => {
                    return Err(Error::State(format!(
                        "{} would still be missing, and parity cannot be computed without \
                         it: accept it too if its disk is back, or replace it",
                        member_name(e.member)
                    )));
                }
                state => {
                    return Err(Error::State(format!(
                        "{} is {}: it cannot be accepted as it is",
                        member_name(e.member),
                        crate::names::state_name(state)
                    )));
                }
            },
            Member::Parity(_) => {
                e.state = if found {
                    MemberState::Rebuilding
                } else {
                    MemberState::Missing
                };
                e.checkpoint = 0;
            }
        }
    }
    let disks: Vec<(MemberDisk, Uuid)> = a
        .present
        .iter()
        .chain(a.stale.iter())
        .map(|(m, path)| {
            let uuid = sb.members.iter().find(|e| e.member == *m).unwrap().uuid;
            MemberDisk::open(path, true).map(|d| (d, uuid))
        })
        .collect::<Result<_>>()?;
    let refs: Vec<(&MemberDisk, Uuid)> = disks.iter().map(|(d, u)| (d, *u)).collect();
    write_superblocks(&refs, &sb)?;
    Ok(sb)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::tests::TempDisk;
    use crate::scan::probe_all;

    const MIB: u64 = 1 << 20;

    fn disks(sizes: &[u64]) -> Vec<TempDisk> {
        sizes.iter().map(|&s| TempDisk::new(s * MIB)).collect()
    }

    #[test]
    fn newly_missing_disks() {
        use crate::runtime::{Array, StartOptions};
        let d = disks(&[40, 40, 40]);
        let spec = CreateSpec {
            parity: vec![d[0].path.clone()],
            data: vec![d[1].path.clone(), d[2].path.clone()],
            region_size: MIB,
        };
        create(&spec).unwrap();
        let all: Vec<PathBuf> = d.iter().map(|d| d.path.clone()).collect();
        let (array, _) = Array::start(probe_all(&all), &StartOptions::default()).unwrap();
        while array.step().unwrap().is_some() {} // Build parity.
        array.stop().unwrap();
        let without: Vec<PathBuf> = vec![d[0].path.clone(), d[1].path.clone()];
        let (i, _) = inspect(probe_all(&without), None);
        assert_eq!(i.unwrap().newly_missing(), vec![Member::Data(1)]);
        // Started without it, it is marked missing: from then on it is
        // already missing, so neither waited nor held for.
        let (array, _) = Array::start(probe_all(&without), &StartOptions::default()).unwrap();
        array.stop().unwrap();
        let (i, _) = inspect(probe_all(&without), None);
        let i = i.unwrap();
        assert_eq!(i.assembly.missing, vec![Member::Data(1)]);
        assert!(i.newly_missing().is_empty());
    }

    #[test]
    fn create_then_inspect() {
        let d = disks(&[120, 100, 60, 119, 30]);
        let spec = CreateSpec {
            parity: vec![d[0].path.clone(), d[3].path.clone()],
            data: vec![d[1].path.clone(), d[2].path.clone(), d[4].path.clone()],
            region_size: MIB,
        };
        let sb = create(&spec).unwrap();
        assert_eq!(sb.members.len(), 5);
        assert_eq!(sb.members[0].member, Member::Parity(0));

        // Probe in a shuffled order: identity comes from the superblocks.
        let paths: Vec<PathBuf> = [4, 2, 0, 3, 1].iter().map(|&i| d[i].path.clone()).collect();
        let (inspection, unusable) = inspect(probe_all(&paths), None);
        assert!(unusable.is_empty());
        let inspection = inspection.unwrap();
        let a = &inspection.assembly;
        assert!(inspection.needs_repair.is_empty());
        assert_eq!(a.superblock.generation, 1);
        assert!(a.missing.is_empty() && a.stale.is_empty() && a.foreign.is_empty());
        assert_eq!(a.present[&Member::Parity(0)], d[0].path);
        assert_eq!(a.present[&Member::Parity(1)], d[3].path);
        assert_eq!(a.present[&Member::Data(2)], d[4].path);
        let parity: Vec<_> = a
            .superblock
            .members
            .iter()
            .filter(|m| matches!(m.member, Member::Parity(_)))
            .collect();
        assert!(parity.iter().all(|m| m.state == MemberState::Rebuilding));

        // The bitmap is on the parity disks, clean.
        let p = MemberDisk::open(&d[3].path, false).unwrap();
        let bm = p.read_bitmap(sb.array_uuid).unwrap();
        assert_eq!(bm.dirty_count(), 0);
        assert_eq!(bm.region_size(), MIB);

        // A missing disk, and a damaged copy on another.
        let paths: Vec<PathBuf> = [0, 1, 3, 4].iter().map(|&i| d[i].path.clone()).collect();
        let disk = MemberDisk::open(&d[1].path, true).unwrap();
        let offset = disk.layout().metadata_offset;
        disk.device().write_at(&[0xFF; 512], offset).unwrap();
        let (inspection, _) = inspect(probe_all(&paths), None);
        let inspection = inspection.unwrap();
        assert_eq!(inspection.assembly.missing, vec![Member::Data(1)]);
        assert_eq!(
            inspection.needs_repair,
            vec![(d[1].path.clone(), "superblock copy A".into())]
        );
    }

    #[test]
    fn a_second_array_has_numbers_of_its_own() {
        let d = disks(&[100, 60, 60, 80, 90, 60]);
        let spec = |parity: usize, data: &[usize]| CreateSpec {
            parity: vec![d[parity].path.clone()],
            data: data.iter().map(|&i| d[i].path.clone()).collect(),
            region_size: MIB,
        };
        let first = create(&spec(0, &[1, 2])).unwrap();
        let taken = crate::arrays::slots(&first);
        let second = create_beside(&spec(3, &[4, 5]), &taken).unwrap();
        assert!(crate::arrays::clash(&first, &second).is_empty());
        assert!(crate::arrays::slots(&second).into_iter().eq([2, 3]));
        // The one larger than its parity disk, by its own number.
        let unused = unused(&second, &spec(3, &[4, 5]).data);
        assert_eq!(unused.len(), 1);
        assert_eq!(unused[0].0, d[4].path);

        // Each is found, and is assembled from its own disks.
        let all: Vec<PathBuf> = d.iter().map(|d| d.path.clone()).collect();
        let probes = probe_all(&all);
        let found = crate::arrays::found(&probes);
        assert_eq!(found.len(), 2);
        assert_eq!(found[1].disks.len(), 3);
        let (i, _) = inspect(probes, Some(second.array_uuid));
        let a = i.unwrap().assembly;
        assert_eq!(a.present[&Member::Data(2)], d[4].path);
        assert!(a.missing.is_empty());

        let all = (0..MAX_DATA_SLOTS).collect();
        assert!(create_beside(&spec(3, &[4, 5]), &all).is_err());
    }

    #[test]
    fn replacement_disks() {
        let d = disks(&[100, 100, 60, 60]);
        let sb = create(&CreateSpec {
            parity: vec![d[0].path.clone()],
            data: vec![d[1].path.clone(), d[2].path.clone()],
            region_size: MIB,
        })
        .unwrap();
        let ok = |i: usize, m| check_replacement_disk(&d[i].path, sb.array_uuid, m);
        assert!(ok(3, Member::Data(1)).is_ok(), "blank");
        assert!(ok(2, Member::Data(1)).is_ok(), "its own disk");
        let e = ok(1, Member::Data(1)).unwrap_err().to_string();
        assert!(e.contains("disk 1 of array"), "{e}");
        let e = check_replacement_disk(&d[2].path, Uuid([1; 16]), Member::Data(1)).unwrap_err();
        assert!(e.to_string().contains("of array"), "{e}");
        d[3].open(true).write_at(&[1; 512], 0).unwrap();
        let e = ok(3, Member::Data(1)).unwrap_err().to_string();
        assert!(e.contains("not blank"), "{e}");
    }

    /// A data disk larger than parity is used as far as parity goes.
    #[test]
    fn create_caps_a_larger_data_disk() {
        let d = disks(&[100, 120, 60]);
        let path = |i: usize| d[i].path.clone();
        let data = vec![path(1), path(2)];
        let sb = create(&CreateSpec {
            parity: vec![path(0)],
            data: data.clone(),
            region_size: MIB,
        })
        .unwrap();
        let bytes = |m| {
            sb.members
                .iter()
                .find(|e| e.member == m)
                .unwrap()
                .data_region_bytes
        };
        assert_eq!(bytes(Member::Data(0)), bytes(Member::Parity(0)));
        assert!(bytes(Member::Data(1)) < bytes(Member::Parity(0)));
        let unused = unused(&sb, &data);
        assert_eq!(unused.len(), 1);
        let (p, whole, used) = &unused[0];
        assert_eq!((p, *used), (&path(1), bytes(Member::Parity(0))));
        assert!(*whole > *used + 15 * MIB, "{whole} {used}");
        // Its partition is that size, the rest of the disk unpartitioned.
        let m = MemberDisk::open(&path(1), false).unwrap();
        assert_eq!(m.layout().data_bytes, *used);
        assert!(matches!(crate::scan::probe(&path(1)), Probe::Member { .. }));
    }

    #[test]
    fn create_refuses_bad_specs() {
        let d = disks(&[100, 120, 60]);
        let path = |i: usize| d[i].path.clone();
        let spec = |parity: Vec<PathBuf>, data: Vec<PathBuf>| CreateSpec {
            parity,
            data,
            region_size: MIB,
        };
        // Same disk twice.
        assert!(create(&spec(vec![path(0)], vec![path(0)])).is_err());
        // No data.
        assert!(create(&spec(vec![path(0)], vec![])).is_err());
        // Bad region size.
        let mut s = spec(vec![path(1)], vec![path(0)]);
        s.region_size = 3 * MIB;
        assert!(create(&s).is_err());
        // Nothing was written by any refused attempt.
        for disk in &d {
            assert!(matches!(crate::scan::probe(&disk.path), Probe::NotMember));
        }
    }
}

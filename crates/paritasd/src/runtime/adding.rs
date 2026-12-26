//! Whether a disk can be added to an array, and where: from its superblock
//! alone, so that a disk that cannot be is refused without the array being
//! started for it.

use super::*;
use crate::member::Layout;
use paritas_core::coefficients::{MAX_DATA_SLOTS, MAX_PARITY};

/// Where a new disk goes, and how much of it is used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Place {
    pub(super) member: Member,
    /// The data region that fills the disk.
    pub(super) whole: u64,
    /// What is used of that.
    pub(super) used: u64,
}

/// Refuses a disk while a member is not in use, one with larger blocks than
/// the array's, `block_size`, one that is too small, and one too many.
/// `dev` is only looked at. A data disk gets none of the slots `taken`, which
/// are those of other arrays.
pub(super) fn place(
    sb: &Superblock,
    block_size: u32,
    dev: &BlockDevice,
    parity: bool,
    taken: &BTreeSet<usize>,
) -> Result<Place> {
    let path = dev.path().display();
    if let Some(e) = sb.members.iter().find(|e| e.state != MemberState::Active) {
        return Err(Error::State(format!(
            "{} is {}: a disk can be added only when every member is active",
            crate::names::member_name(e.member),
            crate::names::state_name(e.state)
        )));
    }
    if dev.logical_block_size() > block_size {
        return Err(Error::Invalid(format!(
            "{path} has {}-byte logical blocks, but the array uses {block_size}-byte blocks; \
             its filesystems might not mount on the larger size",
            dev.logical_block_size(),
        )));
    }
    let sizes = |parity: bool| {
        sb.members
            .iter()
            .filter(move |e| matches!(e.member, Member::Parity(_)) == parity)
            .map(|e| e.data_region_bytes)
    };
    let role = if parity { Role::Parity } else { Role::Data };
    let whole = Layout::plan(dev.size(), dev.logical_block_size(), role)
        .ok_or_else(|| Error::Invalid(format!("{path}: disk too small")))?
        .data_bytes;
    if !parity {
        let slot = (0..MAX_DATA_SLOTS)
            .filter(|s| !taken.contains(s))
            .find(|s| sb.members.iter().all(|e| e.member != Member::Data(*s)))
            .ok_or_else(|| Error::State("the array has no free data slot".into()))?;
        return Ok(Place {
            member: Member::Data(slot),
            whole,
            used: whole.min(data_limit(sb)),
        });
    }
    let row = sizes(true).count();
    if row >= MAX_PARITY {
        return Err(Error::State(format!(
            "the array has {row} parity disks already, the most it can have"
        )));
    }
    let largest_data = sizes(false).max().unwrap_or(0);
    if whole < largest_data {
        return Err(Error::Invalid(format!(
            "{path} is too small to be parity: it holds {} of data, and the largest data disk \
             holds {}; a parity disk must be at least as large as every data disk",
            crate::notify::human_bytes(whole),
            crate::notify::human_bytes(largest_data)
        )));
    }
    Ok(Place {
        member: Member::Parity(row),
        whole,
        // The first one can be of any size; the others are covered by the
        // dirty-region bitmap as far as the largest is.
        used: whole.min(sizes(true).max().unwrap_or(u64::MAX)),
    })
}

/// Whether `disk` could be added to the array that `sb` describes, whose
/// disks are `members`, as a data disk or as `parity`. Nothing is written, and
/// the array need not be started; [`Array::add_data_disk`] and
/// [`Array::add_parity_disk`] look again.
pub fn can_add(
    sb: &Superblock,
    members: &[PathBuf],
    disk: &std::path::Path,
    parity: bool,
    taken: &BTreeSet<usize>,
) -> Result<()> {
    // As a start has it: an array made before it was recorded has that of
    // its disks.
    let of_disks = members.iter().filter_map(|p| {
        let dev = BlockDevice::open(p, false).ok()?;
        Some(dev.logical_block_size())
    });
    let block_size = of_disks.max().unwrap_or(512).max(sb.block_size);
    place(
        sb,
        block_size,
        &BlockDevice::open(disk, false)?,
        parity,
        taken,
    )
    .map(drop)
}

#[cfg(test)]
mod tests {
    use super::super::tests::{MIB, Rig, gf_mul};
    use super::*;
    use crate::array::{CreateSpec, create, inspect};
    use crate::device::tests::TempDisk;
    use crate::scan::probe_all;
    use paritas_core::format::superblock::MemberEntry;

    /// What cannot be added is refused by what the disks say, and they are as
    /// they were.
    #[test]
    fn refused_before_the_array_is_started() {
        let rig = Rig::new();
        let images = || -> Vec<Vec<u8>> {
            let disks = rig.disks.iter();
            disks.map(|d| std::fs::read(&d.path).unwrap()).collect()
        };
        let superblock = |skip: &[usize]| {
            let (found, _) = inspect(probe_all(&rig.paths(skip)), None);
            found.unwrap().assembly.next_superblock()
        };
        let asked = |sb: &Superblock, disk: &TempDisk, parity: bool| {
            can_add(sb, &rig.paths(&[]), &disk.path, parity, &BTreeSet::new())
        };
        let refused = |sb: &Superblock, disk: &TempDisk, parity: bool, why: &str| {
            let said = asked(sb, disk, parity).unwrap_err().to_string();
            assert!(said.contains(why), "expected {why}, got {said}");
        };
        let (small, large) = (TempDisk::new(20 * MIB), TempDisk::new(60 * MIB));
        // Parity is not computed yet.
        refused(&superblock(&[]), &large, false, "parity P is rebuilding");
        let (a, _) = rig.start(&[]);
        while a.step().unwrap().is_some() {}
        a.stop().unwrap();
        let before = images();
        let sb = superblock(&[]);
        for (disk, parity) in [(&small, false), (&large, false), (&large, true)] {
            asked(&sb, disk, parity).unwrap();
        }
        refused(&sb, &small, true, "too small to be parity");
        refused(&sb, &TempDisk::new(MIB), false, "too small");
        refused(&superblock(&[3]), &large, false, "disk 2 is missing");
        assert!(images() == before && std::fs::read(&large.path).unwrap() == [0; 60 << 20]);
        // As it was read, so it is done.
        let (a, _) = rig.start(&[]);
        let whole = Layout::plan(60 * MIB, 512, Role::Data).unwrap().data_bytes;
        let none = BTreeSet::new();
        // Not a number that another array has.
        let others = BTreeSet::from([2, 3, 5]);
        let beside = place(&a.superblock(), 512, &large.open(false), false, &others).unwrap();
        let Member::Data(slot) = beside.member else {
            panic!("a parity disk")
        };
        assert!(!others.contains(&slot));
        let place = place(&a.superblock(), 512, &large.open(false), false, &none).unwrap();
        let added = a.add_data_disk(large.open(true)).unwrap();
        assert_eq!((place.member, place.used), (added.member, added.data_bytes));
        assert_eq!((place.whole, added.unused), (whole, whole - place.used));
    }

    fn whole(disk: &TempDisk) -> Vec<u8> {
        let m = MemberDisk::open(&disk.path, false).unwrap();
        let mut buf = vec![0; m.layout().data_bytes as usize];
        m.read_data(&mut buf, 0).unwrap();
        buf
    }

    /// Every parity disk holds what ADR 0004 says, worked out without the
    /// engine's maths.
    fn assert_rows(parity: &[TempDisk], data: &[TempDisk]) {
        let power = |n: usize| (0..n).fold(1u8, |c, _| gf_mul(c, 2));
        let inverse = |a: u8| (1..=255).find(|b| gf_mul(a, *b) == 1).unwrap();
        let data: Vec<Vec<u8>> = data.iter().map(whole).collect();
        for (row, disk) in parity.iter().enumerate() {
            let found = whole(disk);
            let mut want = vec![0; found.len()];
            for (slot, d) in data.iter().enumerate() {
                let c = match row {
                    0 => 1,
                    1 => power(slot),
                    _ => inverse(power(row - 1) ^ inverse(power(slot))),
                };
                let times: Vec<u8> = (0..=255).map(|b| gf_mul(c, b)).collect();
                want.iter_mut()
                    .zip(d)
                    .for_each(|(w, b)| *w ^= times[*b as usize]);
            }
            assert!(found == want, "parity row {row} is wrong");
        }
    }

    /// With six parity disks, any six disks can be lost at once: what was on
    /// them is read from the others, written to, and made anew on new disks.
    #[test]
    fn six_disks_lost_with_six_parity_disks() {
        let mut data: Vec<TempDisk> = [24, 22, 20, 23].map(|s| TempDisk::new(s * MIB)).into();
        let mut parity: Vec<TempDisk> = (0..6).map(|_| TempDisk::new(24 * MIB)).collect();
        let paths =
            |disks: &[TempDisk]| -> Vec<PathBuf> { disks.iter().map(|d| d.path.clone()).collect() };
        // Half of them from the start, the others added.
        create(&CreateSpec {
            parity: paths(&parity[..3]),
            data: paths(&data),
            region_size: MIB,
        })
        .unwrap();
        for (k, d) in data.iter().enumerate() {
            let m = MemberDisk::open(&d.path, true).unwrap();
            let len = m.layout().data_bytes;
            let fill: Vec<u8> = (0..len).map(|i| (i * 31 / 7 + k as u64) as u8).collect();
            m.write_data(&fill, 0).unwrap();
        }
        let start = |parity: &[TempDisk], data: &[TempDisk]| {
            let found = probe_all(&[paths(parity), paths(data)].concat());
            Array::start(found, &StartOptions::default()).unwrap().0
        };
        let finish = |a: &Array| while a.step().unwrap().is_some() {};
        let a = start(&parity[..3], &data);
        finish(&a);
        for (row, disk) in parity.iter().enumerate().skip(3) {
            let added = a.add_parity_disk(disk.open(true)).unwrap();
            assert_eq!(added.member, Member::Parity(row));
            finish(&a);
        }
        assert_eq!(a.health().spare_redundancy, Some(6));
        let seven = TempDisk::new(24 * MIB);
        assert!(a.add_parity_disk(seven.open(true)).is_err());
        for n in 0..60u64 {
            let at = n * 7919 * 4096 % (2 * MIB);
            a.write((n % 4) as usize, at, &[n as u8; 4096], false)
                .unwrap();
        }
        a.stop().unwrap();
        assert_rows(&parity, &data);

        // Every data disk and P and Q; then two data disks and the last four.
        for (rows, slots) in [
            (vec![0, 1], vec![0, 1, 2, 3]),
            (vec![2, 3, 4, 5], vec![1, 2]),
        ] {
            let mut before: Vec<Vec<u8>> = data.iter().map(whole).collect();
            for &row in &rows {
                parity[row] = TempDisk::new(24 * MIB);
            }
            for &slot in &slots {
                data[slot] = TempDisk::new(24 * MIB);
            }
            let a = start(&parity, &data);
            assert_eq!(a.health().spare_redundancy, Some(0));
            for (slot, kept) in before.iter_mut().enumerate() {
                let mut got = vec![0; kept.len()];
                a.read(slot, 0, &mut got).unwrap();
                assert!(got == *kept, "disk {} is not what it was", slot + 1);
                let at = MIB as usize + 8192 * slot;
                a.write(slot, at as u64, &[0xC3; 4096], false).unwrap();
                kept[at..at + 4096].fill(0xC3);
            }
            for &row in &rows {
                a.replace(Member::Parity(row), parity[row].open(true))
                    .unwrap();
            }
            for &slot in &slots {
                a.replace(Member::Data(slot), data[slot].open(true))
                    .unwrap();
            }
            finish(&a);
            assert_eq!(a.health().spare_redundancy, Some(6));
            a.stop().unwrap();
            assert!(data.iter().map(whole).collect::<Vec<_>>() == before);
            assert_rows(&parity, &data);
        }
    }

    #[test]
    fn as_many_as_there_can_be() {
        let rig = Rig::new();
        let (a, _) = rig.start(&[]);
        while a.step().unwrap().is_some() {}
        let mut sb = a.superblock();
        let new = TempDisk::new(60 * MIB);
        let is_parity = |e: &&MemberEntry| matches!(e.member, Member::Parity(_));
        let entry = *sb.members.iter().find(is_parity).unwrap();
        for row in 2..MAX_PARITY {
            let next = place(&sb, 512, &new.open(false), true, &BTreeSet::new()).unwrap();
            assert_eq!(next.member, Member::Parity(row));
            // As far as the largest one there is.
            assert_eq!(next.used, entry.data_region_bytes);
            sb.members.push(MemberEntry {
                member: next.member,
                uuid: uuid_v4(),
                ..entry
            });
        }
        let said = place(&sb, 512, &new.open(false), true, &BTreeSet::new()).unwrap_err();
        assert!(said.to_string().contains("the most it can have"));
        // Blocks larger than the array's.
        let dev = new.open(false).with_file_block_size(4096);
        assert!(place(&a.superblock(), 512, &dev, false, &BTreeSet::new()).is_err());
        place(&a.superblock(), 4096, &dev, false, &BTreeSet::new()).unwrap();
    }
}

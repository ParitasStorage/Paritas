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
/// `dev` is only looked at.
pub(super) fn place(
    sb: &Superblock,
    block_size: u32,
    dev: &BlockDevice,
    parity: bool,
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
) -> Result<()> {
    // As a start has it: an array made before it was recorded has that of
    // its disks.
    let of_disks = members.iter().filter_map(|p| {
        let dev = BlockDevice::open(p, false).ok()?;
        Some(dev.logical_block_size())
    });
    let block_size = of_disks.max().unwrap_or(512).max(sb.block_size);
    place(sb, block_size, &BlockDevice::open(disk, false)?, parity).map(drop)
}

#[cfg(test)]
mod tests {
    use super::super::tests::{MIB, Rig};
    use super::*;
    use crate::array::inspect;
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
            can_add(sb, &rig.paths(&[]), &disk.path, parity)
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
        let place = place(&a.superblock(), 512, &large.open(false), false).unwrap();
        let added = a.add_data_disk(large.open(true)).unwrap();
        assert_eq!((place.member, place.used), (added.member, added.data_bytes));
        assert_eq!((place.whole, added.unused), (whole, whole - place.used));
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
            let next = place(&sb, 512, &new.open(false), true).unwrap();
            assert_eq!(next.member, Member::Parity(row));
            // As far as the largest one there is.
            assert_eq!(next.used, entry.data_region_bytes);
            sb.members.push(MemberEntry {
                member: next.member,
                uuid: uuid_v4(),
                ..entry
            });
        }
        let said = place(&sb, 512, &new.open(false), true).unwrap_err();
        assert!(said.to_string().contains("the most it can have"));
        // Blocks larger than the array's.
        let dev = new.open(false).with_file_block_size(4096);
        assert!(place(&a.superblock(), 512, &dev, false).is_err());
        place(&a.superblock(), 4096, &dev, false).unwrap();
    }
}

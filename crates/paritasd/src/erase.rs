//! Erasing a disk: what says that there is something on it goes, so that it
//! counts as blank, or can be formatted anew.
//!
//! It is quick, as only those places are written that partition tables,
//! filesystems, RAID and LVM are known by: the start and the end of the disk
//! and of each of its partitions, and Btrfs's copies in between. The files'
//! contents are still there, for who looks at the disk with tools for that:
//! whoever gives a disk away overwrites all of it.
//!
//! What may be erased is decided here too ([`refusal`]): never a disk of the
//! array, which has ways of its own to leave it, nor one in use.

use crate::Result;
use crate::control::{DiskContents, DiskInfo};
use crate::device::BlockDevice;
use paritas_core::format::superblock::{SUPERBLOCK_SIZE, Superblock};
use paritas_core::format::{METADATA_PARTITION_OFFSET, SUPERBLOCK_A_OFFSET, SUPERBLOCK_B_OFFSET};
use std::ops::Range;
use std::path::{Path, PathBuf};

const MIB: u64 = 1 << 20;

/// Where Btrfs keeps copies of its superblock, beside the one at 64 KiB:
/// `mount -o` and rescue tools find a filesystem by them.
const BTRFS_COPIES: [u64; 2] = [64 * MIB, 256 << 30];

/// The places that tell what is on a disk, or a partition, of `bytes`.
fn places(bytes: u64) -> Vec<Range<u64>> {
    let end = bytes / MIB * MIB;
    let copies = BTRFS_COPIES.map(|at| at..at + MIB);
    // The start last: cut short, the disk still says what is on it.
    let mut out: Vec<Range<u64>> = copies.into_iter().filter(|r| r.end <= bytes).collect();
    out.push(end.saturating_sub(MIB).min(bytes)..bytes);
    out.push(0..MIB.min(bytes));
    out.retain(|r| !r.is_empty());
    out
}

/// Zeroes what tells what is on `dev`, whose partitions are at
/// `partitions` (in bytes; none for a filesystem on the whole of it), and
/// makes that durable. The partition table goes last: cut short, what is left
/// can be erased again.
pub fn wipe(dev: &BlockDevice, partitions: &[Range<u64>]) -> Result<()> {
    let block = u64::from(dev.logical_block_size());
    for p in partitions {
        // What a partition table says may be anything.
        let p = p.start.min(dev.size())..p.end.min(dev.size());
        for r in places(p.end.saturating_sub(p.start)) {
            let at = (p.start + r.start).next_multiple_of(block)..(p.start + r.end) / block * block;
            if !at.is_empty() {
                dev.zero(at.start, at.end - at.start)?;
            }
        }
    }
    dev.flush()?;
    for r in places(dev.size() / block * block) {
        dev.zero(r.start, r.end - r.start)?;
    }
    dev.flush()
}

/// The superblock of a member of an array that is where it always is on
/// one, if there is one: also on a disk whose partition table is damaged,
/// which otherwise looks like any disk with data.
pub fn superblock(dev: &BlockDevice) -> Option<Superblock> {
    [SUPERBLOCK_A_OFFSET, SUPERBLOCK_B_OFFSET]
        .into_iter()
        .find_map(|at| {
            let mut buf = vec![0; SUPERBLOCK_SIZE];
            dev.read_at(&mut buf, METADATA_PARTITION_OFFSET + at).ok()?;
            Superblock::decode(&buf).ok()
        })
}

/// Why a disk that is not in the array cannot be erased, if it cannot.
/// `array` is the array on this server, if its superblock could be read, and
/// `changing` whether a member's disk is being changed for another.
pub fn refusal(disk: &DiskInfo, array: Option<&Superblock>, changing: bool) -> Option<String> {
    let path = disk.path.display();
    Some(match &disk.contents {
        DiskContents::Data | DiskContents::Replaced { .. } => return None,
        DiskContents::Blank => format!("{path} is blank already"),
        DiskContents::InUse { why } => format!("{path} is in use: {why}"),
        DiskContents::Unreadable { why } => format!("{path} cannot be read: {why}"),
        DiskContents::ThisArray { member } => format!(
            "{path} is {member} of the array, though it is not used now: replace {member} first \
             (paritas replace), or take it out of the array (paritas remove)"
        ),
        DiskContents::Filling { member } if changing => format!(
            "{path} is being filled to become {member}: end that first (paritas swap --cancel)"
        ),
        DiskContents::Filling { .. } => return None,
        // Without knowing the array, it may be of that.
        DiskContents::OtherArray { member, .. } if array.is_none() => format!(
            "{path} is {member} of an array, and which one this server has is not known: a disk \
             of it is not erased"
        ),
        DiskContents::OtherArray { .. } => return None,
    })
}

/// Why `disk` is not the one that was meant: that had the serial number
/// `seen`. A disk gets the name of another that was pulled out.
pub fn another_disk(disk: &DiskInfo, seen: Option<&str>) -> Option<String> {
    let seen = seen.filter(|s| !s.is_empty())?;
    (disk.serial.as_deref() != Some(seen)).then(|| {
        let now = [disk.model.as_deref(), disk.serial.as_deref()];
        let now: Vec<&str> = now.into_iter().flatten().collect();
        format!(
            "{} is another disk now{}, not the one with the serial number {seen}: look at the \
             list of disks again",
            disk.path.display(),
            if now.is_empty() {
                String::new()
            } else {
                format!(" ({})", now.join(", "))
            }
        )
    })
}

/// Why a disk with this superblock on it cannot be erased, if it cannot:
/// [`refusal`] goes by the partition table, which may be damaged.
pub fn still_a_member(
    path: &Path,
    on_it: &Superblock,
    array: Option<&Superblock>,
) -> Option<String> {
    let ours = match array {
        None => true,
        Some(a) => {
            a.array_uuid == on_it.array_uuid
                && a.members.iter().any(|m| m.uuid == on_it.member_uuid)
        }
    };
    ours.then(|| {
        format!(
            "{} is {} of an array whose partition table is damaged: it is not erased",
            path.display(),
            crate::names::member_name(on_it.this_member().member)
        )
    })
}

/// What is asked to be erased.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    /// The filesystem of a data disk of the array, by slot.
    Slot(usize),
    /// A disk that is not in the array.
    Disk(PathBuf),
}

impl Target {
    /// Reads `disk2` or `/dev/sdx`, and what was typed to confirm it, which
    /// has to be the same name.
    pub fn parse(disk: &str, confirm: &str) -> std::result::Result<Target, String> {
        use paritas_core::recovery::Member;
        let disk = disk.trim();
        let (target, word) = if disk.starts_with('/') {
            (Target::Disk(disk.into()), disk.to_string())
        } else {
            match crate::names::parse_member(disk)? {
                Member::Data(slot) => (Target::Slot(slot), format!("disk{}", slot + 1)),
                Member::Parity(_) => {
                    return Err(
                        "a parity disk holds no files, and cannot be erased while it is in the \
                         array: it can be changed for another (paritas swap)"
                            .into(),
                    );
                }
            }
        };
        if confirm.trim() != word {
            return Err(format!(
                "type the disk's name ({word}) to confirm: everything on it is lost"
            ));
        }
        Ok(target)
    }
}

/// Where the kernel sees the partitions of the whole disk `disk`, in bytes.
#[cfg(target_os = "linux")]
pub fn partitions(disk: &Path) -> Vec<Range<u64>> {
    let Some(name) = disk.file_name() else {
        return Vec::new();
    };
    let dir = Path::new("/sys/class/block").join(name);
    let number =
        |p: PathBuf| -> Option<u64> { std::fs::read_to_string(p).ok()?.trim().parse().ok() };
    let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
    entries
        .map(|e| e.path())
        .filter(|p| p.join("partition").exists())
        .filter_map(|p| {
            // Always in units of 512 bytes, whatever the disk's blocks are.
            let start = number(p.join("start"))?.checked_mul(512)?;
            let len = number(p.join("size"))?.checked_mul(512)?;
            Some(start..start.checked_add(len)?)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::tests::TempDisk;
    use paritas_core::format::Uuid;
    use paritas_core::format::superblock::{MemberEntry, MemberState};
    use paritas_core::recovery::Member;

    fn read(dev: &BlockDevice, at: u64) -> u8 {
        let mut buf = [0; 512];
        dev.read_at(&mut buf, at).unwrap();
        assert!(buf.iter().all(|b| *b == buf[0]));
        buf[0]
    }

    #[test]
    fn what_tells_is_gone_and_the_rest_is_left() {
        let size = 100 * MIB + 3 * 512;
        let disk = TempDisk::new(size);
        let dev = disk.open(true);
        dev.write_at(&vec![7; size as usize], 0).unwrap();
        // One partition large enough for a copy of Btrfs's, a tiny one, and
        // what a damaged table may say.
        let parts = [
            MIB..90 * MIB,
            91 * MIB..91 * MIB + 1024,
            95 * MIB..200 * MIB,
            u64::MAX - 5..u64::MAX,
            Range { start: 9, end: 2 },
        ];
        wipe(&dev, &parts).unwrap();
        assert!(crate::array::is_blank(&disk.path).unwrap());
        for at in [
            0,
            MIB - 512,
            64 * MIB,
            MIB,
            2 * MIB - 512,
            65 * MIB,
            90 * MIB - 512,
            91 * MIB,
            95 * MIB,
            99 * MIB,
            size - 512,
        ] {
            assert_eq!(read(&dev, at), 0, "{at}");
        }
        for at in [2 * MIB, 66 * MIB, 89 * MIB - 512, 91 * MIB + 1024, 97 * MIB] {
            assert_eq!(read(&dev, at), 7, "{at}");
        }
        // Smaller than what is looked for.
        let tiny = TempDisk::new(4096);
        wipe(&tiny.open(true), &[0..512, 512..1024]).unwrap();
        // Every place is within, whatever the size.
        for bytes in [
            0,
            1,
            512,
            MIB - 1,
            MIB,
            MIB + 1,
            65 * MIB,
            1 << 40,
            u64::MAX,
        ] {
            assert!(places(bytes).iter().all(|r| r.end <= bytes), "{bytes}");
        }
    }

    fn superblock_of(array: u8, member: u8) -> Superblock {
        Superblock {
            array_uuid: Uuid([array; 16]),
            member_uuid: Uuid([member; 16]),
            generation: 3,
            region_size: MIB,
            clean: true,
            block_size: 4096,
            members: vec![MemberEntry {
                uuid: Uuid([member; 16]),
                member: Member::Data(1),
                state: MemberState::Active,
                data_region_bytes: 10 * MIB,
                checkpoint: 0,
            }],
        }
    }

    fn info(contents: DiskContents) -> DiskInfo {
        DiskInfo {
            path: "/dev/sdx".into(),
            bytes: 1 << 40,
            data_bytes: None,
            model: None,
            serial: None,
            transport: None,
            link_mbps: None,
            contents,
            health: None,
        }
    }

    /// Pulled out and another put in, which has the name now.
    #[test]
    fn not_another_disk_of_that_name() {
        let mut disk = info(DiskContents::Data);
        // Nothing was seen of it, or it says nothing of itself.
        for seen in [None, Some("")] {
            assert_eq!(another_disk(&disk, seen), None);
        }
        assert!(another_disk(&disk, Some("A1")).is_some());
        disk.serial = Some("A1".into());
        assert_eq!(another_disk(&disk, Some("A1")), None);
        disk.model = Some("Example HDD".into());
        let said = another_disk(&disk, Some("B2")).unwrap();
        assert!(
            said.contains("another disk now (Example HDD, A1)"),
            "{said}"
        );
    }

    #[test]
    fn a_disk_of_the_array_is_never_erased() {
        let ours = superblock_of(1, 2);
        let member = || "disk 2".to_string();
        let other = || DiskContents::OtherArray {
            array_uuid: "x".into(),
            member: member(),
        };
        let why = |c, array: Option<&Superblock>, changing| refusal(&info(c), array, changing);
        for (contents, says) in [
            (DiskContents::Blank, "blank already"),
            (DiskContents::ThisArray { member: member() }, "of the array"),
            (
                DiskContents::InUse {
                    why: "mounted at /x".into(),
                },
                "mounted at /x",
            ),
            (
                DiskContents::Unreadable { why: "bad".into() },
                "cannot be read",
            ),
        ] {
            for array in [None, Some(&ours)] {
                let said = why(contents.clone(), array, false).unwrap();
                assert!(said.contains(says), "{said}");
            }
        }
        let filling = || DiskContents::Filling { member: member() };
        assert!(
            why(filling(), Some(&ours), true)
                .unwrap()
                .contains("--cancel")
        );
        // Another array's, only if this one's is known not to be that.
        assert!(why(other(), None, false).is_some());
        for contents in [
            DiskContents::Data,
            DiskContents::Replaced { member: member() },
            filling(),
            other(),
        ] {
            assert_eq!(why(contents, Some(&ours), false), None);
        }
    }

    /// Its partition table damaged, a member looks like a disk with data.
    #[test]
    fn a_member_is_known_without_its_partition_table() {
        let disk = TempDisk::new(40 * MIB);
        let dev = disk.open(true);
        assert_eq!(superblock(&dev), None);
        let ours = superblock_of(1, 2);
        let at = METADATA_PARTITION_OFFSET + SUPERBLOCK_B_OFFSET;
        dev.write_at(&ours.encode().unwrap(), at).unwrap();
        let found = superblock(&dev).unwrap();
        assert_eq!(found, ours);
        let said = still_a_member(&disk.path, &found, Some(&ours)).unwrap();
        assert!(said.contains("disk 2 of an array"), "{said}");
        assert!(still_a_member(&disk.path, &found, None).is_some());
        // Of another, or no more.
        for array in [superblock_of(3, 2), superblock_of(1, 4)] {
            assert_eq!(still_a_member(&disk.path, &found, Some(&array)), None);
        }
        // Damaged itself, it is none.
        dev.write_at(&[9; 512], at + 512).unwrap();
        assert_eq!(superblock(&dev), None);
        // Too small to be one.
        assert_eq!(superblock(&TempDisk::new(MIB).open(false)), None);
    }

    #[test]
    fn its_name_has_to_be_typed() {
        let slot = |s: &str, c: &str| Target::parse(s, c);
        assert_eq!(slot("disk 2", " disk2 "), Ok(Target::Slot(1)));
        assert_eq!(slot("disk2", "disk2"), Ok(Target::Slot(1)));
        assert_eq!(
            slot("/dev/sdx", "/dev/sdx"),
            Ok(Target::Disk("/dev/sdx".into()))
        );
        for (disk, confirm) in [
            ("disk2", ""),
            ("disk2", "disk 3"),
            ("disk2", "yes"),
            ("/dev/sdx", "/dev/sdy"),
            ("/dev/sdx", "sdx"),
        ] {
            let said = slot(disk, confirm).unwrap_err();
            assert!(said.contains("to confirm"), "{said}");
        }
        assert!(slot("P", "P").unwrap_err().contains("parity disk"));
        for bad in ["", "sdx", "disk0", "disk", "../dev/sdx"] {
            assert!(slot(bad, bad).is_err(), "{bad}");
        }
    }
}

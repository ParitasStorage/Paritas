//! A member disk: its partition layout, and its superblocks and bitmap.
//!
//! Every member has a GPT with two partitions (design doc §2): the 16 MiB
//! metadata partition at 1 MiB, and the data region directly after it,
//! filling the rest of the disk rounded down to 1 MiB. Offsets here are bytes
//! from the start of the whole disk; the partition devices are not used.

use crate::device::BlockDevice;
use crate::gpt::{self, Geometry, Partition};
use crate::random::uuid_v4;
use crate::{Error, Result};
use paritas_core::format::bitmap::{self, DirtyBitmap};
use paritas_core::format::filling::{self, Filling};
use paritas_core::format::growing::{self, Growing};
use paritas_core::format::outdated::{self, OutOfDate};
use paritas_core::format::superblock::{CopyStatus, SUPERBLOCK_SIZE, Superblock, choose_copy};
use paritas_core::format::{
    BITMAP_SLOT_BYTES, BITMAP_SLOT_OFFSETS, DATA_PARTITION_ALIGN, DATA_PARTITION_OFFSET,
    LINUX_FILESYSTEM_PARTITION_TYPE, METADATA_PARTITION_BYTES, METADATA_PARTITION_OFFSET,
    METADATA_PARTITION_TYPE, MIN_REGION_SIZE, PARITY_PARTITION_TYPE, SUPERBLOCK_A_OFFSET,
    SUPERBLOCK_B_OFFSET, Uuid,
};
use paritas_core::recovery::Member;
use std::collections::VecDeque;
use std::ops::Range;
use std::path::Path;

/// Whether a disk holds data or parity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// A data disk: its data region holds a filesystem.
    Data,
    /// A parity disk: its data region holds raw parity.
    Parity,
}

impl Role {
    /// The role of a member.
    pub fn of(member: Member) -> Role {
        match member {
            Member::Data(_) => Role::Data,
            Member::Parity(_) => Role::Parity,
        }
    }

    /// The GPT type of the data region partition for this role.
    pub fn partition_type(self) -> Uuid {
        match self {
            Role::Data => LINUX_FILESYSTEM_PARTITION_TYPE,
            Role::Parity => PARITY_PARTITION_TYPE,
        }
    }
}

/// Where a member's partitions are, in bytes from the start of the disk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layout {
    /// Offset of the metadata partition.
    pub metadata_offset: u64,
    /// Offset of the data region.
    pub data_offset: u64,
    /// Size of the data region.
    pub data_bytes: u64,
    /// Partition number of the data region (2 when Paritas created it).
    pub data_partition: u32,
    /// GPT type of the data region partition.
    pub data_type: Uuid,
}

impl Layout {
    /// The layout Paritas gives a disk of `size` bytes, or `None` if it is too small.
    pub fn plan(size: u64, block_size: u32, role: Role) -> Option<Layout> {
        let g = Geometry::new(size, block_size)?;
        let usable_end = (g.last_usable_lba + 1) * block_size as u64;
        let data_end = usable_end / DATA_PARTITION_ALIGN * DATA_PARTITION_ALIGN;
        let data_bytes = data_end.checked_sub(DATA_PARTITION_OFFSET)?;
        (data_bytes >= MIN_REGION_SIZE).then_some(Layout {
            metadata_offset: METADATA_PARTITION_OFFSET,
            data_offset: DATA_PARTITION_OFFSET,
            data_bytes,
            data_partition: 2,
            data_type: role.partition_type(),
        })
    }

    /// Finds the layout in a partition table: the one metadata partition, and
    /// the partition starting right after it. `None` if there is no metadata partition.
    pub fn find(table: &gpt::Gpt) -> std::result::Result<Option<Layout>, String> {
        let bs = table.block_size;
        let mut meta = table
            .partitions
            .iter()
            .filter(|p| p.type_guid == METADATA_PARTITION_TYPE);
        let Some(m) = meta.next() else {
            return Ok(None);
        };
        if meta.next().is_some() {
            return Err("more than one Paritas metadata partition".into());
        }
        if m.len(bs) != METADATA_PARTITION_BYTES || m.offset(bs) % 4096 != 0 {
            return Err(format!(
                "metadata partition is {} bytes at {} (expected {METADATA_PARTITION_BYTES}, 4 KiB aligned)",
                m.len(bs),
                m.offset(bs)
            ));
        }
        let d = table
            .partitions
            .iter()
            .find(|p| Some(p.first_lba) == m.last_lba.checked_add(1))
            .ok_or("no data region partition after the metadata partition")?;
        Ok(Some(Layout {
            metadata_offset: m.offset(bs),
            data_offset: d.offset(bs),
            data_bytes: d.len(bs),
            data_partition: d.number,
            data_type: d.type_guid,
        }))
    }

    /// The partition entries for this layout.
    fn partitions(&self, block_size: u32, role: Role) -> Vec<Partition> {
        let bs = block_size as u64;
        let span = |number, type_guid, offset: u64, len: u64, name: &str| Partition {
            number,
            type_guid,
            unique_guid: uuid_v4(),
            first_lba: offset / bs,
            last_lba: (offset + len) / bs - 1,
            name: name.into(),
        };
        vec![
            span(
                1,
                METADATA_PARTITION_TYPE,
                self.metadata_offset,
                METADATA_PARTITION_BYTES,
                "paritas-metadata",
            ),
            span(
                2,
                role.partition_type(),
                self.data_offset,
                self.data_bytes,
                match role {
                    Role::Data => DATA_NAME,
                    Role::Parity => "paritas-parity",
                },
            ),
        ]
    }
}

/// The name of a data disk's data partition.
const DATA_NAME: &str = "paritas-data";

/// Its name while it is made larger than the member table says, until the
/// table does: see [`MemberDisk::resize`].
const GROWING_NAME: &str = "paritas-growing";

/// Which superblock copy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Copy {
    /// Copy A, at the start of the metadata partition. Written first.
    A,
    /// Copy B, at the end of the metadata partition.
    B,
}

/// An open member disk.
#[derive(Debug)]
pub struct MemberDisk {
    dev: BlockDevice,
    layout: Layout,
    table: gpt::Gpt,
    /// The disk that is to take this one's place, while it is filled.
    twin: Option<Twin>,
}

/// A disk being filled to take a member disk's place (see
/// [`crate::runtime`]'s `swap`). What is written to the member below the
/// place reached is written to it too. Its errors are kept, not returned:
/// they end the change of the disk, and are nothing to who wrote.
#[derive(Debug)]
pub struct Twin {
    disk: Box<MemberDisk>,
    reached: std::sync::atomic::AtomicU64,
    failed: std::sync::Mutex<Option<String>>,
    /// What the record on it says (see [`paritas_core::format::filling`]).
    record: std::sync::Mutex<Filling>,
    /// Below the place reached, where it may lack what was being written
    /// when the server went down: to be copied again.
    stale: std::sync::Mutex<VecDeque<Range<u64>>>,
}

impl Twin {
    /// Its path.
    pub fn path(&self) -> &Path {
        self.disk.path()
    }

    /// The size of its data region.
    pub fn bytes(&self) -> u64 {
        self.disk.layout.data_bytes
    }

    /// How far it holds what the member does. Only changed with everything
    /// up to the new place locked against writes.
    pub fn reached(&self) -> u64 {
        self.reached.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Moves that place on.
    pub fn reach(&self, to: u64) {
        self.reached.store(to, std::sync::atomic::Ordering::SeqCst);
    }

    /// Why it cannot be used, if it cannot.
    pub fn failure(&self) -> Option<String> {
        self.failed.lock().unwrap().clone()
    }

    /// Notes why it cannot be used.
    pub fn fail(&self, why: String) {
        self.failed.lock().unwrap().get_or_insert(why);
    }

    /// The first range to copy again, if any is left.
    pub fn stale(&self) -> Option<Range<u64>> {
        self.stale.lock().unwrap().front().cloned()
    }

    /// Whether some of `range` is to be copied again.
    pub fn is_stale(&self, range: &Range<u64>) -> bool {
        let stale = self.stale.lock().unwrap();
        stale
            .iter()
            .any(|r| r.start < range.end && range.start < r.end)
    }

    /// Notes that the first of them was copied again.
    pub fn freshened(&self) {
        self.stale.lock().unwrap().pop_front();
    }

    /// Which filling it is.
    pub fn uuid(&self) -> Uuid {
        self.record.lock().unwrap().uuid
    }

    /// Makes what it holds durable, and records how far that is: what a
    /// restart goes on from.
    pub fn checkpoint(&self, generation: u64) {
        // Before the flush: nothing copied after it is counted.
        let whole = self.stale().map_or(u64::MAX, |r| r.start);
        let reached = self.reached().min(whole);
        self.flush();
        self.record.lock().unwrap().reached = reached;
        self.write_record(generation);
    }

    /// Writes the record, as far as it was made durable last, for the
    /// superblock `generation`. Not if the disk failed: it may lack
    /// something then.
    pub fn write_record(&self, generation: u64) {
        let mut record = self.record.lock().unwrap();
        record.generation = generation;
        let (slot, bytes) = record.encode_next();
        self.try_to(|d| {
            d.write_filling(slot, &bytes)?;
            d.dev.flush()
        });
    }

    fn try_to(&self, op: impl FnOnce(&MemberDisk) -> Result<()>) {
        if self.failure().is_none() {
            if let Err(e) = op(&self.disk) {
                self.fail(format!("the new disk failed: {e}"));
            }
        }
    }

    /// Writes to it.
    pub fn write(&self, buf: &[u8], offset: u64) {
        self.try_to(|d| d.write_data(buf, offset));
    }

    /// Writes what was written to the member, as far as it is filled.
    fn mirror(&self, buf: &[u8], offset: u64) {
        let reached = self.reached();
        if offset < reached {
            let n = buf.len().min((reached - offset) as usize);
            self.write(&buf[..n], offset);
        }
    }

    /// Writes zeros to it.
    pub fn zero(&self, range: &std::ops::Range<u64>) {
        self.try_to(|d| {
            let at = d.data_range(range.start, (range.end - range.start) as usize)?;
            d.dev.zero(at, range.end - range.start)
        });
    }

    /// Makes what was written to it durable.
    pub fn flush(&self) {
        self.try_to(MemberDisk::flush);
    }

    /// The disk, by itself.
    pub fn into_disk(self) -> MemberDisk {
        *self.disk
    }
}

impl MemberDisk {
    /// Opens a disk and finds its member layout.
    pub fn open(path: &Path, writable: bool) -> Result<MemberDisk> {
        let disk = MemberDisk::from_device(BlockDevice::open(path, writable)?)?;
        if writable {
            disk.protect_partitions();
        }
        Ok(disk)
    }

    /// Makes the disk's partitions read-only, so nothing writes under parity
    /// (see [`BlockDevice::protect_partitions`]). Only warns if it cannot.
    pub fn protect_partitions(&self) {
        if let Err(e) = self.dev.protect_partitions() {
            eprintln!("paritasd: warning: {e}");
        }
    }

    /// Has the kernel re-read the partition table, then makes the
    /// partitions read-only again.
    pub fn reread_partitions(&self) -> Result<()> {
        self.dev.reread_partitions()?;
        self.protect_partitions();
        Ok(())
    }

    /// Finds the member layout on an open device.
    pub fn from_device(dev: BlockDevice) -> Result<MemberDisk> {
        let not_member = || Error::NotMember(dev.path().into());
        let table = gpt::read(&dev)?.ok_or_else(not_member)?;
        let layout = Layout::find(&table)
            .map_err(|why| Error::layout(dev.path(), why))?
            .ok_or_else(not_member)?;
        if layout
            .data_offset
            .checked_add(layout.data_bytes)
            .is_none_or(|end| end > dev.size())
        {
            return Err(Error::layout(
                dev.path(),
                "data region extends past the end of the disk",
            ));
        }
        Ok(MemberDisk {
            dev,
            layout,
            table,
            twin: None,
        })
    }

    /// Partitions a disk as a new member, destroying its contents: wipes the
    /// start and end of the disk (old partition tables and filesystem
    /// signatures), zeroes the metadata partition, and writes the GPT.
    pub fn initialise(dev: BlockDevice, role: Role) -> Result<MemberDisk> {
        MemberDisk::initialise_sized(dev, role, None)
    }

    /// [`initialise`](Self::initialise), with a data region of exactly
    /// `data_bytes` if given (the rest of the disk is left unpartitioned), as
    /// when a disk replaces a member of that size.
    pub fn initialise_sized(
        dev: BlockDevice,
        role: Role,
        data_bytes: Option<u64>,
    ) -> Result<MemberDisk> {
        let mut layout = Layout::plan(dev.size(), dev.logical_block_size(), role)
            .ok_or_else(|| Error::Invalid(format!("{}: disk too small", dev.path().display())))?;
        if let Some(want) = data_bytes {
            if want > layout.data_bytes {
                return Err(Error::Invalid(format!(
                    "{}: disk too small: its data region would be {} bytes, {want} are needed",
                    dev.path().display(),
                    layout.data_bytes
                )));
            }
            if want % DATA_PARTITION_ALIGN != 0 {
                return Err(Error::Invalid(format!(
                    "data region size {want} is not a multiple of {DATA_PARTITION_ALIGN}"
                )));
            }
            layout.data_bytes = want;
        }
        let tail = 1 << 20;
        dev.zero(0, layout.data_offset + (1 << 20))?;
        let end = dev.size() / tail * tail;
        dev.zero(end - tail, tail)?;
        // Its data region starts and ends empty, so that what is found there
        // later was put there by someone.
        dev.zero(layout.data_offset + layout.data_bytes - tail, tail)?;
        gpt::write(
            &dev,
            uuid_v4(),
            &layout.partitions(dev.logical_block_size(), role),
        )?;
        dev.flush()?;
        let table = gpt::read(&dev)?.ok_or_else(|| Error::NotMember(dev.path().into()))?;
        Ok(MemberDisk {
            dev,
            layout,
            table,
            twin: None,
        })
    }

    /// The device.
    pub fn device(&self) -> &BlockDevice {
        &self.dev
    }

    /// The disk's path.
    pub fn path(&self) -> &Path {
        self.dev.path()
    }

    /// Where its partitions are.
    pub fn layout(&self) -> &Layout {
        &self.layout
    }

    /// Whether the primary GPT is damaged (the backup was used).
    pub fn gpt_needs_repair(&self) -> bool {
        !self.table.primary_valid
    }

    /// Rewrites both GPT copies from the table that was read, repairing a
    /// damaged primary, and has the kernel re-read it. Flushes.
    pub fn repair_gpt(&mut self) -> Result<()> {
        gpt::write(&self.dev, self.table.disk_guid, &self.table.partitions)?;
        self.dev.flush()?;
        self.reread_partitions()?;
        self.table.primary_valid = true;
        Ok(())
    }

    /// The table's entry of the data region.
    fn data_partition(&self) -> &Partition {
        let ours = |p: &&Partition| p.number == self.layout.data_partition;
        let mut parts = self.table.partitions.iter();
        parts.find(ours).expect("the layout was found in it")
    }

    /// How large the data region could be: up to the end of the disk, or up
    /// to a partition behind it, which someone else made.
    pub fn most_bytes(&self) -> u64 {
        let bs = self.dev.logical_block_size();
        let Some(g) = Geometry::new(self.dev.size(), bs) else {
            return self.layout.data_bytes;
        };
        let end = self
            .table
            .partitions
            .iter()
            .map(|p| p.offset(bs))
            .filter(|at| *at > self.layout.data_offset)
            .fold((g.last_usable_lba + 1) * bs as u64, u64::min);
        (end.saturating_sub(self.layout.data_offset) / DATA_PARTITION_ALIGN * DATA_PARTITION_ALIGN)
            .max(self.layout.data_bytes)
    }

    /// Whether there is a partition behind the data region, which someone
    /// else made.
    pub fn has_partition_behind(&self) -> bool {
        let bs = self.dev.logical_block_size();
        let mut parts = self.table.partitions.iter();
        parts.any(|p| p.offset(bs) > self.layout.data_offset)
    }

    /// Whether the partitions on the disk are still those that were read
    /// when it was opened: nobody made one since in what looked free.
    pub fn partitions_unchanged(&self) -> Result<bool> {
        let now = gpt::read(&self.dev)?;
        Ok(now.is_some_and(|t| t.partitions == self.table.partitions))
    }

    /// Writes zeros behind the data region, where no partition is; `range`
    /// is relative to its start. For the data region to grow into.
    pub fn zero_behind(&self, range: &Range<u64>) -> Result<()> {
        if range.start < self.layout.data_bytes || range.end > self.most_bytes() {
            return Err(Error::Invalid(format!(
                "{}: {} to {} is not free behind the data region",
                self.path().display(),
                range.start,
                range.end
            )));
        }
        let at = self.layout.data_offset + range.start;
        self.dev.zero(at, range.end - range.start)
    }

    /// Whether `range` behind the data region is zeros.
    pub fn is_zero_behind(&self, range: &Range<u64>) -> Result<bool> {
        let mut buf = vec![0u8; (range.end - range.start) as usize];
        self.dev
            .read_at(&mut buf, self.layout.data_offset + range.start)?;
        Ok(buf.iter().all(|b| *b == 0))
    }

    /// Whether the partition table says that the data region was being made
    /// larger.
    pub fn is_growing(&self) -> bool {
        self.data_partition().name == GROWING_NAME
    }

    /// Makes the data partition `bytes` large, durably. While `growing`, its
    /// name says that the array's member table may not know of the size yet:
    /// size and name change in one, and a crash between this and the
    /// superblocks finds a disk that is larger than its entry and says why
    /// (see [`check_against`](Self::check_against)). The caller has made sure
    /// of what is there.
    pub fn resize(&mut self, bytes: u64, growing: bool) -> Result<()> {
        if bytes == 0 || bytes % DATA_PARTITION_ALIGN != 0 || bytes > self.most_bytes() {
            return Err(Error::Invalid(format!(
                "{}: the data region cannot be {bytes} bytes",
                self.path().display()
            )));
        }
        let bs = self.dev.logical_block_size() as u64;
        let mut table = self.table.clone();
        for p in &mut table.partitions {
            if p.number == self.layout.data_partition {
                p.last_lba = (self.layout.data_offset + bytes) / bs - 1;
                p.name = if growing { GROWING_NAME } else { DATA_NAME }.into();
            }
        }
        gpt::write(&self.dev, table.disk_guid, &table.partitions)?;
        self.dev.flush()?;
        table.primary_valid = true;
        self.table = table;
        self.layout.data_bytes = bytes;
        Ok(())
    }

    /// Makes a disk taken out of its array an ordinary one: the array's own
    /// partition goes, with the superblock that says which member it was,
    /// and its data region stays, with what is on it, as its only partition.
    pub fn release(&self) -> Result<()> {
        let data: Vec<gpt::Partition> = self
            .table
            .partitions
            .iter()
            .filter(|p| p.offset(self.dev.logical_block_size()) == self.layout.data_offset)
            .cloned()
            .collect();
        // The superblocks first: cut short here, it is no member any more.
        let metadata = self.layout.data_offset - self.layout.metadata_offset;
        self.dev.zero(self.layout.metadata_offset, metadata)?;
        self.dev.flush()?;
        gpt::write(&self.dev, self.table.disk_guid, &data)?;
        self.dev.flush()
    }

    /// Leaves the disk blank: no partitions, no superblock.
    pub fn wipe(&self) -> Result<()> {
        let tail = 1 << 20;
        self.dev.zero(0, self.layout.data_offset + tail)?;
        let end = self.dev.size() / tail * tail;
        self.dev.zero(end - tail, tail)?;
        self.dev.flush()
    }

    /// Has `disk` filled to take this one's place, from where `record` says,
    /// and `stale` copied again.
    pub fn attach_twin(&mut self, disk: MemberDisk, record: Filling, stale: Vec<Range<u64>>) {
        self.twin = Some(Twin {
            disk: Box::new(disk),
            reached: std::sync::atomic::AtomicU64::new(record.reached),
            failed: std::sync::Mutex::new(None),
            record: std::sync::Mutex::new(record),
            stale: std::sync::Mutex::new(stale.into()),
        });
    }

    /// The disk that is to take this one's place, if there is one.
    pub fn twin(&self) -> Option<&Twin> {
        self.twin.as_ref()
    }

    /// Parts from it.
    pub fn take_twin(&mut self) -> Option<Twin> {
        self.twin.take()
    }

    fn data_range(&self, offset: u64, len: usize) -> Result<u64> {
        if offset
            .checked_add(len as u64)
            .is_none_or(|end| end > self.layout.data_bytes)
        {
            return Err(Error::Invalid(format!(
                "{}: {len} bytes at {offset} is past the end of the data region ({} bytes)",
                self.path().display(),
                self.layout.data_bytes
            )));
        }
        Ok(self.layout.data_offset + offset)
    }

    /// Reads from the data region, at an offset relative to its start.
    pub fn read_data(&self, buf: &mut [u8], offset: u64) -> Result<()> {
        let at = self.data_range(offset, buf.len())?;
        self.dev.read_at(buf, at)
    }

    /// Writes to the data region, at an offset relative to its start.
    pub fn write_data(&self, buf: &[u8], offset: u64) -> Result<()> {
        let at = self.data_range(offset, buf.len())?;
        self.dev.write_at(buf, at)?;
        if let Some(t) = &self.twin {
            t.mirror(buf, offset);
        }
        Ok(())
    }

    /// Reads both superblock copies and chooses one.
    pub fn read_superblock(&self) -> Result<(Superblock, CopyStatus)> {
        let mut a = vec![0u8; SUPERBLOCK_SIZE];
        let mut b = vec![0u8; SUPERBLOCK_SIZE];
        self.dev
            .read_at(&mut a, self.layout.metadata_offset + SUPERBLOCK_A_OFFSET)?;
        self.dev
            .read_at(&mut b, self.layout.metadata_offset + SUPERBLOCK_B_OFFSET)?;
        choose_copy(&a, &b).map_err(Error::format(self.path(), "superblock"))
    }

    /// Writes one superblock copy. The superblock's `member_uuid` must be
    /// this disk's. Not durable until [`flush`](Self::flush).
    pub fn write_superblock(&self, sb: &Superblock, copy: Copy) -> Result<()> {
        let bytes = sb
            .encode()
            .map_err(Error::format(self.path(), "superblock"))?;
        let offset = match copy {
            Copy::A => SUPERBLOCK_A_OFFSET,
            Copy::B => SUPERBLOCK_B_OFFSET,
        };
        self.dev
            .write_at(&bytes, self.layout.metadata_offset + offset)
    }

    /// Reads both bitmap slots and chooses one.
    pub fn read_bitmap(&self, array_uuid: Uuid) -> Result<DirtyBitmap> {
        let mut slots = [
            vec![0u8; BITMAP_SLOT_BYTES as usize],
            vec![0u8; BITMAP_SLOT_BYTES as usize],
        ];
        for (slot, buf) in slots.iter_mut().enumerate() {
            self.dev
                .read_at(buf, self.layout.metadata_offset + BITMAP_SLOT_OFFSETS[slot])?;
        }
        bitmap::choose_slot(&slots[0], &slots[1], array_uuid)
            .map_err(Error::format(self.path(), "dirty bitmap"))
    }

    /// Writes an encoded bitmap to a slot, as returned by
    /// [`DirtyBitmap::encode_next`]. Not durable until [`flush`](Self::flush).
    pub fn write_bitmap(&self, slot: usize, bytes: &[u8]) -> Result<()> {
        assert!(
            bytes.len() as u64 <= BITMAP_SLOT_BYTES,
            "bitmap larger than its slot"
        );
        let bs = self.dev.logical_block_size() as usize;
        let mut padded = bytes.to_vec();
        padded.resize(bytes.len().next_multiple_of(bs), 0);
        self.dev.write_at(
            &padded,
            self.layout.metadata_offset + BITMAP_SLOT_OFFSETS[slot],
        )
    }

    /// Reads the out-of-date record (parity disks only).
    pub fn read_outdated(&self, array_uuid: Uuid) -> Result<OutOfDate> {
        let mut slots = [
            vec![0u8; outdated::SLOT_BYTES as usize],
            vec![0u8; outdated::SLOT_BYTES as usize],
        ];
        for (slot, buf) in slots.iter_mut().enumerate() {
            self.dev.read_at(
                buf,
                self.layout.metadata_offset + outdated::SLOT_OFFSETS[slot],
            )?;
        }
        outdated::choose_slot(&slots[0], &slots[1], array_uuid)
            .map_err(Error::format(self.path(), "out-of-date record"))
    }

    /// Writes an encoded out-of-date record to a slot, as returned by
    /// [`OutOfDate::encode_next`]. Not durable until [`flush`](Self::flush).
    pub fn write_outdated(&self, slot: usize, bytes: &[u8]) -> Result<()> {
        assert!(
            bytes.len() as u64 <= outdated::SLOT_BYTES,
            "record larger than its slot"
        );
        let bs = self.dev.logical_block_size() as usize;
        let mut padded = bytes.to_vec();
        padded.resize(bytes.len().next_multiple_of(bs), 0);
        self.dev.write_at(
            &padded,
            self.layout.metadata_offset + outdated::SLOT_OFFSETS[slot],
        )
    }

    /// Reads both slots of the lost-bytes record, as they are (see
    /// [`paritas_core::format::lost::choose`]).
    pub fn read_lost_slots(&self) -> Result<[Vec<u8>; 2]> {
        use paritas_core::format::lost;
        let mut slots = [
            vec![0u8; lost::SLOT_BYTES as usize],
            vec![0u8; lost::SLOT_BYTES as usize],
        ];
        for (slot, buf) in slots.iter_mut().enumerate() {
            self.dev
                .read_at(buf, self.layout.metadata_offset + lost::SLOT_OFFSETS[slot])?;
        }
        Ok(slots)
    }

    /// Writes an encoded lost-bytes record to a slot, as returned by
    /// [`paritas_core::format::lost::Lost::encode_next`]. Not durable until
    /// [`flush`](Self::flush).
    pub fn write_lost(&self, slot: usize, bytes: &[u8]) -> Result<()> {
        use paritas_core::format::lost;
        assert!(
            bytes.len() as u64 <= lost::SLOT_BYTES,
            "record larger than its slot"
        );
        let bs = self.dev.logical_block_size() as usize;
        let mut padded = bytes.to_vec();
        padded.resize(bytes.len().next_multiple_of(bs), 0);
        self.dev.write_at(
            &padded,
            self.layout.metadata_offset + lost::SLOT_OFFSETS[slot],
        )
    }

    /// The record of a disk being filled to take a member's place, if this
    /// is one.
    pub fn read_filling(&self) -> Result<Option<Filling>> {
        let mut slots = [
            vec![0u8; filling::SLOT_BYTES as usize],
            vec![0u8; filling::SLOT_BYTES as usize],
        ];
        for (slot, buf) in slots.iter_mut().enumerate() {
            self.dev.read_at(
                buf,
                self.layout.metadata_offset + filling::SLOT_OFFSETS[slot],
            )?;
        }
        Ok(filling::choose(&slots))
    }

    /// Writes that record to a slot, as returned by
    /// [`Filling::encode_next`]. Not durable until [`flush`](Self::flush).
    fn write_filling(&self, slot: usize, bytes: &[u8]) -> Result<()> {
        self.dev.write_at(
            bytes,
            self.layout.metadata_offset + filling::SLOT_OFFSETS[slot],
        )
    }

    /// Erases that record: the disk becomes the member.
    pub fn erase_filling(&self) -> Result<()> {
        let zeros = vec![0u8; filling::SLOT_BYTES as usize];
        (0..2).try_for_each(|slot| self.write_filling(slot, &zeros))
    }

    /// The record of the disk's end being zeroed, if there is one.
    pub fn read_growing(&self) -> Result<Option<Growing>> {
        let mut slots = [
            vec![0u8; filling::SLOT_BYTES as usize],
            vec![0u8; filling::SLOT_BYTES as usize],
        ];
        for (slot, buf) in slots.iter_mut().enumerate() {
            self.dev.read_at(
                buf,
                self.layout.metadata_offset + filling::SLOT_OFFSETS[slot],
            )?;
        }
        Ok(growing::choose(&slots))
    }

    /// Writes that record, durably, after making durable what it tells of.
    pub fn write_growing(&self, record: &mut Growing) -> Result<()> {
        self.dev.flush()?;
        let (slot, bytes) = record.encode_next();
        self.write_filling(slot, &bytes)?;
        self.dev.flush()
    }

    /// Erases that record. The slots are those of the filling record.
    pub fn erase_growing(&self) -> Result<()> {
        self.erase_filling()?;
        self.dev.flush()
    }

    /// Makes completed writes durable.
    pub fn flush(&self) -> Result<()> {
        self.dev.flush()?;
        if let Some(t) = &self.twin {
            t.flush();
        }
        Ok(())
    }

    /// Checks the disk against its entry in a superblock: the data region's
    /// size and partition type must match. It may be larger if it says that it
    /// was being made so: what is behind the entry's size is zeros, and is not
    /// used.
    pub fn check_against(&self, sb: &Superblock) -> Result<()> {
        let entry = sb
            .members
            .iter()
            .find(|m| m.uuid == sb.member_uuid)
            .ok_or_else(|| Error::layout(self.path(), "superblock does not list this disk"))?;
        let grew = self.is_growing() && self.layout.data_bytes > entry.data_region_bytes;
        if entry.data_region_bytes != self.layout.data_bytes && !grew {
            return Err(Error::layout(
                self.path(),
                format!(
                    "data region partition is {} bytes but the array recorded {}",
                    self.layout.data_bytes, entry.data_region_bytes
                ),
            ));
        }
        let expected = Role::of(entry.member).partition_type();
        if self.layout.data_type != expected {
            return Err(Error::layout(
                self.path(),
                format!(
                    "data region partition type is {} but {} needs {expected}",
                    self.layout.data_type, entry.member
                ),
            ));
        }
        Ok(())
    }
}

/// Flushes several disks at once, one thread each.
pub fn flush_parallel<'a>(disks: impl IntoIterator<Item = &'a MemberDisk>) -> Result<()> {
    std::thread::scope(|s| {
        let handles: Vec<_> = disks
            .into_iter()
            .map(|d| s.spawn(move || d.flush()))
            .collect();
        handles
            .into_iter()
            .try_for_each(|h| h.join().expect("flush thread panicked"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::tests::TempDisk;
    use paritas_core::format::DEFAULT_REGION_SIZE;
    use paritas_core::format::superblock::{MemberEntry, MemberState};

    const MIB: u64 = 1 << 20;

    #[test]
    fn plan() {
        // 100 MiB disk, 512-byte blocks: backup GPT takes the last 33 blocks,
        // so the data region ends at 99 MiB.
        let l = Layout::plan(100 * MIB, 512, Role::Data).unwrap();
        assert_eq!(l.metadata_offset, MIB);
        assert_eq!(l.data_offset, 17 * MIB);
        assert_eq!(l.data_bytes, 82 * MIB);
        assert_eq!(
            Layout::plan(100 * MIB + 3 * 512, 4096, Role::Parity)
                .unwrap()
                .data_bytes,
            82 * MIB
        );
        assert!(Layout::plan(18 * MIB, 512, Role::Data).is_none());
        assert!(Layout::plan(19 * MIB, 512, Role::Data).is_some());
    }

    fn superblock(disk: Uuid, size: u64) -> Superblock {
        Superblock {
            array_uuid: Uuid([7; 16]),
            member_uuid: disk,
            generation: 5,
            region_size: DEFAULT_REGION_SIZE,
            clean: true,
            block_size: 0,
            members: vec![MemberEntry {
                uuid: disk,
                member: Member::Parity(0),
                state: MemberState::Active,
                data_region_bytes: size,
                checkpoint: 0,
            }],
        }
    }

    #[test]
    fn initialise_and_metadata_round_trip() {
        for bs in [512, 4096] {
            let disk = TempDisk::new(100 * MIB);
            // Old contents everywhere, which initialise must clear where it matters.
            let dev = disk.open(true).with_file_block_size(bs);
            dev.write_at(&vec![0xAB; 18 * MIB as usize], 0).unwrap();
            dev.write_at(&vec![0xAB; MIB as usize], 99 * MIB).unwrap();

            let m = MemberDisk::initialise(dev, Role::Parity).unwrap();
            let layout = *m.layout();
            drop(m);
            let m = MemberDisk::from_device(disk.open(true).with_file_block_size(bs)).unwrap();
            assert_eq!(*m.layout(), layout);
            assert_eq!(layout.data_type, PARITY_PARTITION_TYPE);
            assert!(!m.gpt_needs_repair());
            assert!(m.read_superblock().is_err());

            let me = Uuid([1; 16]);
            let mut sb = superblock(me, layout.data_bytes);
            m.write_superblock(&sb, Copy::A).unwrap();
            assert_eq!(
                m.read_superblock().unwrap(),
                (sb.clone(), CopyStatus::RepairB)
            );
            m.write_superblock(&sb, Copy::B).unwrap();
            assert_eq!(
                m.read_superblock().unwrap(),
                (sb.clone(), CopyStatus::BothCurrent)
            );
            sb.generation += 1;
            m.write_superblock(&sb, Copy::B).unwrap();
            assert_eq!(
                m.read_superblock().unwrap(),
                (sb.clone(), CopyStatus::RepairA)
            );
            m.check_against(&sb).unwrap();

            let mut wrong = sb.clone();
            wrong.members[0].data_region_bytes -= MIB;
            assert!(m.check_against(&wrong).is_err());
            let mut wrong = sb.clone();
            wrong.members[0].member = Member::Data(0);
            assert!(m.check_against(&wrong).is_err());

            let mut bm =
                DirtyBitmap::new(sb.array_uuid, DEFAULT_REGION_SIZE, layout.data_bytes).unwrap();
            assert!(m.read_bitmap(sb.array_uuid).is_err());
            bm.mark(0, 1);
            let (slot, bytes) = bm.encode_next();
            m.write_bitmap(slot, &bytes).unwrap();
            assert_eq!(m.read_bitmap(sb.array_uuid).unwrap(), bm);
            bm.clear_all();
            let (slot2, bytes) = bm.encode_next();
            assert_ne!(slot, slot2);
            m.write_bitmap(slot2, &bytes).unwrap();
            assert_eq!(m.read_bitmap(sb.array_uuid).unwrap(), bm);
            m.flush().unwrap();
        }
    }

    #[test]
    fn initialise_sized() {
        let disk = TempDisk::new(100 * MIB);
        let m = MemberDisk::initialise_sized(disk.open(true), Role::Data, Some(40 * MIB)).unwrap();
        assert_eq!(m.layout().data_bytes, 40 * MIB);
        drop(m);
        let m = MemberDisk::open(&disk.path, false).unwrap();
        assert_eq!(m.layout().data_bytes, 40 * MIB);
        assert!(MemberDisk::initialise_sized(disk.open(true), Role::Data, Some(83 * MIB)).is_err());
        assert!(
            MemberDisk::initialise_sized(disk.open(true), Role::Data, Some(40 * MIB + 512))
                .is_err()
        );
    }

    /// The data region is made larger, with all that is in it and on the
    /// disk as before, and only as far as nothing else is there.
    #[test]
    fn resize() {
        for bs in [512, 4096] {
            let disk = TempDisk::new(100 * MIB);
            let open = || disk.open(true).with_file_block_size(bs);
            let whole = Layout::plan(100 * MIB, bs, Role::Data).unwrap().data_bytes;
            let mut m = MemberDisk::initialise_sized(open(), Role::Data, Some(40 * MIB)).unwrap();
            assert_eq!(m.most_bytes(), whole);
            let parts = m.table.partitions.clone();
            m.write_data(&[5; 4096], 40 * MIB - 4096).unwrap();
            // Only behind the data region, and not in the backup table.
            assert!(m.zero_behind(&(39 * MIB..41 * MIB)).is_err());
            assert!(m.zero_behind(&(41 * MIB..whole + MIB)).is_err());
            m.zero_behind(&(40 * MIB..whole)).unwrap();
            assert!(m.is_zero_behind(&(whole - MIB..whole)).unwrap());
            for bad in [0, 50 * MIB + 4096, whole + MIB] {
                assert!(m.resize(bad, true).is_err());
            }
            m.resize(60 * MIB, true).unwrap();
            drop(m);
            let mut m = MemberDisk::from_device(open()).unwrap();
            assert!(m.is_growing() && !m.gpt_needs_repair() && !m.has_partition_behind());
            assert_eq!(m.layout().data_bytes, 60 * MIB);
            // Larger than its entry says is right then, smaller never is.
            let me = Uuid([1; 16]);
            let mut sb = superblock(me, 40 * MIB);
            sb.members[0].member = Member::Data(0);
            m.check_against(&sb).unwrap();
            sb.members[0].data_region_bytes = 61 * MIB;
            assert!(m.check_against(&sb).is_err());
            m.resize(60 * MIB, false).unwrap();
            sb.members[0].data_region_bytes = 40 * MIB;
            assert!(m.check_against(&sb).is_err());
            let mut got = [0; 4096];
            m.read_data(&mut got, 40 * MIB - 4096).unwrap();
            assert_eq!(got, [5; 4096]);
            // Nothing but the end of that one partition changed.
            assert_eq!(m.table.partitions[0], parts[0]);
            assert_eq!(m.table.partitions[1].first_lba, parts[1].first_lba);
            assert_eq!(m.table.partitions[1].unique_guid, parts[1].unique_guid);
            // A partition that someone made behind it is left alone.
            let mut parts = m.table.partitions.clone();
            parts.push(Partition {
                number: 3,
                first_lba: (17 + 70) * MIB / bs as u64,
                last_lba: (17 + 71) * MIB / bs as u64,
                ..parts[1].clone()
            });
            gpt::write(m.device(), m.table.disk_guid, &parts).unwrap();
            assert!(!m.partitions_unchanged().unwrap());
            let m = MemberDisk::from_device(open()).unwrap();
            assert!(m.partitions_unchanged().unwrap());
            assert!(m.has_partition_behind());
            assert_eq!(m.most_bytes(), 70 * MIB);
            assert!(m.zero_behind(&(60 * MIB..71 * MIB)).is_err());
        }
    }

    #[test]
    fn not_a_member() {
        let disk = TempDisk::new(100 * MIB);
        assert!(matches!(
            MemberDisk::open(&disk.path, false),
            Err(Error::NotMember(_))
        ));
    }
}

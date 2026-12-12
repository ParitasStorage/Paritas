//! Member I/O for one chunk of a step, with reads and writes spread across
//! disks in parallel.
//!
//! The core's step functions read and write members one at a time. Done
//! directly, that leaves every disk but one idle. Instead, the members a
//! step will read are prefetched for the chunk in parallel, one thread per
//! disk, and its writes are queued and issued in parallel when the chunk
//! ends. A read that misses the prefetched data first issues any queued
//! writes, so reads always see earlier writes.

use crate::aligned::AlignedBuf;
use crate::fault::Faults;
use crate::member::MemberDisk;
use crate::{Error, Result};
use paritas_core::engine::exec::MemberIo;
use paritas_core::recovery::Member;
use std::collections::BTreeMap;
use std::ops::Range;
use std::thread;

/// Queued writes to one member: (offset, bytes).
type Writes = Vec<(u64, Vec<u8>)>;

pub(crate) struct ChunkIo<'a> {
    disks: &'a BTreeMap<Member, MemberDisk>,
    faults: &'a Faults,
    cache: BTreeMap<Member, (u64, AlignedBuf)>,
    writes: Vec<(Member, u64, Vec<u8>)>,
}

impl<'a> ChunkIo<'a> {
    pub(crate) fn new(disks: &'a BTreeMap<Member, MemberDisk>, faults: &'a Faults) -> ChunkIo<'a> {
        ChunkIo {
            disks,
            faults,
            cache: BTreeMap::new(),
            writes: Vec::new(),
        }
    }

    fn disk(&self, member: Member) -> Result<&'a MemberDisk> {
        self.disks
            .get(&member)
            .ok_or_else(|| Error::State(format!("{member} is not present")))
    }

    /// Reads `range` of each member (clipped to its data region) in parallel.
    /// Members that are not present are skipped.
    pub(crate) fn prefetch(
        &mut self,
        members: impl IntoIterator<Item = Member>,
        range: &Range<u64>,
    ) -> Result<()> {
        let jobs: Vec<(Member, &MemberDisk, Range<u64>)> = members
            .into_iter()
            .filter(|m| !self.cache.contains_key(m))
            .filter_map(|m| {
                let disk = self.disks.get(&m)?;
                let end = range.end.min(disk.layout().data_bytes);
                (range.start < end).then_some((m, disk, range.start..end))
            })
            .collect();
        let faults = self.faults;
        let results: Vec<Result<(Member, u64, AlignedBuf)>> = thread::scope(|s| {
            let handles: Vec<_> = jobs
                .into_iter()
                .map(|(m, disk, r)| {
                    s.spawn(move || {
                        faults.check_data(m, disk.path(), r.clone(), false)?;
                        let mut buf = AlignedBuf::zeroed((r.end - r.start) as usize);
                        disk.read_data(&mut buf, r.start).map(|_| (m, r.start, buf))
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|h| h.join().expect("read thread panicked"))
                .collect()
        });
        for r in results {
            let (m, start, buf) = r?;
            self.cache.insert(m, (start, buf));
        }
        Ok(())
    }

    /// Issues every queued write, in parallel across members.
    pub(crate) fn flush_writes(&mut self) -> Result<()> {
        if self.writes.is_empty() {
            return Ok(());
        }
        let mut by_member: BTreeMap<Member, Writes> = BTreeMap::new();
        for (m, offset, data) in self.writes.drain(..) {
            by_member.entry(m).or_default().push((offset, data));
        }
        let jobs: Vec<(Member, &MemberDisk, Writes)> = by_member
            .into_iter()
            .map(|(m, w)| Ok((m, self.disk(m)?, w)))
            .collect::<Result<_>>()?;
        let faults = self.faults;
        thread::scope(|s| {
            let handles: Vec<_> = jobs
                .into_iter()
                .map(|(m, disk, writes)| {
                    s.spawn(move || {
                        writes.iter().try_for_each(|(offset, data)| {
                            let range = *offset..offset + data.len() as u64;
                            faults.check_data(m, disk.path(), range, true)?;
                            disk.write_data(data, *offset)
                        })
                    })
                })
                .collect();
            handles
                .into_iter()
                .try_for_each(|h| h.join().expect("write thread panicked"))
        })
    }
}

impl MemberIo for ChunkIo<'_> {
    type Error = Error;

    fn read(&mut self, member: Member, offset: u64, buf: &mut [u8]) -> Result<()> {
        if let Some((start, data)) = self.cache.get(&member) {
            let end = start + data.len() as u64;
            if offset >= *start && offset + buf.len() as u64 <= end {
                let at = (offset - start) as usize;
                buf.copy_from_slice(&data[at..at + buf.len()]);
                return Ok(());
            }
        }
        self.flush_writes()?;
        let disk = self.disk(member)?;
        let range = offset..offset + buf.len() as u64;
        self.faults.check_data(member, disk.path(), range, false)?;
        disk.read_data(buf, offset)
    }

    fn write(&mut self, member: Member, offset: u64, data: &[u8]) -> Result<()> {
        // Keep prefetched data current, so later reads in this chunk see the write.
        if let Some((start, cached)) = self.cache.get_mut(&member) {
            let c = *start..*start + cached.len() as u64;
            let w = offset..offset + data.len() as u64;
            let lo = c.start.max(w.start);
            let hi = c.end.min(w.end);
            if lo < hi {
                cached[(lo - c.start) as usize..(hi - c.start) as usize]
                    .copy_from_slice(&data[(lo - w.start) as usize..(hi - w.start) as usize]);
            }
        }
        self.writes.push((member, offset, data.to_vec()));
        Ok(())
    }
}

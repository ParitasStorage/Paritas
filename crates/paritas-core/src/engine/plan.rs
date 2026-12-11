//! Planning reads and writes to an array device (design doc §4 and §6).
//!
//! A request is split into segments (see [`ArrayView::segments`]) within
//! which every member's role is constant, and each segment gets a method.
//!
//! # Write methods
//!
//! - **Read-modify-write (RMW):** read the old data and every valid parity
//!   row, apply `parity ^= c · (old ^ new)`, write. Touches only the target
//!   and the parity disks, so other disks can stay spun down. If the target
//!   cannot be read (it is missing or not yet rebuilt), its old data is
//!   reconstructed from the other members first.
//! - **Reconstruct-write (RCW):** read every other data disk in parity and
//!   compute each parity row from scratch. Parity disks are only written,
//!   never read, which makes large writes much faster (Unraid's "turbo
//!   write"), but every data disk must spin.
//! - **Data only:** the target is not part of parity here (it is being
//!   folded in or out), or there are no valid parity rows.
//!
//! [`WriteMode::Auto`] picks RCW when every other data disk in parity is
//! readable and already spinning, and RMW otherwise.

use super::ArrayView;
use crate::recovery::{Member, RecoveryPlan};
use std::fmt;
use std::ops::Range;

/// How to choose between read-modify-write and reconstruct-write.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum WriteMode {
    /// RCW when every other data disk in parity is spinning, else RMW.
    #[default]
    Auto,
    /// Always RMW: never wakes other data disks.
    ReadModifyWrite,
    /// RCW wherever possible: fastest when all disks spin anyway.
    ReconstructWrite,
}

/// Where the old contents of the target come from in a read-modify-write.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OldData {
    /// Read them from the target.
    Read,
    /// Reconstruct them; the target is one of the plan's lost members.
    Reconstruct(RecoveryPlan),
}

/// How to carry out one segment of a write.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WriteMethod {
    /// Write the target only; parity does not cover it here.
    DataOnly,
    /// Update each listed parity row from the change in data.
    ReadModifyWrite {
        /// Source of the old data.
        old: OldData,
        /// Parity rows to read, update and write.
        parity_rows: Vec<usize>,
        /// Whether to write the target. False when it is missing or not yet
        /// rebuilt here: parity alone then records the new data.
        write_data: bool,
    },
    /// Recompute each listed parity row from the other data disks.
    ReconstructWrite {
        /// Other data slots in parity here, to read.
        others: Vec<usize>,
        /// Parity rows to write.
        parity_rows: Vec<usize>,
        /// Whether to write the target (see [`WriteMethod::ReadModifyWrite`]).
        write_data: bool,
    },
}

/// One segment of a planned write.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WriteSegment {
    /// Byte range on the target's array device.
    pub range: Range<u64>,
    /// How to write it.
    pub method: WriteMethod,
}

/// Where one segment of a read comes from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReadSource {
    /// Read it from the target disk.
    Direct,
    /// Reconstruct it; the target is one of the plan's lost members.
    Reconstruct(RecoveryPlan),
    /// Too many members are lost here; the data cannot be recovered.
    Unavailable,
}

/// One segment of a planned read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReadSegment {
    /// Byte range on the target's array device.
    pub range: Range<u64>,
    /// Where it comes from.
    pub source: ReadSource,
}

/// Why a request could not be planned.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlanError {
    /// The data slot is not in the array.
    UnknownSlot(usize),
    /// The request extends past the end of the target's data region.
    PastEnd {
        /// The target slot.
        slot: usize,
        /// End of the request.
        end: u64,
        /// Size of the target's data region.
        size: u64,
    },
    /// Part of a write cannot be applied without losing data: the target is
    /// unreadable there and too many members are lost to reconstruct it.
    Unrecoverable {
        /// The target slot.
        slot: usize,
        /// The affected range.
        range: Range<u64>,
    },
}

impl fmt::Display for PlanError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PlanError::UnknownSlot(s) => write!(f, "data slot {s} is not in the array"),
            PlanError::PastEnd { slot, end, size } => write!(
                f,
                "request to data slot {slot} ends at {end}, past its size {size}"
            ),
            PlanError::Unrecoverable { slot, range } => write!(
                f,
                "data slot {slot} bytes {}..{} cannot be reconstructed",
                range.start, range.end
            ),
        }
    }
}

impl std::error::Error for PlanError {}

impl ArrayView {
    fn check_request(&self, slot: usize, range: &Range<u64>) -> Result<(), PlanError> {
        let e = self
            .entry(Member::Data(slot))
            .ok_or(PlanError::UnknownSlot(slot))?;
        if range.end > e.data_region_bytes {
            return Err(PlanError::PastEnd {
                slot,
                end: range.end,
                size: e.data_region_bytes,
            });
        }
        Ok(())
    }

    /// The recovery plan for reconstructing data slot `slot` at `offset`, if
    /// possible.
    fn reconstruction(&self, slot: usize, offset: u64) -> Option<RecoveryPlan> {
        self.reconstruction_of(Member::Data(slot), offset)
    }

    /// The recovery plan for reconstructing `target` (data or parity) at
    /// `offset`, if possible. See [`reconstruction_of_all`](Self::reconstruction_of_all).
    pub(crate) fn reconstruction_of(&self, target: Member, offset: u64) -> Option<RecoveryPlan> {
        self.reconstruction_of_all(&[target], offset)
    }

    /// The recovery plan for reconstructing every member in `targets` (data
    /// or parity) at `offset` in one pass, if possible. Lost members are the
    /// targets and every unreadable data disk in parity there; sources are
    /// the readable data disks in parity and the valid parity rows. Data
    /// targets must be in parity at `offset`, and targets must be distinct.
    pub fn reconstruction_of_all(&self, targets: &[Member], offset: u64) -> Option<RecoveryPlan> {
        let in_parity: Vec<usize> = self
            .data_slots()
            .filter(|&s| self.in_parity(s, offset))
            .collect();
        let mut rows: Vec<usize> = self
            .parity_rows()
            .filter(|&r| self.readable(Member::Parity(r), offset))
            .collect();
        let mut lost: Vec<Member> = in_parity
            .iter()
            .filter(|&&s| !self.readable(Member::Data(s), offset))
            .map(|&s| Member::Data(s))
            .collect();
        for &target in targets {
            match target {
                Member::Data(slot) if !in_parity.contains(&slot) => return None,
                Member::Data(_) => {
                    if !lost.contains(&target) {
                        lost.push(target);
                    }
                }
                Member::Parity(row) => {
                    self.entry(target)?;
                    if !rows.contains(&row) {
                        rows.push(row);
                    }
                    if !lost.contains(&target) {
                        lost.push(target);
                    }
                }
            }
        }
        RecoveryPlan::new(&in_parity, &rows, &lost).ok()
    }

    /// Plans a read of `range` from data slot `slot`.
    pub fn plan_read(&self, slot: usize, range: Range<u64>) -> Result<Vec<ReadSegment>, PlanError> {
        self.check_request(slot, &range)?;
        Ok(self
            .segments(range)
            .into_iter()
            .map(|range| {
                let source = if self.readable(Member::Data(slot), range.start) {
                    ReadSource::Direct
                } else {
                    match self.reconstruction(slot, range.start) {
                        Some(plan) => ReadSource::Reconstruct(plan),
                        None => ReadSource::Unavailable,
                    }
                };
                ReadSegment { range, source }
            })
            .collect())
    }

    /// Plans a write of `range` to data slot `slot`.
    ///
    /// `spinning(m)` reports whether member `m` is spun up; it only affects
    /// [`WriteMode::Auto`]. Fails without planning anything if any segment
    /// cannot be written safely.
    pub fn plan_write(
        &self,
        slot: usize,
        range: Range<u64>,
        mode: WriteMode,
        spinning: impl Fn(Member) -> bool,
    ) -> Result<Vec<WriteSegment>, PlanError> {
        self.check_request(slot, &range)?;
        self.segments(range)
            .into_iter()
            .map(|range| {
                let method = self.plan_write_segment(slot, &range, mode, &spinning)?;
                Ok(WriteSegment { range, method })
            })
            .collect()
    }

    fn plan_write_segment(
        &self,
        slot: usize,
        range: &Range<u64>,
        mode: WriteMode,
        spinning: &impl Fn(Member) -> bool,
    ) -> Result<WriteMethod, PlanError> {
        let at = range.start;
        let unrecoverable = || PlanError::Unrecoverable {
            slot,
            range: range.clone(),
        };
        let write_data = self.readable(Member::Data(slot), at);
        let parity_rows: Vec<usize> = self
            .parity_rows()
            .filter(|&r| self.readable(Member::Parity(r), at))
            .collect();

        if !self.in_parity(slot, at) || parity_rows.is_empty() {
            // Nothing in parity to keep consistent: the data disk alone holds it.
            return if write_data {
                Ok(WriteMethod::DataOnly)
            } else {
                Err(unrecoverable())
            };
        }

        let others: Vec<usize> = self
            .data_slots()
            .filter(|&s| s != slot && self.in_parity(s, at))
            .collect();
        let others_readable = others.iter().all(|&s| self.readable(Member::Data(s), at));
        let use_rcw = others_readable
            && match mode {
                WriteMode::ReadModifyWrite => false,
                WriteMode::ReconstructWrite => true,
                WriteMode::Auto => others.iter().all(|&s| spinning(Member::Data(s))),
            };

        if use_rcw {
            return Ok(WriteMethod::ReconstructWrite {
                others,
                parity_rows,
                write_data,
            });
        }
        let old = if write_data {
            OldData::Read
        } else {
            OldData::Reconstruct(self.reconstruction(slot, at).ok_or_else(unrecoverable)?)
        };
        Ok(WriteMethod::ReadModifyWrite {
            old,
            parity_rows,
            write_data,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::tests::entry;
    use crate::format::superblock::MemberState::*;

    fn view() -> ArrayView {
        // 3 data disks (slot 2 shorter), P and Q.
        ArrayView::from_entries([
            entry(Member::Data(0), 100, Active, 0),
            entry(Member::Data(1), 100, Active, 0),
            entry(Member::Data(2), 60, Active, 0),
            entry(Member::Parity(0), 100, Active, 0),
            entry(Member::Parity(1), 100, Active, 0),
        ])
    }

    fn all_spinning(_: Member) -> bool {
        true
    }

    fn none_spinning(_: Member) -> bool {
        false
    }

    #[test]
    fn auto_mode_follows_spin_state() {
        let v = view();
        let plan = v
            .plan_write(0, 0..10, WriteMode::Auto, all_spinning)
            .unwrap();
        assert_eq!(
            plan[0].method,
            WriteMethod::ReconstructWrite {
                others: vec![1, 2],
                parity_rows: vec![0, 1],
                write_data: true
            }
        );
        let plan = v
            .plan_write(0, 0..10, WriteMode::Auto, none_spinning)
            .unwrap();
        assert_eq!(
            plan[0].method,
            WriteMethod::ReadModifyWrite {
                old: OldData::Read,
                parity_rows: vec![0, 1],
                write_data: true
            }
        );
    }

    #[test]
    fn segments_follow_shorter_disks() {
        let plan = view()
            .plan_write(0, 50..70, WriteMode::ReconstructWrite, all_spinning)
            .unwrap();
        assert_eq!(plan.len(), 2);
        assert!(
            matches!(&plan[0].method, WriteMethod::ReconstructWrite { others, .. } if others == &[1, 2])
        );
        assert!(
            matches!(&plan[1].method, WriteMethod::ReconstructWrite { others, .. } if others == &[1])
        );
    }

    #[test]
    fn missing_target_updates_parity_only() {
        let mut v = view();
        v.entries.get_mut(&Member::Data(1)).unwrap().state = Missing;
        let plan = v
            .plan_write(1, 0..10, WriteMode::ReadModifyWrite, all_spinning)
            .unwrap();
        match &plan[0].method {
            WriteMethod::ReadModifyWrite {
                old: OldData::Reconstruct(p),
                write_data: false,
                ..
            } => assert!(p.lost().contains(&Member::Data(1))),
            other => panic!("unexpected {other:?}"),
        }
        let read = v.plan_read(1, 0..10).unwrap();
        assert!(matches!(read[0].source, ReadSource::Reconstruct(_)));
    }

    #[test]
    fn rcw_falls_back_when_another_disk_is_missing() {
        let mut v = view();
        v.entries.get_mut(&Member::Data(2)).unwrap().state = Missing;
        let plan = v
            .plan_write(0, 0..10, WriteMode::ReconstructWrite, all_spinning)
            .unwrap();
        assert!(matches!(
            plan[0].method,
            WriteMethod::ReadModifyWrite {
                old: OldData::Read,
                ..
            }
        ));
    }

    #[test]
    fn folding_in_disk_is_data_only_above_checkpoint() {
        let mut v = view();
        *v.entries.get_mut(&Member::Data(1)).unwrap() = entry(Member::Data(1), 100, FoldingIn, 40);
        let plan = v
            .plan_write(1, 30..50, WriteMode::Auto, none_spinning)
            .unwrap();
        assert_eq!(plan[0].range, 30..40);
        assert!(matches!(
            plan[0].method,
            WriteMethod::ReadModifyWrite { .. }
        ));
        assert_eq!(plan[1].range, 40..50);
        assert_eq!(plan[1].method, WriteMethod::DataOnly);
    }

    #[test]
    fn too_many_failures() {
        let mut v = view();
        for s in [0, 1, 2] {
            v.entries.get_mut(&Member::Data(s)).unwrap().state = Missing;
        }
        assert_eq!(
            v.plan_write(0, 0..10, WriteMode::Auto, all_spinning),
            Err(PlanError::Unrecoverable {
                slot: 0,
                range: 0..10
            })
        );
        assert_eq!(
            v.plan_read(0, 0..10).unwrap()[0].source,
            ReadSource::Unavailable
        );
        // Slot 2 ends at 60, so past it only slots 0 and 1 are lost: recoverable.
        assert!(matches!(
            v.plan_read(0, 60..70).unwrap()[0].source,
            ReadSource::Reconstruct(_)
        ));
    }

    #[test]
    fn request_errors() {
        let v = view();
        assert_eq!(v.plan_read(7, 0..1), Err(PlanError::UnknownSlot(7)));
        assert_eq!(
            v.plan_write(2, 50..61, WriteMode::Auto, all_spinning),
            Err(PlanError::PastEnd {
                slot: 2,
                end: 61,
                size: 60
            })
        );
        assert_eq!(v.plan_read(0, 5..5), Ok(vec![]));
    }
}

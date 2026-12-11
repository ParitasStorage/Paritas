//! The array engine's logic, without I/O.
//!
//! - [`ArrayView`] answers, for any byte offset, which data disks are part of
//!   parity there and which members can be read.
//! - [`plan`] turns a read or write of one array device into per-segment
//!   plans (design doc §4 and §6).
//! - [`exec`] carries out a plan through the [`exec::MemberIo`] trait.
//! - [`assembly`] rebuilds the array's state from the superblocks found on disks.
//! - [`locks`] serialises overlapping stripe operations.

pub mod assembly;
pub mod exec;
pub mod locks;
pub mod ops;
pub mod plan;

use crate::format::superblock::{MemberEntry, MemberState, Superblock};
use crate::recovery::Member;
use std::collections::BTreeMap;
use std::ops::Range;

/// The array's members and their states, with queries by offset.
///
/// Offsets are bytes from the start of the data regions. Parity at offset X
/// covers byte X of every data disk that is *in parity* at X (ADR 0002).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArrayView {
    entries: BTreeMap<Member, MemberEntry>,
}

impl ArrayView {
    /// A view of the members in a superblock.
    pub fn new(sb: &Superblock) -> ArrayView {
        ArrayView::from_entries(sb.members.iter().copied())
    }

    /// A view of the given members. Does not validate them; see [`Superblock::validate`].
    pub fn from_entries(entries: impl IntoIterator<Item = MemberEntry>) -> ArrayView {
        ArrayView {
            entries: entries.into_iter().map(|e| (e.member, e)).collect(),
        }
    }

    /// The entry for `member`, if it is in the array.
    pub fn entry(&self, member: Member) -> Option<&MemberEntry> {
        self.entries.get(&member)
    }

    /// Every data slot in the array, ascending.
    pub fn data_slots(&self) -> impl Iterator<Item = usize> + '_ {
        self.entries.keys().filter_map(|m| match m {
            Member::Data(s) => Some(*s),
            Member::Parity(_) => None,
        })
    }

    /// Every parity row in the array, ascending.
    pub fn parity_rows(&self) -> impl Iterator<Item = usize> + '_ {
        self.entries.keys().filter_map(|m| match m {
            Member::Parity(r) => Some(*r),
            Member::Data(_) => None,
        })
    }

    /// Whether data slot `slot` contributes to parity at `offset`.
    ///
    /// A disk contributes within its data region, except where it is being
    /// folded in (not yet, above the checkpoint) or folded out (no longer,
    /// below the checkpoint). Missing and rebuilding disks still contribute:
    /// parity holds their data.
    pub fn in_parity(&self, slot: usize, offset: u64) -> bool {
        let Some(e) = self.entry(Member::Data(slot)) else {
            return false;
        };
        offset < e.data_region_bytes
            && match e.state {
                MemberState::Active | MemberState::Missing | MemberState::Rebuilding => true,
                MemberState::FoldingIn | MemberState::MissingFoldingIn => offset < e.checkpoint,
                MemberState::FoldingOut | MemberState::MissingFoldingOut => offset >= e.checkpoint,
            }
    }

    /// Whether `member`'s bytes at `offset` are present and up to date.
    ///
    /// For a parity member this also means the parity there is valid and
    /// must be kept up to date by writes.
    pub fn readable(&self, member: Member, offset: u64) -> bool {
        let Some(e) = self.entry(member) else {
            return false;
        };
        offset < e.data_region_bytes
            && match e.state {
                s if s.is_missing() => false,
                MemberState::Rebuilding => offset < e.checkpoint,
                _ => true,
            }
    }

    /// Splits `range` at every offset where any answer of [`in_parity`] or
    /// [`readable`] can change: the end of each member's data region and
    /// each progress checkpoint.
    ///
    /// [`in_parity`]: Self::in_parity
    /// [`readable`]: Self::readable
    pub fn segments(&self, range: Range<u64>) -> Vec<Range<u64>> {
        if range.is_empty() {
            return Vec::new();
        }
        let mut cuts: Vec<u64> = self
            .entries
            .values()
            .flat_map(|e| {
                let checkpoint = e.state.has_checkpoint().then_some(e.checkpoint);
                std::iter::once(e.data_region_bytes).chain(checkpoint)
            })
            .filter(|&c| range.start < c && c < range.end)
            .collect();
        cuts.sort_unstable();
        cuts.dedup();
        let mut out = Vec::with_capacity(cuts.len() + 1);
        let mut start = range.start;
        for c in cuts {
            out.push(start..c);
            start = c;
        }
        out.push(start..range.end);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::format::Uuid;

    pub(crate) fn entry(
        member: Member,
        size: u64,
        state: MemberState,
        checkpoint: u64,
    ) -> MemberEntry {
        let mut uuid = [0u8; 16];
        uuid[0] = 1;
        match member {
            Member::Data(s) => uuid[1] = s as u8,
            Member::Parity(r) => {
                uuid[2] = 1;
                uuid[3] = r as u8
            }
        }
        MemberEntry {
            uuid: Uuid(uuid),
            member,
            state,
            data_region_bytes: size,
            checkpoint,
        }
    }

    #[test]
    fn contribution_and_readability() {
        use MemberState::*;
        let view = ArrayView::from_entries([
            entry(Member::Data(0), 100, Active, 0),
            entry(Member::Data(1), 100, Missing, 0),
            entry(Member::Data(2), 100, Rebuilding, 40),
            entry(Member::Data(3), 100, FoldingIn, 40),
            entry(Member::Data(4), 100, FoldingOut, 40),
            entry(Member::Data(5), 50, Active, 0),
            entry(Member::Parity(0), 100, Rebuilding, 60),
        ]);
        let ip = |s, o| view.in_parity(s, o);
        let rd = |m, o| view.readable(m, o);

        assert!(ip(0, 0) && ip(0, 99) && !ip(0, 100));
        assert!(ip(1, 10) && !rd(Member::Data(1), 10));
        assert!(ip(2, 10) && rd(Member::Data(2), 39) && !rd(Member::Data(2), 40));
        assert!(ip(3, 39) && !ip(3, 40) && rd(Member::Data(3), 80));
        assert!(!ip(4, 39) && ip(4, 40) && rd(Member::Data(4), 0));
        assert!(ip(5, 49) && !ip(5, 50) && !rd(Member::Data(5), 50));
        assert!(rd(Member::Parity(0), 59) && !rd(Member::Parity(0), 60));
        assert!(!ip(9, 0) && !rd(Member::Data(9), 0));
    }

    #[test]
    fn segments_split_at_boundaries() {
        use MemberState::*;
        let view = ArrayView::from_entries([
            entry(Member::Data(0), 100, Active, 0),
            entry(Member::Data(1), 50, FoldingIn, 20),
            entry(Member::Parity(0), 120, Active, 0),
        ]);
        assert_eq!(view.segments(0..100), vec![0..20, 20..50, 50..100]);
        assert_eq!(view.segments(25..30), vec![25..30]);
        assert_eq!(view.segments(10..10), Vec::<Range<u64>>::new());
        assert_eq!(
            view.segments(0..120),
            vec![0..20, 20..50, 50..100, 100..120]
        );
    }
}

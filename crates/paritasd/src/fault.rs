//! Simulated disk faults, for tests: whole-disk failures, and unreadable
//! blocks that a write repairs (as a drive remaps a bad sector) or does not.

use crate::{Error, Result};
use paritas_core::recovery::Member;
use std::collections::BTreeMap;
use std::ops::Range;
use std::path::Path;
use std::sync::Mutex;

/// A simulated fault on one member.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Fault {
    /// Every request fails.
    All,
    /// Writes fail; reads succeed.
    Writes,
    /// The next this many data writes fail, then writes succeed again (a
    /// disk or link that recovers, as after a bus reset).
    TransientWrites(u32),
    /// Every data request takes this long, then succeeds.
    Slow(std::time::Duration),
    /// Reads overlapping these ranges of the data region fail. Unless
    /// `sticky`, a write repairs the blocks it covers.
    BadBlocks {
        ranges: Vec<Range<u64>>,
        sticky: bool,
    },
}

/// The faults injected into an array's members.
#[derive(Debug, Default)]
pub(crate) struct Faults(Mutex<BTreeMap<Member, Fault>>);

fn injected(path: &Path, action: &'static str) -> Error {
    Error::Io {
        path: path.to_path_buf(),
        action,
        source: std::io::Error::other("injected fault"),
    }
}

impl Faults {
    pub(crate) fn set(&self, member: Member, fault: Fault) {
        self.0.lock().unwrap().insert(member, fault);
    }

    pub(crate) fn clear(&self, member: Member) {
        self.0.lock().unwrap().remove(&member);
    }

    /// Fails like the disk would, for a request that is not data I/O
    /// (metadata, flush).
    pub(crate) fn check(&self, member: Member, path: &Path, write: bool) -> Result<()> {
        match self.0.lock().unwrap().get(&member) {
            Some(Fault::All) => Err(injected(path, "injected fault")),
            Some(Fault::Writes) if write => Err(injected(path, crate::error::WRITE)),
            _ => Ok(()),
        }
    }

    /// Fails like the disk would for data I/O on `range` of its data region.
    /// Reads of a bad block fail as a real read error does.
    pub(crate) fn check_data(
        &self,
        member: Member,
        path: &Path,
        range: Range<u64>,
        write: bool,
    ) -> Result<()> {
        self.check(member, path, write)?;
        let mut faults = self.0.lock().unwrap();
        if let Some(Fault::Slow(d)) = faults.get(&member) {
            let d = *d;
            drop(faults);
            std::thread::sleep(d);
            return Ok(());
        }
        if let Some(Fault::TransientWrites(n)) = faults.get_mut(&member) {
            if write && *n > 0 {
                *n -= 1;
                return Err(injected(path, crate::error::WRITE));
            }
            return Ok(());
        }
        let Some(Fault::BadBlocks { ranges, sticky }) = faults.get_mut(&member) else {
            return Ok(());
        };
        let overlaps = |r: &Range<u64>| r.start < range.end && range.start < r.end;
        if !write {
            if ranges.iter().any(overlaps) {
                return Err(injected(path, crate::error::READ));
            }
        } else if !*sticky {
            // The write remaps what it covers: keep only the uncovered parts.
            *ranges = ranges
                .iter()
                .flat_map(|r| {
                    [
                        r.start..r.end.min(range.start),
                        r.start.max(range.end)..r.end,
                    ]
                    .into_iter()
                    .filter(|p| !p.is_empty())
                })
                .collect();
        }
        Ok(())
    }
}

#[cfg(test)]
// Lists of bad-block ranges often have one element.
#[allow(clippy::single_range_in_vec_init)]
mod tests {
    use super::*;

    #[test]
    fn bad_blocks() {
        let f = Faults::default();
        let p = Path::new("d");
        let m = Member::Data(0);
        f.set(
            m,
            Fault::BadBlocks {
                ranges: vec![100..200],
                sticky: false,
            },
        );
        assert!(f.check_data(m, p, 0..100, false).is_ok());
        assert!(f.check_data(m, p, 150..151, false).is_err());
        assert!(f.check(m, p, false).is_ok(), "metadata unaffected");
        f.check_data(m, p, 120..130, true).unwrap();
        assert!(f.check_data(m, p, 120..130, false).is_ok(), "remapped");
        assert!(f.check_data(m, p, 110..111, false).is_err());
        assert!(f.check_data(m, p, 199..200, false).is_err());
        f.set(
            m,
            Fault::BadBlocks {
                ranges: vec![100..200],
                sticky: true,
            },
        );
        f.check_data(m, p, 0..300, true).unwrap();
        assert!(f.check_data(m, p, 150..151, false).is_err(), "sticky");
    }
}

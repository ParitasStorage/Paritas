//! Stripe locks.
//!
//! Parity at offset X depends on every data disk at X, so two operations
//! touching overlapping offsets, even on different data disks, must not
//! interleave. This includes writes, rebuild and fold passes, and parity
//! checks. [`RangeLocks`] tracks which offset ranges are held; waiting for a
//! busy range is up to the caller.

use std::collections::BTreeMap;
use std::ops::Range;

/// A set of held, non-overlapping offset ranges.
#[derive(Clone, Debug, Default)]
pub struct RangeLocks {
    /// start → end of each held range.
    held: BTreeMap<u64, u64>,
}

impl RangeLocks {
    /// No ranges held.
    pub fn new() -> RangeLocks {
        RangeLocks::default()
    }

    /// Whether any held range overlaps `range`.
    pub fn is_locked(&self, range: &Range<u64>) -> bool {
        if range.is_empty() {
            return false;
        }
        // Held ranges are disjoint and sorted, so the one starting last
        // before `range.end` has the greatest end of any that could overlap.
        self.held
            .range(..range.end)
            .next_back()
            .is_some_and(|(_, &end)| end > range.start)
    }

    /// Takes `range` if nothing overlapping is held. Returns whether it was taken.
    ///
    /// # Panics
    /// If `range` is empty.
    pub fn try_lock(&mut self, range: Range<u64>) -> bool {
        assert!(!range.is_empty(), "cannot lock an empty range");
        if self.is_locked(&range) {
            return false;
        }
        self.held.insert(range.start, range.end);
        true
    }

    /// Releases a range previously taken with [`try_lock`](Self::try_lock).
    ///
    /// # Panics
    /// If exactly that range is not held.
    pub fn unlock(&mut self, range: Range<u64>) {
        assert_eq!(
            self.held.remove(&range.start),
            Some(range.end),
            "unlocking a range that is not held"
        );
    }

    /// Number of held ranges.
    pub fn len(&self) -> usize {
        self.held.len()
    }

    /// Whether no ranges are held.
    pub fn is_empty(&self) -> bool {
        self.held.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn basic() {
        let mut l = RangeLocks::new();
        assert!(l.try_lock(10..20));
        assert!(!l.try_lock(15..25));
        assert!(!l.try_lock(0..11));
        assert!(!l.try_lock(12..13));
        assert!(!l.try_lock(0..100));
        assert!(l.try_lock(20..30), "touching is not overlapping");
        assert!(l.try_lock(0..10));
        assert_eq!(l.len(), 3);
        l.unlock(10..20);
        assert!(l.try_lock(12..18));
        assert!(!l.is_locked(&(18..20)));
    }

    #[test]
    #[should_panic(expected = "not held")]
    fn unlock_unheld_panics() {
        RangeLocks::new().unlock(0..1);
    }

    proptest! {
        /// Matches a brute-force model over a small offset space.
        #[test]
        fn matches_model(ops in proptest::collection::vec((0u64..64, 1u64..16, any::<bool>()), 0..80)) {
            let mut locks = RangeLocks::new();
            let mut owned = [false; 80];
            let mut held: Vec<Range<u64>> = Vec::new();
            for (start, len, unlock) in ops {
                if unlock && !held.is_empty() {
                    let r = held.remove(start as usize % held.len());
                    locks.unlock(r.clone());
                    for o in r { owned[o as usize] = false; }
                } else {
                    let r = start..start + len;
                    let free = r.clone().all(|o| !owned[o as usize]);
                    prop_assert_eq!(locks.try_lock(r.clone()), free);
                    if free {
                        for o in r.clone() { owned[o as usize] = true; }
                        held.push(r);
                    }
                }
            }
        }
    }
}

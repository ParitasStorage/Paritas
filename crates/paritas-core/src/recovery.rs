//! Recovering lost members from the survivors.
//!
//! Every parity row is a linear combination of the data disks, so every lost
//! member (data or parity) can be written as a linear combination of a set of
//! surviving members: `lost = ⊕ coeff · source`. A [`RecoveryPlan`] works out
//! those coefficients once for a given set of failures. Applying it is then
//! one multiply-and-add pass per source, with no temporary buffers.
//!
//! # How the plan is built
//!
//! With lost data slots *L* (|*L*| = *k*), pick *k* surviving parity rows *R*.
//! For each *r* in *R*, the surviving data can be subtracted out:
//!
//! `Sᵣ = Pᵣ ⊕ (⊕ over surviving i of cᵣ,ᵢ · Dᵢ) = ⊕ over j in L of cᵣ,ⱼ · Dⱼ`
//!
//! The *k × k* matrix `A = C[R, L]` is invertible because the coefficient
//! table is MDS (ADR 0004), so `D_L = A⁻¹ · S`. Expanding `S` gives each lost
//! data disk directly in terms of the parity rows in *R* and the surviving
//! data. Lost parity rows are then the usual sum over all data, with the lost
//! data replaced by their expansions.
//!
//! *R* is the lowest-numbered surviving rows, so P (plain XOR) is used
//! whenever it survives. Parity rows not in *R* are not read.

use crate::coefficients::{MAX_DATA_SLOTS, MAX_PARITY, coefficient};
use crate::gf;
use crate::matrix::Matrix;
use crate::region;
use std::fmt;

/// A member of the array.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Member {
    /// The data disk in this slot.
    Data(usize),
    /// The parity disk for this parity row (0 = P, 1 = Q, …).
    Parity(usize),
}

impl fmt::Display for Member {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Member::Data(slot) => write!(f, "data slot {slot}"),
            Member::Parity(row) => write!(f, "parity row {row}"),
        }
    }
}

/// Why a recovery plan could not be made.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecoveryError {
    /// More data disks are lost than parity disks survive.
    TooManyFailures {
        /// Number of lost data disks.
        lost_data: usize,
        /// Number of surviving parity disks.
        surviving_parity: usize,
    },
    /// A data slot or parity row is out of range.
    OutOfRange(Member),
    /// A member is listed twice.
    Duplicate(Member),
    /// A lost member is not part of the array.
    NotInArray(Member),
}

impl fmt::Display for RecoveryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RecoveryError::TooManyFailures {
                lost_data,
                surviving_parity,
            } => write!(
                f,
                "{lost_data} data disks lost but only {surviving_parity} parity disks survive"
            ),
            RecoveryError::OutOfRange(m) => write!(f, "{m} is out of range"),
            RecoveryError::Duplicate(m) => write!(f, "{m} is listed twice"),
            RecoveryError::NotInArray(m) => write!(f, "{m} is not in the array"),
        }
    }
}

impl std::error::Error for RecoveryError {}

/// How to rebuild a particular set of lost members.
///
/// Build one with [`RecoveryPlan::new`] when the set of failures changes, keep
/// it, and call [`RecoveryPlan::recover`] for each stripe.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecoveryPlan {
    /// Lost members, data first (by slot), then parity (by row).
    lost: Vec<Member>,
    /// Members to read.
    sources: Vec<Member>,
    /// `coeffs[l][s]`: weight of `sources[s]` in `lost[l]`.
    coeffs: Vec<Vec<u8>>,
}

impl RecoveryPlan {
    /// Plans recovery of `lost` in an array with the given data slots and
    /// parity rows.
    pub fn new(
        data_slots: &[usize],
        parity_rows: &[usize],
        lost: &[Member],
    ) -> Result<RecoveryPlan, RecoveryError> {
        let data_slots = checked_sorted(data_slots, MAX_DATA_SLOTS, Member::Data)?;
        let parity_rows = checked_sorted(parity_rows, MAX_PARITY, Member::Parity)?;

        let mut lost = lost.to_vec();
        lost.sort_unstable();
        for pair in lost.windows(2) {
            if pair[0] == pair[1] {
                return Err(RecoveryError::Duplicate(pair[0]));
            }
        }
        for &m in &lost {
            let present = match m {
                Member::Data(s) => data_slots.binary_search(&s).is_ok(),
                Member::Parity(r) => parity_rows.binary_search(&r).is_ok(),
            };
            if !present {
                return Err(RecoveryError::NotInArray(m));
            }
        }

        let lost_data: Vec<usize> = lost
            .iter()
            .filter_map(|m| match m {
                Member::Data(s) => Some(*s),
                Member::Parity(_) => None,
            })
            .collect();
        let lost_parity: Vec<usize> = lost
            .iter()
            .filter_map(|m| match m {
                Member::Parity(r) => Some(*r),
                Member::Data(_) => None,
            })
            .collect();
        let surviving_data: Vec<usize> = data_slots
            .iter()
            .copied()
            .filter(|s| !lost_data.contains(s))
            .collect();
        let surviving_rows: Vec<usize> = parity_rows
            .iter()
            .copied()
            .filter(|r| !lost_parity.contains(r))
            .collect();

        let k = lost_data.len();
        if k > surviving_rows.len() {
            return Err(RecoveryError::TooManyFailures {
                lost_data: k,
                surviving_parity: surviving_rows.len(),
            });
        }
        let rows = &surviving_rows[..k];

        // Sources: the chosen parity rows, then every surviving data disk.
        let sources: Vec<Member> = rows
            .iter()
            .map(|&r| Member::Parity(r))
            .chain(surviving_data.iter().map(|&s| Member::Data(s)))
            .collect();

        // Lost data: D_j = ⊕_r Ainv[j][r] · (P_r ⊕ ⊕_i c_{r,i} · D_i)
        let a = Matrix::from_fn(k, k, |r, c| coefficient(rows[r], lost_data[c]));
        let a_inv = a
            .invert()
            .expect("coefficient table is MDS, so this submatrix is invertible");
        let data_coeffs: Vec<Vec<u8>> = (0..k)
            .map(|j| {
                let from_parity = (0..k).map(|r| a_inv.get(j, r));
                let from_data = surviving_data.iter().map(|&i| {
                    (0..k).fold(0, |acc, r| {
                        acc ^ gf::mul(a_inv.get(j, r), coefficient(rows[r], i))
                    })
                });
                from_parity.chain(from_data).collect()
            })
            .collect();

        // Lost parity: P_q = ⊕_i c_{q,i} · D_i over surviving data, plus
        // ⊕_j c_{q,j} · D_j over lost data, expanded with data_coeffs.
        let parity_coeffs: Vec<Vec<u8>> = lost_parity
            .iter()
            .map(|&q| {
                let mut row: Vec<u8> = sources
                    .iter()
                    .map(|m| match *m {
                        Member::Data(i) => coefficient(q, i),
                        Member::Parity(_) => 0,
                    })
                    .collect();
                for (j, &slot) in lost_data.iter().enumerate() {
                    let c = coefficient(q, slot);
                    for (x, &d) in row.iter_mut().zip(&data_coeffs[j]) {
                        *x ^= gf::mul(c, d);
                    }
                }
                row
            })
            .collect();

        let coeffs = data_coeffs.into_iter().chain(parity_coeffs).collect();
        Ok(RecoveryPlan {
            lost,
            sources,
            coeffs,
        })
    }

    /// The lost members, in the order [`recover`](Self::recover) expects outputs:
    /// data by slot, then parity by row.
    pub fn lost(&self) -> &[Member] {
        &self.lost
    }

    /// The members that must be read to recover.
    pub fn sources(&self) -> &[Member] {
        &self.sources
    }

    /// The weight of `source` in lost member `lost`, or `None` if either is
    /// not part of the plan.
    pub fn weight(&self, lost: Member, source: Member) -> Option<u8> {
        let l = self.lost.iter().position(|&m| m == lost)?;
        let s = self.sources.iter().position(|&m| m == source)?;
        Some(self.coeffs[l][s])
    }

    /// Rebuilds one stripe of every lost member.
    ///
    /// `read(m)` returns the stripe's bytes for source member `m`. `out[l]`
    /// receives lost member `self.lost()[l]` and is overwritten.
    ///
    /// Lengths may differ, following the array's mixed-size rule: a source
    /// shorter than an output counts as zeros past its end, and a source
    /// longer than an output is only read up to the output's length.
    ///
    /// # Panics
    /// If `out.len() != self.lost().len()`.
    pub fn recover<'a>(&self, read: impl Fn(Member) -> &'a [u8], out: &mut [&mut [u8]]) {
        assert_eq!(out.len(), self.lost.len(), "one output per lost member");
        let sources: Vec<&[u8]> = self.sources.iter().map(|&m| read(m)).collect();
        let longest = out.iter().map(|o| o.len()).max().unwrap_or(0);
        for dst in out.iter_mut() {
            dst.fill(0);
        }
        // Work in cache-sized chunks so each source chunk is fetched from
        // memory once and reused for every lost member.
        for start in (0..longest).step_by(RECOVER_CHUNK) {
            for (dst, coeffs) in out.iter_mut().zip(&self.coeffs) {
                for (src, &c) in sources.iter().zip(coeffs) {
                    let end = (start + RECOVER_CHUNK).min(dst.len()).min(src.len());
                    if c != 0 && start < end {
                        region::mul_add_into(&mut dst[start..end], &src[start..end], c);
                    }
                }
            }
        }
    }
}

/// Bytes per chunk in [`RecoveryPlan::recover`]: small enough that a few
/// sources and outputs fit in L2 cache together.
const RECOVER_CHUNK: usize = 64 * 1024;

fn checked_sorted(
    items: &[usize],
    limit: usize,
    member: fn(usize) -> Member,
) -> Result<Vec<usize>, RecoveryError> {
    let mut v = items.to_vec();
    v.sort_unstable();
    for pair in v.windows(2) {
        if pair[0] == pair[1] {
            return Err(RecoveryError::Duplicate(member(pair[0])));
        }
    }
    if let Some(&bad) = v.iter().find(|&&x| x >= limit) {
        return Err(RecoveryError::OutOfRange(member(bad)));
    }
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parity::compute_row;
    use proptest::prelude::*;
    use std::collections::BTreeMap;

    /// An array held in memory: data disks of mixed sizes plus computed parity.
    #[derive(Debug)]
    struct TestArray {
        data_slots: Vec<usize>,
        parity_rows: Vec<usize>,
        contents: BTreeMap<Member, Vec<u8>>,
    }

    impl TestArray {
        fn new(disks: Vec<(usize, Vec<u8>)>, parity_rows: Vec<usize>) -> TestArray {
            let len = disks.iter().map(|(_, d)| d.len()).max().unwrap_or(0);
            let data_slots: Vec<usize> = disks.iter().map(|(s, _)| *s).collect();
            let mut contents: BTreeMap<Member, Vec<u8>> = disks
                .into_iter()
                .map(|(s, d)| (Member::Data(s), d))
                .collect();
            for &r in &parity_rows {
                let coeffs: Vec<u8> = data_slots.iter().map(|&s| coefficient(r, s)).collect();
                let data: Vec<&[u8]> = data_slots
                    .iter()
                    .map(|&s| contents[&Member::Data(s)].as_slice())
                    .collect();
                let mut p = vec![0u8; len];
                compute_row(&coeffs, &data, &mut p);
                contents.insert(Member::Parity(r), p);
            }
            TestArray {
                data_slots,
                parity_rows,
                contents,
            }
        }

        /// Loses `lost`, recovers it, and checks every byte.
        fn check_recovery(&self, lost: &[Member]) -> Result<(), String> {
            let plan = RecoveryPlan::new(&self.data_slots, &self.parity_rows, lost)
                .map_err(|e| e.to_string())?;
            for s in plan.sources() {
                if lost.contains(s) {
                    return Err(format!("plan reads lost member {s}"));
                }
            }
            let mut outputs: Vec<Vec<u8>> = plan
                .lost()
                .iter()
                .map(|m| vec![0xEE; self.contents[m].len()])
                .collect();
            let mut out: Vec<&mut [u8]> = outputs.iter_mut().map(Vec::as_mut_slice).collect();
            plan.recover(|m| self.contents[&m].as_slice(), &mut out);
            for (m, got) in plan.lost().iter().zip(&outputs) {
                if got != &self.contents[m] {
                    return Err(format!("{m} recovered incorrectly with lost = {lost:?}"));
                }
            }
            Ok(())
        }
    }

    fn all_members(a: &TestArray) -> Vec<Member> {
        a.contents.keys().copied().collect()
    }

    fn subsets_up_to(items: &[Member], max: usize) -> Vec<Vec<Member>> {
        let mut out = vec![vec![]];
        for &item in items {
            let extended: Vec<Vec<Member>> = out
                .iter()
                .filter(|s| s.len() < max)
                .map(|s| {
                    let mut s = s.clone();
                    s.push(item);
                    s
                })
                .collect();
            out.extend(extended);
        }
        out
    }

    /// Every combination of up to 6 lost members, out of 8 mixed-size data
    /// disks in scattered slots plus all 6 parity disks: 6,476 cases.
    #[test]
    fn every_failure_combination_with_six_parity() {
        let slots = [0, 1, 5, 17, 64, 128, 200, 250];
        let disks = slots
            .iter()
            .enumerate()
            .map(|(n, &s)| {
                let len = 40 + n * 13;
                (s, (0..len).map(|i| (i * 7 + s * 31 + n) as u8).collect())
            })
            .collect();
        let array = TestArray::new(disks, (0..6).collect());
        let members = all_members(&array);
        let cases = subsets_up_to(&members, 6);
        assert_eq!(cases.len(), 6476);
        for lost in cases {
            array.check_recovery(&lost).unwrap();
        }
    }

    /// Sizes straddling chunk boundaries, so `recover`'s chunking is exercised.
    #[test]
    fn large_mixed_sizes_cross_chunk_boundaries() {
        let sizes = [
            RECOVER_CHUNK - 1,
            RECOVER_CHUNK,
            RECOVER_CHUNK + 1,
            2 * RECOVER_CHUNK + 17,
            3 * RECOVER_CHUNK + 5,
        ];
        let disks = sizes
            .iter()
            .enumerate()
            .map(|(s, &len)| {
                (
                    s,
                    (0..len)
                        .map(|i| (i * 13 + s * 101 + (i >> 9)) as u8)
                        .collect(),
                )
            })
            .collect();
        let array = TestArray::new(disks, vec![0, 1, 2]);
        for lost in subsets_up_to(&all_members(&array), 3) {
            array.check_recovery(&lost).unwrap();
        }
    }

    #[test]
    fn single_data_loss_with_p_is_plain_xor() {
        let plan = RecoveryPlan::new(&[0, 3, 9], &[0, 1], &[Member::Data(3)]).expect("recoverable");
        assert_eq!(
            plan.sources(),
            &[Member::Parity(0), Member::Data(0), Member::Data(9)]
        );
        for &s in plan.sources() {
            assert_eq!(plan.weight(Member::Data(3), s), Some(1));
        }
    }

    #[test]
    fn unused_parity_is_not_read() {
        let plan = RecoveryPlan::new(&[0, 1, 2], &[0, 1, 2], &[Member::Data(1)]).unwrap();
        assert!(!plan.sources().contains(&Member::Parity(1)));
        assert!(!plan.sources().contains(&Member::Parity(2)));
    }

    #[test]
    fn errors() {
        use RecoveryError::*;
        let new = RecoveryPlan::new;
        assert_eq!(
            new(
                &[0, 1, 2],
                &[0, 1],
                &[Member::Data(0), Member::Data(1), Member::Data(2)]
            ),
            Err(TooManyFailures {
                lost_data: 3,
                surviving_parity: 2
            })
        );
        assert_eq!(
            new(
                &[0, 1],
                &[0, 1],
                &[Member::Parity(0), Member::Data(0), Member::Data(1)]
            ),
            Err(TooManyFailures {
                lost_data: 2,
                surviving_parity: 1
            })
        );
        assert_eq!(
            new(&[0], &[0], &[Member::Data(4)]),
            Err(NotInArray(Member::Data(4)))
        );
        assert_eq!(
            new(&[0], &[0], &[Member::Data(0), Member::Data(0)]),
            Err(Duplicate(Member::Data(0)))
        );
        assert_eq!(new(&[251], &[0], &[]), Err(OutOfRange(Member::Data(251))));
        assert_eq!(new(&[0], &[6], &[]), Err(OutOfRange(Member::Parity(6))));
        assert_eq!(new(&[1, 1], &[0], &[]), Err(Duplicate(Member::Data(1))));
    }

    #[test]
    fn nothing_lost_is_a_no_op() {
        let plan = RecoveryPlan::new(&[0, 1], &[0], &[]).unwrap();
        assert!(plan.lost().is_empty());
        plan.recover(|_| &[], &mut []);
    }

    fn random_array() -> impl Strategy<Value = TestArray> {
        let slots = proptest::sample::subsequence((0..MAX_DATA_SLOTS).collect::<Vec<_>>(), 1..10);
        let rows = proptest::sample::subsequence((0..MAX_PARITY).collect::<Vec<_>>(), 1..=6);
        (slots, rows).prop_flat_map(|(slots, rows)| {
            let n = slots.len();
            proptest::collection::vec(proptest::collection::vec(any::<u8>(), 0..120), n).prop_map(
                move |contents| {
                    TestArray::new(slots.iter().copied().zip(contents).collect(), rows.clone())
                },
            )
        })
    }

    proptest! {
        /// Random arrays (random slots, parity rows and mixed sizes) with a
        /// random recoverable set of losses always recover exactly.
        #[test]
        fn random_recoverable_losses(array in random_array(), picks in any::<Vec<prop::sample::Index>>()) {
            let members = all_members(&array);
            let mut lost: Vec<Member> = picks.iter().map(|i| members[i.index(members.len())]).collect();
            lost.sort_unstable();
            lost.dedup();
            lost.truncate(array.parity_rows.len());
            prop_assert_eq!(array.check_recovery(&lost), Ok(()));
        }
    }
}

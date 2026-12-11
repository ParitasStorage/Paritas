//! The parity coefficient table (ADR 0004).
//!
//! Parity row *p* is `Pₚ = ⊕ cₚ,ᵢ · Dᵢ`. This module defines every `cₚ,ᵢ`.
//!
//! # Construction
//!
//! Give each data slot *i* the field element `yᵢ = 2⁻ⁱ`, and each parity row
//! *p* ≥ 1 an element `xₚ`. Row 0 (P) is all ones. Rows ≥ 1 are
//! `cₚ,ᵢ = 1 / (xₚ + yᵢ)`.
//!
//! - **Row 1 (Q):** `x₁ = 0`, so `c₁,ᵢ = 1 / 2⁻ⁱ = 2ⁱ`: exactly Linux md RAID 6.
//! - **Rows 2–5:** `xₚ = 2ᵖ⁻¹`, i.e. 2, 4, 8, 16.
//!
//! This is a Cauchy matrix with an added all-ones row (the "point at
//! infinity"). When all `xₚ` are distinct, all `yᵢ` are distinct, and no
//! `xₚ` equals any `yᵢ`, every square submatrix is invertible, so any
//! combination of up to 6 lost members can be recovered.
//!
//! The `yᵢ` for slots 0–250 are 2⁰ and 2⁵ … 2²⁵⁴. The `xₚ` are 0 and
//! 2¹ … 2⁴. That leaves no unused non-zero element, so **251 data slots** is
//! the maximum for 6 parity rows.
//!
//! The table is generated once (`examples/gen_coefficient_table.rs`) and
//! committed. Tests check it against [`generate`] and the conditions above;
//! `examples/verify_coefficients.rs` checks submatrices directly. Changing
//! any entry is a format-breaking change.

use crate::gf;

/// Maximum number of parity rows (parity disks).
pub const MAX_PARITY: usize = 6;

/// Maximum number of data slots.
pub const MAX_DATA_SLOTS: usize = 251;

mod table;

/// The coefficient of data slot `slot` in parity row `row`.
///
/// # Panics
/// If `row >= MAX_PARITY` or `slot >= MAX_DATA_SLOTS`.
#[inline]
pub fn coefficient(row: usize, slot: usize) -> u8 {
    assert!(row < MAX_PARITY, "parity row {row} out of range");
    assert!(slot < MAX_DATA_SLOTS, "data slot {slot} out of range");
    table::TABLE[row][slot]
}

/// The element assigned to data slot `slot`: 2⁻ˢˡᵒᵗ.
pub fn slot_element(slot: usize) -> u8 {
    gf::exp2((gf::ORDER - slot % gf::ORDER) % gf::ORDER)
}

/// The element assigned to parity row `row` ≥ 1: 0 for Q, then 2ʳᵒʷ⁻¹.
///
/// # Panics
/// If `row` is 0 (P is the all-ones row and has no element).
pub fn row_element(row: usize) -> u8 {
    assert!(row >= 1, "row 0 is the all-ones row");
    if row == 1 { 0 } else { gf::exp2(row - 1) }
}

/// Computes a coefficient from the construction. Used to generate and check
/// the committed table; the engine uses [`coefficient`].
pub fn generate(row: usize, slot: usize) -> u8 {
    assert!(row < MAX_PARITY && slot < MAX_DATA_SLOTS, "out of range");
    if row == 0 {
        1
    } else {
        gf::inv(row_element(row) ^ slot_element(slot))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::matrix::is_invertible_6;

    #[test]
    fn table_matches_construction() {
        for row in 0..MAX_PARITY {
            for slot in 0..MAX_DATA_SLOTS {
                assert_eq!(
                    coefficient(row, slot),
                    generate(row, slot),
                    "row {row}, slot {slot}"
                );
            }
        }
    }

    #[test]
    fn p_and_q_match_raid6() {
        for slot in 0..MAX_DATA_SLOTS {
            assert_eq!(coefficient(0, slot), 1);
            assert_eq!(coefficient(1, slot), gf::exp2(slot));
        }
    }

    /// The conditions under which the Cauchy construction is provably MDS.
    #[test]
    fn cauchy_conditions_hold() {
        let ys: Vec<u8> = (0..MAX_DATA_SLOTS).map(slot_element).collect();
        let xs: Vec<u8> = (1..MAX_PARITY).map(row_element).collect();
        let mut seen = [false; 256];
        for &e in ys.iter().chain(&xs) {
            assert!(!seen[e as usize], "element {e} used twice");
            seen[e as usize] = true;
        }
        assert!(ys.iter().all(|&y| y != 0), "slot elements must be non-zero");
    }

    /// Why a Cauchy construction is needed: extending RAID 6 with powers
    /// (row r = 2^(r·i)) is not MDS. Rows {P, 4th} × slots {0, 85} is
    /// singular, because (2³)⁸⁵ = 2²⁵⁵ = 1. Losing disks 0 and 85 plus
    /// parity disks 2 and 3 would be unrecoverable.
    #[test]
    fn naive_powers_are_not_mds() {
        let naive = |row: usize, slot: usize| gf::exp2(row * slot);
        let mut m = [[0u8; 6]; 6];
        for (r, &row) in [0usize, 3].iter().enumerate() {
            for (c, &slot) in [0usize, 85].iter().enumerate() {
                m[r][c] = naive(row, slot);
            }
        }
        assert!(!is_invertible_6(&mut m, 2));

        // The real table has no such problem for the same rows and slots.
        let mut m = [[0u8; 6]; 6];
        for (r, &row) in [0usize, 3].iter().enumerate() {
            for (c, &slot) in [0usize, 85].iter().enumerate() {
                m[r][c] = coefficient(row, slot);
            }
        }
        assert!(is_invertible_6(&mut m, 2));
    }

    /// Exhaustive submatrix check for every size, over the first 20 slots.
    /// The full-range check is `examples/verify_coefficients.rs`.
    #[test]
    fn small_prefix_is_mds() {
        let slots = 20;
        let mut stack = Vec::new();
        for k in 1..=MAX_PARITY {
            for rows in subsets(MAX_PARITY, k) {
                for cols in subsets(slots, k) {
                    let mut m = [[0u8; 6]; 6];
                    for (r, &row) in rows.iter().enumerate() {
                        for (c, &col) in cols.iter().enumerate() {
                            m[r][c] = coefficient(row, col);
                        }
                    }
                    if !is_invertible_6(&mut m, k) {
                        stack.push((rows.clone(), cols));
                    }
                }
            }
        }
        assert!(stack.is_empty(), "singular submatrices: {stack:?}");
    }

    fn subsets(n: usize, k: usize) -> Vec<Vec<usize>> {
        let mut out = Vec::new();
        let mut idx: Vec<usize> = (0..k).collect();
        if k > n {
            return out;
        }
        loop {
            out.push(idx.clone());
            let Some(i) = (0..k).rev().find(|&i| idx[i] != i + n - k) else {
                return out;
            };
            idx[i] += 1;
            for j in i + 1..k {
                idx[j] = idx[j - 1] + 1;
            }
        }
    }
}

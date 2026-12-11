//! Computing parity rows.
//!
//! Parity row *p* is `Pₚ = ⊕ cₚ,ᵢ · Dᵢ` over all data slots *i* (ADR 0004).
//! A data disk shorter than the parity contributes zeros beyond its end
//! (ADR 0002, rule 3), so data slices may be shorter than the output.

use crate::{gf, region};

/// Highest number of distinct Q coefficients (2⁰ … 2²⁵⁴). Slots must stay below this.
pub const RAID6_MAX_SLOTS: usize = gf::ORDER;

/// The coefficient of data slot `slot` in parity row `row`, for the
/// RAID 6-compatible rows: 0 (P, always 1) and 1 (Q, 2^slot).
///
/// Rows 2–5 come from the verified coefficient table (ADR 0004), not yet built.
///
/// # Panics
/// If `row` > 1, or `slot` >= [`RAID6_MAX_SLOTS`] (Q coefficients would repeat).
pub fn raid6_coefficient(row: usize, slot: usize) -> u8 {
    assert!(slot < RAID6_MAX_SLOTS, "slot {slot} out of range");
    match row {
        0 => 1,
        1 => gf::exp2(slot),
        _ => panic!("parity row {row} is not a RAID 6 row"),
    }
}

/// Computes one parity row: `out = ⊕ coeffs[i] · data[i]`.
///
/// Each `data[i]` may be shorter than `out`; it counts as zeros past its end.
///
/// # Panics
/// If `coeffs` and `data` differ in length, or any `data[i]` is longer than `out`.
pub fn compute_row(coeffs: &[u8], data: &[&[u8]], out: &mut [u8]) {
    assert_eq!(coeffs.len(), data.len(), "one coefficient per data slice");
    out.fill(0);
    for (&c, d) in coeffs.iter().zip(data) {
        assert!(d.len() <= out.len(), "data slice longer than parity");
        region::mul_add_into(&mut out[..d.len()], d, c);
    }
}

/// Updates a parity row for a changed data block (read-modify-write).
///
/// `delta` is `old_data ^ new_data` for one data slot whose coefficient in
/// this row is `coeff`. Applies `parity ^= coeff · delta`.
///
/// # Panics
/// If the slices differ in length.
pub fn apply_delta(parity: &mut [u8], coeff: u8, delta: &[u8]) {
    region::mul_add_into(parity, delta, coeff);
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    /// Linux md RAID 6 syndrome generation, as in the kernel's lib/raid6/int.uc:
    /// start from the highest data disk and apply Horner's rule, multiplying
    /// Q by 2 before adding each lower disk. Mirrors that algorithm byte by byte.
    fn linux_gen_syndrome(data: &[&[u8]], len: usize) -> (Vec<u8>, Vec<u8>) {
        fn mul2(x: u8) -> u8 {
            (x << 1) ^ if x & 0x80 != 0 { 0x1D } else { 0 }
        }
        let mut p = vec![0u8; len];
        let mut q = vec![0u8; len];
        for d in 0..len {
            let byte = |z: usize| data[z].get(d).copied().unwrap_or(0);
            let z0 = data.len() - 1;
            let (mut wp, mut wq) = (byte(z0), byte(z0));
            for z in (0..z0).rev() {
                let wd = byte(z);
                wp ^= wd;
                wq = mul2(wq) ^ wd;
            }
            p[d] = wp;
            q[d] = wq;
        }
        (p, q)
    }

    fn pq(data: &[&[u8]], len: usize) -> (Vec<u8>, Vec<u8>) {
        let row = |r: usize| -> Vec<u8> {
            let coeffs: Vec<u8> = (0..data.len()).map(|i| raid6_coefficient(r, i)).collect();
            let mut out = vec![0u8; len];
            compute_row(&coeffs, data, &mut out);
            out
        };
        (row(0), row(1))
    }

    /// Random data disks of mixed sizes, plus the parity length (the largest).
    fn mixed_disks() -> impl Strategy<Value = (Vec<Vec<u8>>, usize)> {
        proptest::collection::vec(proptest::collection::vec(any::<u8>(), 0..200), 1..24).prop_map(
            |disks| {
                let len = disks.iter().map(Vec::len).max().unwrap_or(0);
                (disks, len)
            },
        )
    }

    #[test]
    fn coefficients() {
        assert_eq!(raid6_coefficient(0, 7), 1);
        assert_eq!(raid6_coefficient(1, 0), 1);
        assert_eq!(raid6_coefficient(1, 1), 2);
        assert_eq!(raid6_coefficient(1, 8), 0x1D);
    }

    #[test]
    #[should_panic(expected = "out of range")]
    fn slot_limit() {
        raid6_coefficient(1, RAID6_MAX_SLOTS);
    }

    #[test]
    fn small_worked_example() {
        // D0 = 1, D1 = 1  →  P = 1 ^ 1 = 0,  Q = 1·1 ^ 2·1 = 3
        let (p, q) = pq(&[&[1], &[1]], 1);
        assert_eq!((p[0], q[0]), (0, 3));
    }

    proptest! {
        #[test]
        fn matches_linux_raid6((disks, len) in mixed_disks()) {
            let data: Vec<&[u8]> = disks.iter().map(Vec::as_slice).collect();
            prop_assert_eq!(pq(&data, len), linux_gen_syndrome(&data, len));
        }

        /// Any single lost data disk can be rebuilt from P and the others,
        /// including past the end of shorter disks.
        #[test]
        fn p_recovers_one_disk((disks, len) in mixed_disks(), lost in any::<prop::sample::Index>()) {
            let data: Vec<&[u8]> = disks.iter().map(Vec::as_slice).collect();
            let (p, _) = pq(&data, len);
            let k = lost.index(disks.len());
            let mut rebuilt = p.clone();
            for (i, d) in data.iter().enumerate() {
                if i != k {
                    xor_prefix(&mut rebuilt, d);
                }
            }
            prop_assert_eq!(&rebuilt[..disks[k].len()], &disks[k][..]);
            prop_assert!(rebuilt[disks[k].len()..].iter().all(|&b| b == 0));
        }

        /// Read-modify-write gives the same parity as recomputing from scratch.
        #[test]
        fn delta_update_matches_recompute(
            (mut disks, len) in mixed_disks(),
            target in any::<prop::sample::Index>(),
            seed: u8,
        ) {
            let k = target.index(disks.len());
            let data: Vec<&[u8]> = disks.iter().map(Vec::as_slice).collect();
            let (mut p, mut q) = pq(&data, len);

            let old = disks[k].clone();
            let new: Vec<u8> = old.iter().map(|b| b.wrapping_mul(7) ^ seed).collect();
            let delta: Vec<u8> = old.iter().zip(&new).map(|(a, b)| a ^ b).collect();
            let n = delta.len();
            apply_delta(&mut p[..n], raid6_coefficient(0, k), &delta);
            apply_delta(&mut q[..n], raid6_coefficient(1, k), &delta);

            disks[k] = new;
            let data: Vec<&[u8]> = disks.iter().map(Vec::as_slice).collect();
            prop_assert_eq!((p, q), pq(&data, len));
        }
    }

    fn xor_prefix(dst: &mut [u8], src: &[u8]) {
        region::xor_into(&mut dst[..src.len()], src);
    }
}

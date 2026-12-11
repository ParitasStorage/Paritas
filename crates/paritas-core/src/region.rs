//! Bulk GF(2⁸) operations over byte slices.
//!
//! The parity engine spends almost all of its CPU time in one operation:
//! `dst ^= c · src` for a constant `c` and long buffers. This module provides
//! it in several implementations ("backends"):
//!
//! - [`Backend::Reference`]: one table lookup per byte through [`gf::mul`].
//!   Obviously correct; the oracle for testing the others.
//! - [`Backend::Table`]: a 256-entry product table for `c`, then one lookup per byte.
//! - [`Backend::Ssse3`] / [`Backend::Avx2`]: the standard SIMD method. Split
//!   each byte into two 4-bit halves, look each up in a 16-entry table with a
//!   byte shuffle instruction, and XOR the results. Processes 16 or 32 bytes
//!   per step.
//!
//! [`mul_add_into`] picks the fastest backend the CPU supports.

use crate::gf;
use std::sync::OnceLock;

/// An implementation of the bulk operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backend {
    /// Byte-at-a-time via [`gf::mul`].
    Reference,
    /// Byte-at-a-time via a per-coefficient product table.
    Table,
    /// x86-64 SSSE3, 16 bytes per step.
    Ssse3,
    /// x86-64 AVX2, 32 bytes per step.
    Avx2,
}

impl Backend {
    /// All backends this CPU can run, slowest first.
    pub fn available() -> Vec<Backend> {
        [
            Backend::Reference,
            Backend::Table,
            Backend::Ssse3,
            Backend::Avx2,
        ]
        .into_iter()
        .filter(|b| b.is_available())
        .collect()
    }

    /// The fastest backend this CPU can run. Detected once, then cached.
    pub fn best() -> Backend {
        static BEST: OnceLock<Backend> = OnceLock::new();
        *BEST.get_or_init(|| {
            *Backend::available()
                .last()
                .expect("Table is always available")
        })
    }

    /// Whether this CPU can run the backend.
    pub fn is_available(self) -> bool {
        match self {
            Backend::Reference | Backend::Table => true,
            #[cfg(target_arch = "x86_64")]
            Backend::Ssse3 => std::arch::is_x86_feature_detected!("ssse3"),
            #[cfg(target_arch = "x86_64")]
            Backend::Avx2 => std::arch::is_x86_feature_detected!("avx2"),
            #[cfg(not(target_arch = "x86_64"))]
            Backend::Ssse3 | Backend::Avx2 => false,
        }
    }
}

/// `dst ^= src`, byte by byte.
///
/// # Panics
/// If the slices differ in length.
pub fn xor_into(dst: &mut [u8], src: &[u8]) {
    assert_eq!(dst.len(), src.len(), "xor_into: length mismatch");
    // A plain loop: the compiler vectorises this well on every target.
    for (d, s) in dst.iter_mut().zip(src) {
        *d ^= *s;
    }
}

/// `dst ^= c · src` in GF(2⁸), using the fastest available backend.
///
/// # Panics
/// If the slices differ in length.
pub fn mul_add_into(dst: &mut [u8], src: &[u8], c: u8) {
    mul_add_into_with(Backend::best(), dst, src, c);
}

/// `dst ^= c · src` in GF(2⁸), using a specific backend.
///
/// # Panics
/// If the slices differ in length, or the CPU cannot run `backend`.
pub fn mul_add_into_with(backend: Backend, dst: &mut [u8], src: &[u8], c: u8) {
    assert_eq!(dst.len(), src.len(), "mul_add_into: length mismatch");
    assert!(
        backend.is_available(),
        "{backend:?} is not supported by this CPU"
    );

    if backend == Backend::Reference {
        return reference_mul_add(dst, src, c);
    }
    match c {
        0 => return,
        1 => return xor_into(dst, src),
        _ => {}
    }

    let done = match backend {
        Backend::Reference => unreachable!(),
        Backend::Table => {
            table_mul_add(dst, src, c);
            dst.len()
        }
        #[cfg(target_arch = "x86_64")]
        Backend::Ssse3 => {
            let (lo, hi) = nibble_tables(c);
            // SAFETY: SSSE3 support was checked above; lengths are equal.
            unsafe { x86::mul_add_ssse3(dst, src, &lo, &hi) }
        }
        #[cfg(target_arch = "x86_64")]
        Backend::Avx2 => {
            let (lo, hi) = nibble_tables(c);
            // SAFETY: AVX2 support was checked above; lengths are equal.
            unsafe { x86::mul_add_avx2(dst, src, &lo, &hi) }
        }
        #[cfg(not(target_arch = "x86_64"))]
        Backend::Ssse3 | Backend::Avx2 => unreachable!(),
    };
    // SIMD backends handle whole blocks; finish the tail byte by byte.
    reference_mul_add(&mut dst[done..], &src[done..], c);
}

fn reference_mul_add(dst: &mut [u8], src: &[u8], c: u8) {
    for (d, s) in dst.iter_mut().zip(src) {
        *d ^= gf::mul(c, *s);
    }
}

fn table_mul_add(dst: &mut [u8], src: &[u8], c: u8) {
    let mut table = [0u8; 256];
    for (x, entry) in table.iter_mut().enumerate() {
        *entry = gf::mul(c, x as u8);
    }
    for (d, s) in dst.iter_mut().zip(src) {
        *d ^= table[*s as usize];
    }
}

/// Products of `c` with every low nibble (0x00–0x0F) and every high nibble
/// (0x00, 0x10, … 0xF0). Since multiplication distributes over XOR,
/// `c · x = lo[x & 0xF] ^ hi[x >> 4]`.
fn nibble_tables(c: u8) -> ([u8; 16], [u8; 16]) {
    let mut lo = [0u8; 16];
    let mut hi = [0u8; 16];
    for x in 0..16u8 {
        lo[x as usize] = gf::mul(c, x);
        hi[x as usize] = gf::mul(c, x << 4);
    }
    (lo, hi)
}

#[cfg(target_arch = "x86_64")]
mod x86 {
    use core::arch::x86_64::*;

    /// Processes whole 16-byte blocks of `dst ^= c · src`; returns bytes done.
    ///
    /// # Safety
    /// The CPU must support SSSE3, and `dst.len() == src.len()`.
    #[target_feature(enable = "ssse3")]
    pub(super) unsafe fn mul_add_ssse3(
        dst: &mut [u8],
        src: &[u8],
        lo: &[u8; 16],
        hi: &[u8; 16],
    ) -> usize {
        let blocks = dst.len() / 16;
        // SAFETY: each table is exactly 16 bytes.
        let (lo_t, hi_t) = unsafe {
            (
                _mm_loadu_si128(lo.as_ptr().cast()),
                _mm_loadu_si128(hi.as_ptr().cast()),
            )
        };
        let mask = _mm_set1_epi8(0x0F);
        for block in 0..blocks {
            let i = block * 16;
            // SAFETY: i + 16 <= len for both slices.
            unsafe {
                let s = _mm_loadu_si128(src.as_ptr().add(i).cast());
                let d = _mm_loadu_si128(dst.as_ptr().add(i).cast());
                let l = _mm_and_si128(s, mask);
                let h = _mm_and_si128(_mm_srli_epi64::<4>(s), mask);
                let p = _mm_xor_si128(_mm_shuffle_epi8(lo_t, l), _mm_shuffle_epi8(hi_t, h));
                _mm_storeu_si128(dst.as_mut_ptr().add(i).cast(), _mm_xor_si128(d, p));
            }
        }
        blocks * 16
    }

    /// Processes whole 32-byte blocks of `dst ^= c · src`; returns bytes done.
    ///
    /// # Safety
    /// The CPU must support AVX2, and `dst.len() == src.len()`.
    #[target_feature(enable = "avx2")]
    pub(super) unsafe fn mul_add_avx2(
        dst: &mut [u8],
        src: &[u8],
        lo: &[u8; 16],
        hi: &[u8; 16],
    ) -> usize {
        let blocks = dst.len() / 32;
        // Both 128-bit lanes need the table: the shuffle works within each lane.
        // SAFETY: each table is exactly 16 bytes.
        let (lo_t, hi_t) = unsafe {
            (
                _mm256_broadcastsi128_si256(_mm_loadu_si128(lo.as_ptr().cast())),
                _mm256_broadcastsi128_si256(_mm_loadu_si128(hi.as_ptr().cast())),
            )
        };
        let mask = _mm256_set1_epi8(0x0F);
        for block in 0..blocks {
            let i = block * 32;
            // SAFETY: i + 32 <= len for both slices.
            unsafe {
                let s = _mm256_loadu_si256(src.as_ptr().add(i).cast());
                let d = _mm256_loadu_si256(dst.as_ptr().add(i).cast());
                let l = _mm256_and_si256(s, mask);
                let h = _mm256_and_si256(_mm256_srli_epi64::<4>(s), mask);
                let p =
                    _mm256_xor_si256(_mm256_shuffle_epi8(lo_t, l), _mm256_shuffle_epi8(hi_t, h));
                _mm256_storeu_si256(dst.as_mut_ptr().add(i).cast(), _mm256_xor_si256(d, p));
            }
        }
        blocks * 32
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn reports_backends() {
        let available = Backend::available();
        assert!(available.contains(&Backend::Reference));
        assert!(available.contains(&Backend::Table));
        assert_eq!(Backend::best(), *available.last().unwrap());
    }

    #[test]
    fn every_backend_every_coefficient() {
        let src: Vec<u8> = (0..=255u8).cycle().take(1000).collect();
        for c in 0..=255u8 {
            let mut expected = vec![0x5Au8; src.len()];
            reference_mul_add(&mut expected, &src, c);
            for backend in Backend::available() {
                let mut dst = vec![0x5Au8; src.len()];
                mul_add_into_with(backend, &mut dst, &src, c);
                assert_eq!(dst, expected, "{backend:?}, c = {c}");
            }
        }
    }

    proptest! {
        /// Random lengths and unaligned starting offsets exercise SIMD tails.
        #[test]
        fn backends_agree(
            data in proptest::collection::vec(any::<u8>(), 0..600),
            init in proptest::collection::vec(any::<u8>(), 600),
            offset in 0usize..40,
            c: u8,
        ) {
            let offset = offset.min(data.len());
            let src = &data[offset..];
            let mut expected = init[..src.len()].to_vec();
            reference_mul_add(&mut expected, src, c);
            for backend in Backend::available() {
                // Start dst one byte into its buffer so it is unaligned too.
                let mut buf = vec![0u8; src.len() + 1];
                let dst = &mut buf[1..];
                dst.copy_from_slice(&init[..src.len()]);
                mul_add_into_with(backend, dst, src, c);
                prop_assert_eq!(&*dst, &expected[..], "{:?}", backend);
            }
        }

        #[test]
        fn xor_matches_bytewise(a in proptest::collection::vec(any::<u8>(), 0..300)) {
            let b: Vec<u8> = a.iter().map(|x| x.rotate_left(3) ^ 0xA5).collect();
            let mut dst = a.clone();
            xor_into(&mut dst, &b);
            for i in 0..a.len() {
                prop_assert_eq!(dst[i], a[i] ^ b[i]);
            }
        }
    }

    #[test]
    #[should_panic(expected = "length mismatch")]
    fn length_mismatch_panics() {
        mul_add_into(&mut [0u8; 4], &[0u8; 5], 3);
    }
}

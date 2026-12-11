//! Arithmetic in the finite field GF(2⁸).
//!
//! Elements are bytes. Addition and subtraction are both XOR. Multiplication
//! is polynomial multiplication modulo x⁸ + x⁴ + x³ + x² + 1 (0x11D), the
//! same field Linux md RAID 6 uses. The element 2 generates the field: its
//! powers 2⁰ … 2²⁵⁴ are exactly the 255 non-zero elements.

/// The reducing polynomial, x⁸ + x⁴ + x³ + x² + 1.
pub const POLY: u16 = 0x11D;

/// Number of non-zero elements, and the order of the generator 2.
pub const ORDER: usize = 255;

const fn build_tables() -> ([u8; 2 * ORDER], [u8; 256]) {
    let mut exp = [0u8; 2 * ORDER];
    let mut log = [0u8; 256];
    let mut x: u16 = 1;
    let mut i = 0;
    while i < ORDER {
        exp[i] = x as u8;
        exp[i + ORDER] = x as u8;
        log[x as usize] = i as u8;
        x <<= 1;
        if x & 0x100 != 0 {
            x ^= POLY;
        }
        i += 1;
    }
    (exp, log)
}

const TABLES: ([u8; 2 * ORDER], [u8; 256]) = build_tables();

/// `EXP[n]` = 2ⁿ for n in 0..510. Doubled so `EXP[log a + log b]` needs no reduction.
static EXP: [u8; 2 * ORDER] = TABLES.0;

/// `LOG[a]` = n such that 2ⁿ = a, for a ≠ 0. `LOG[0]` is meaningless.
static LOG: [u8; 256] = TABLES.1;

/// Returns 2ⁿ.
#[inline]
pub fn exp2(n: usize) -> u8 {
    EXP[n % ORDER]
}

/// Returns n in 0..255 such that 2ⁿ = `a`.
///
/// # Panics
/// If `a` is 0, which has no logarithm.
#[inline]
pub fn log2(a: u8) -> usize {
    assert!(a != 0, "log of zero in GF(2^8)");
    LOG[a as usize] as usize
}

/// Returns `a + b` (XOR).
#[inline]
pub fn add(a: u8, b: u8) -> u8 {
    a ^ b
}

/// Returns `a · b`.
#[inline]
pub fn mul(a: u8, b: u8) -> u8 {
    if a == 0 || b == 0 {
        0
    } else {
        EXP[LOG[a as usize] as usize + LOG[b as usize] as usize]
    }
}

/// Returns the multiplicative inverse of `a`.
///
/// # Panics
/// If `a` is 0.
#[inline]
pub fn inv(a: u8) -> u8 {
    assert!(a != 0, "inverse of zero in GF(2^8)");
    EXP[ORDER - LOG[a as usize] as usize]
}

/// Returns `a / b`.
///
/// # Panics
/// If `b` is 0.
#[inline]
pub fn div(a: u8, b: u8) -> u8 {
    mul(a, inv(b))
}

/// Returns `aⁿ`, with 0⁰ = 1.
pub fn pow(a: u8, n: usize) -> u8 {
    if n == 0 {
        1
    } else if a == 0 {
        0
    } else {
        EXP[(LOG[a as usize] as usize * n) % ORDER]
    }
}

/// Multiplies by shift-and-add, without tables. Slow; used to check the tables.
pub fn mul_slow(mut a: u8, mut b: u8) -> u8 {
    let mut product = 0u8;
    while b != 0 {
        if b & 1 != 0 {
            product ^= a;
        }
        let carry = a & 0x80 != 0;
        a <<= 1;
        if carry {
            a ^= (POLY & 0xFF) as u8;
        }
        b >>= 1;
    }
    product
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn known_values() {
        assert_eq!(exp2(0), 1);
        assert_eq!(exp2(1), 2);
        assert_eq!(exp2(7), 0x80);
        assert_eq!(exp2(8), 0x1D); // x⁸ reduces to x⁴ + x³ + x² + 1
        assert_eq!(exp2(ORDER), 1);
        assert_eq!(mul(0x80, 2), 0x1D);
    }

    #[test]
    fn two_generates_the_field() {
        let mut seen = [false; 256];
        for n in 0..ORDER {
            let x = exp2(n);
            assert!(x != 0 && !seen[x as usize], "2^{n} repeats or is zero");
            seen[x as usize] = true;
        }
    }

    #[test]
    fn mul_matches_slow_mul_exhaustively() {
        for a in 0..=255u8 {
            for b in 0..=255u8 {
                assert_eq!(mul(a, b), mul_slow(a, b), "{a} * {b}");
            }
        }
    }

    #[test]
    fn log_exp_round_trip() {
        for a in 1..=255u8 {
            assert_eq!(exp2(log2(a)), a);
        }
    }

    #[test]
    fn inverses() {
        for a in 1..=255u8 {
            assert_eq!(mul(a, inv(a)), 1, "inverse of {a}");
            assert_eq!(div(a, a), 1);
        }
    }

    #[test]
    fn pow_matches_repeated_mul() {
        for a in 0..=255u8 {
            let mut acc = 1u8;
            for n in 0..300 {
                assert_eq!(pow(a, n), acc, "{a}^{n}");
                acc = mul(acc, a);
            }
        }
    }

    proptest! {
        #[test]
        fn field_axioms(a: u8, b: u8, c: u8) {
            prop_assert_eq!(mul(a, b), mul(b, a));
            prop_assert_eq!(mul(mul(a, b), c), mul(a, mul(b, c)));
            prop_assert_eq!(mul(a, add(b, c)), add(mul(a, b), mul(a, c)));
            prop_assert_eq!(mul(a, 1), a);
            prop_assert_eq!(mul(a, 0), 0);
            if b != 0 {
                prop_assert_eq!(mul(div(a, b), b), a);
            }
        }
    }
}

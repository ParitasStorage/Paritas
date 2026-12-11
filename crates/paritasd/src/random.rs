//! Random identifiers.

use paritas_core::format::Uuid;

/// A random (version 4) UUID from the operating system's generator.
pub(crate) fn uuid_v4() -> Uuid {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).expect("operating system random number generator failed");
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    Uuid(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_bits_and_uniqueness() {
        let a = uuid_v4();
        let b = uuid_v4();
        assert_ne!(a, b);
        assert_eq!(a.0[6] >> 4, 4);
        assert_eq!(a.0[8] >> 6, 0b10);
    }
}

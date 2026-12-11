//! Buffers aligned for direct I/O.

use std::ops::{Deref, DerefMut};

/// Alignment of every buffer: enough for any logical block size in use.
pub(crate) const ALIGN: usize = 4096;

/// A zero-initialised byte buffer whose start is aligned to [`ALIGN`].
pub(crate) struct AlignedBuf {
    storage: Vec<u8>,
    start: usize,
    len: usize,
}

impl AlignedBuf {
    pub(crate) fn zeroed(len: usize) -> AlignedBuf {
        let storage = vec![0u8; len + ALIGN];
        let start = storage.as_ptr().align_offset(ALIGN);
        assert!(start < ALIGN, "cannot align buffer");
        AlignedBuf {
            storage,
            start,
            len,
        }
    }

    /// A copy of `data`, padded with zeros to a multiple of `block`.
    pub(crate) fn padded_copy(data: &[u8], block: usize) -> AlignedBuf {
        let mut buf = AlignedBuf::zeroed(data.len().next_multiple_of(block));
        buf[..data.len()].copy_from_slice(data);
        buf
    }
}

impl Deref for AlignedBuf {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        &self.storage[self.start..self.start + self.len]
    }
}

impl DerefMut for AlignedBuf {
    fn deref_mut(&mut self) -> &mut [u8] {
        &mut self.storage[self.start..self.start + self.len]
    }
}

/// Whether a buffer can be used for direct I/O as-is.
pub(crate) fn is_aligned(buf: &[u8], block: usize) -> bool {
    buf.as_ptr().align_offset(ALIGN) == 0 && buf.len() % block == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alignment() {
        for len in [0, 1, 512, 4096, 10_000] {
            let b = AlignedBuf::zeroed(len);
            assert_eq!(b.len(), len);
            assert_eq!(b.as_ptr().align_offset(ALIGN), 0);
            assert!(b.iter().all(|&x| x == 0));
        }
        let p = AlignedBuf::padded_copy(&[1, 2, 3], 512);
        assert_eq!(p.len(), 512);
        assert_eq!(&p[..4], &[1, 2, 3, 0]);
    }
}

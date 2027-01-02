//! What an encrypted disk holds, in the clear, and back: AES-256 in XTS mode, as
//! the kernel does it for a disk that [`crate::crypt`] made.
//!
//! The kernel does this for everything but one thing: what parity gives back of
//! a damaged file (see [`crate::mend`]) is what was encrypted, and has to be
//! decrypted before it can be compared with the file's checksum. Nothing is
//! written that was not found right by that.

use aws_lc_rs::cipher::{
    AES_256, DecryptingKey, DecryptionContext, EncryptingKey, UnboundCipherKey,
};

/// What is encrypted as one, in bytes: the sectors of [`crate::crypt`].
pub const SECTOR: usize = 4096;

/// A disk's own key.
pub struct Xts {
    encrypt: EncryptingKey,
    decrypt: DecryptingKey,
    tweak: EncryptingKey,
}

impl std::fmt::Debug for Xts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Xts(…)")
    }
}

fn failed<E>(_: E) -> String {
    "AES does not work here".into()
}

impl Xts {
    /// That with the 64 bytes of `key`.
    pub fn new(key: &[u8]) -> Result<Xts, String> {
        if key.len() != 64 {
            return Err(format!("a key of {} bytes, not 64", key.len()));
        }
        let (data, tweak) = key.split_at(32);
        let of = |half: &[u8]| UnboundCipherKey::new(&AES_256, half).map_err(failed);
        Ok(Xts {
            encrypt: EncryptingKey::ecb(of(data)?).map_err(failed)?,
            decrypt: DecryptingKey::ecb(of(data)?).map_err(failed)?,
            tweak: EncryptingKey::ecb(of(tweak)?).map_err(failed)?,
        })
    }

    /// Decrypts `buf`, whole sectors from `offset` on, counted from where what is
    /// encrypted begins.
    pub fn open(&self, offset: u64, buf: &mut [u8]) -> Result<(), String> {
        self.each(offset, buf, |sector| {
            let done = self.decrypt.decrypt(sector, DecryptionContext::None);
            done.map(drop).map_err(failed)
        })
    }

    /// Encrypts it.
    pub fn seal(&self, offset: u64, buf: &mut [u8]) -> Result<(), String> {
        self.each(offset, buf, |sector| {
            self.encrypt.encrypt(sector).map(drop).map_err(failed)
        })
    }

    fn each(
        &self,
        offset: u64,
        buf: &mut [u8],
        aes: impl Fn(&mut [u8]) -> Result<(), String>,
    ) -> Result<(), String> {
        if offset % SECTOR as u64 != 0 || buf.len() % SECTOR != 0 {
            return Err("not whole sectors".into());
        }
        for (n, sector) in buf.chunks_exact_mut(SECTOR).enumerate() {
            // The kernel counts in sectors of 512 bytes, whatever their size is.
            let number = (offset + (n * SECTOR) as u64) / 512;
            let masks = self.masks(u128::from(number), sector.len())?;
            mix(sector, &masks);
            aes(sector)?;
            mix(sector, &masks);
        }
        Ok(())
    }

    /// What each block is mixed with before and after AES.
    fn masks(&self, number: u128, len: usize) -> Result<Vec<u8>, String> {
        let mut first = number.to_le_bytes();
        self.tweak.encrypt(&mut first).map_err(failed)?;
        let mut mask = u128::from_le_bytes(first);
        let mut out = Vec::with_capacity(len);
        for _ in 0..len / 16 {
            out.extend(mask.to_le_bytes());
            // Times x, in the field of 2^128.
            let over = mask >> 127;
            mask = (mask << 1) ^ (over * 0x87);
        }
        Ok(out)
    }
}

fn mix(data: &mut [u8], masks: &[u8]) {
    for (d, m) in data.iter_mut().zip(masks) {
        *d ^= m;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bytes(hex: &str) -> Vec<u8> {
        let digit = |c: u8| (c as char).to_digit(16).unwrap() as u8;
        let pairs = hex.as_bytes().chunks(2);
        pairs.map(|d| digit(d[0]) << 4 | digit(d[1])).collect()
    }

    /// IEEE 1619, vector 10: the first of its 512 bytes.
    #[test]
    fn as_the_standard_says() {
        let key = "27182818284590452353602874713526624977572470936999595749669676273141592653589793\
                   23846264338327950288419716939937510582097494459230781640628620899862";
        let key = bytes(&key[..128.min(key.len())]);
        let xts = Xts::new(&key).unwrap();
        let mut data: Vec<u8> = (0..512).map(|i| i as u8).collect();
        let masks = xts.masks(0xff, 512).unwrap();
        mix(&mut data, &masks);
        xts.encrypt.encrypt(&mut data).unwrap();
        mix(&mut data, &masks);
        assert_eq!(data[..16], bytes("1c3b3a102f770386e4836c99e370cf9b"));
        assert_eq!(data[16..32], bytes("ea00803f5e482357a4ae12d414a3e63b"));
    }

    #[test]
    fn there_and_back() {
        let key: Vec<u8> = (0..64).map(|i| i * 3 + 1).collect();
        let xts = Xts::new(&key).unwrap();
        let clear: Vec<u8> = (0..3 * SECTOR).map(|i| (i % 251) as u8).collect();
        let mut data = clear.clone();
        xts.seal(1 << 40, &mut data).unwrap();
        assert_ne!(data, clear);
        // Each sector by itself, and only where it belongs.
        let mut one = data[SECTOR..2 * SECTOR].to_vec();
        xts.open((1 << 40) + SECTOR as u64, &mut one).unwrap();
        assert_eq!(one, clear[SECTOR..2 * SECTOR]);
        let mut elsewhere = data[..SECTOR].to_vec();
        xts.open(0, &mut elsewhere).unwrap();
        assert_ne!(elsewhere, clear[..SECTOR]);
        xts.open(1 << 40, &mut data).unwrap();
        assert_eq!(data, clear);
        assert!(xts.open(512, &mut data).is_err());
        assert!(xts.open(0, &mut data[..100]).is_err());
        assert!(Xts::new(&key[..32]).is_err());
    }
}

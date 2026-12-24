//! Codes of an authenticator app (TOTP, RFC 6238): six digits from a shared
//! secret and the time, new every 30 seconds.

use ring::hmac;

/// How long a code lasts, in seconds.
pub const STEP: u64 = 30;

/// The bytes of a secret: as many as the hash gives.
pub const SECRET_BYTES: usize = 20;

const BASE32: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

/// A new secret, in base 32, as apps take it.
pub fn new_secret() -> Result<String, String> {
    let mut bytes = [0u8; SECRET_BYTES];
    getrandom::fill(&mut bytes).map_err(|e| format!("no randomness: {e}"))?;
    Ok(to_base32(&bytes))
}

fn to_base32(bytes: &[u8]) -> String {
    let (mut out, mut kept, mut bits) = (String::new(), 0u32, 0);
    for b in bytes {
        kept = kept << 8 | u32::from(*b);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(char::from(BASE32[(kept >> bits & 31) as usize]));
        }
    }
    if bits > 0 {
        out.push(char::from(BASE32[(kept << (5 - bits) & 31) as usize]));
    }
    out
}

/// The bytes of a secret in base 32, however it was typed; `None` if it is
/// not one of [`SECRET_BYTES`].
fn from_base32(text: &str) -> Option<Vec<u8>> {
    let (mut out, mut kept, mut bits) = (Vec::new(), 0u32, 0);
    for c in text.bytes().filter(|c| !matches!(c, b' ' | b'-' | b'=')) {
        let value = BASE32.iter().position(|b| *b == c.to_ascii_uppercase())?;
        kept = kept << 5 | value as u32;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push((kept >> bits) as u8);
        }
    }
    (out.len() == SECRET_BYTES).then_some(out)
}

fn code(secret: &[u8], step: u64) -> u32 {
    let key = hmac::Key::new(hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, secret);
    let tag = hmac::sign(&key, &step.to_be_bytes());
    let tag = tag.as_ref();
    let at = usize::from(tag[tag.len() - 1] & 15);
    let four: [u8; 4] = tag[at..at + 4].try_into().expect("four bytes");
    (u32::from_be_bytes(four) & 0x7fff_ffff) % 1_000_000
}

/// The SHA-256 of `bytes`, in hex digits.
pub fn sha256_hex(bytes: &[u8]) -> String {
    ring::digest::digest(&ring::digest::SHA256, bytes)
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Whether `secret` is one, as [`new_secret`] makes them.
pub fn is_secret(secret: &str) -> bool {
    from_base32(secret).is_some()
}

/// Which step `typed` is the code of, at `now` (seconds since 1970) or one
/// step to either side, as clocks differ. Only those after step `last`: a
/// code works once.
pub fn step_of(secret: &str, typed: &str, now: u64, last: Option<u64>) -> Option<u64> {
    let secret = from_base32(secret)?;
    let digits: String = typed.chars().filter(|c| !c.is_whitespace()).collect();
    if digits.len() != 6 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let typed: u32 = digits.parse().ok()?;
    let step = now / STEP;
    (step.saturating_sub(1)..=step + 1)
        .filter(|s| last.is_none_or(|l| *s > l))
        .find(|s| code(&secret, *s) == typed)
}

/// What an app reads from a QR code: the secret, for `account` at `issuer`.
/// Both are plain letters, digits, dots and dashes; anything else is left out.
pub fn uri(secret: &str, issuer: &str, account: &str) -> String {
    let plain = |s: &str| -> String {
        s.chars()
            .filter(|c| c.is_ascii_alphanumeric() || ".-_".contains(*c))
            .take(63)
            .collect()
    };
    let (issuer, account) = (plain(issuer), plain(account));
    format!("otpauth://totp/{issuer}:{account}?secret={secret}&issuer={issuer}")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The secret of the RFC's examples: `12345678901234567890`.
    const RFC: &str = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";

    #[test]
    fn the_rfcs_examples() {
        assert_eq!(to_base32(b"12345678901234567890"), RFC);
        assert_eq!(from_base32(RFC).unwrap(), b"12345678901234567890");
        // Its codes have eight digits; the last six are ours.
        for (time, eight) in [
            (59u64, 94_287_082u32),
            (1_111_111_109, 7_081_804),
            (1_111_111_111, 14_050_471),
            (1_234_567_890, 89_005_924),
            (2_000_000_000, 69_279_037),
            (20_000_000_000, 65_353_130),
        ] {
            assert_eq!(
                code(b"12345678901234567890", time / STEP),
                eight % 1_000_000
            );
        }
    }

    #[test]
    fn a_code_works_once_and_for_a_while() {
        let now = 1_111_111_109;
        let step = now / STEP;
        assert_eq!(step_of(RFC, "081804", now, None), Some(step));
        assert_eq!(
            step_of(RFC, " 081 804 ", now + 30, None),
            Some(step),
            "typed late"
        );
        assert_eq!(
            step_of(RFC, "081804", now - 30, None),
            Some(step),
            "a clock ahead"
        );
        assert_eq!(step_of(RFC, "081804", now + 90, None), None);
        assert_eq!(step_of(RFC, "081804", now, Some(step)), None, "used");
        assert_eq!(step_of(RFC, "081804", now, Some(step - 1)), Some(step));
        for bad in ["", "81804", "0081804", "08180a", "+81804", "081805"] {
            assert_eq!(step_of(RFC, bad, now, None), None, "{bad:?}");
        }
        assert_eq!(step_of("no secret", "081804", now, None), None);
    }

    #[test]
    fn secrets() {
        let (a, b) = (new_secret().unwrap(), new_secret().unwrap());
        assert!(a != b && a.len() == 32 && is_secret(&a));
        assert!(is_secret(&a.to_lowercase()) && !is_secret(&a[..30]) && !is_secret("0189"));
        assert_eq!(
            uri(RFC, "Paritas", "my server?x"),
            format!("otpauth://totp/Paritas:myserverx?secret={RFC}&issuer=Paritas")
        );
    }
}

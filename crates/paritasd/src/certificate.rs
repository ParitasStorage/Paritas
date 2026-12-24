//! What a certificate for the web page says of itself: whom it is for, who
//! signed it and how long it is good; and telling in time that it ends.
//!
//! The page's own certificate is made by `paritas web` and signed by nobody
//! browsers know. One of the administrator's can take its place (Settings ›
//! System, or `paritas certificate`): it is kept in [`OWN`], the certificate,
//! those that lead to its authority, and its key, in one file.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use x509_parser::prelude::*;

/// Where the administrator's own certificate and its key are kept: one
/// PEM file, so that they never go apart.
pub const OWN: &str = "/var/lib/paritas/web-own.pem";

/// What a certificate says.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Certificate {
    /// The names and addresses it is for.
    pub names: Vec<String>,
    /// Who signed it.
    pub issuer: String,
    /// Whether that is itself.
    pub self_signed: bool,
    /// From when it is good, in seconds since 1970.
    pub from: i64,
    /// Until when.
    pub until: i64,
    /// Its SHA-256 fingerprint, as browsers show it.
    pub fingerprint: String,
}

/// Reads the certificate `der`.
pub fn read(der: &[u8]) -> Result<Certificate, String> {
    let (_, cert) =
        X509Certificate::from_der(der).map_err(|e| format!("not a certificate: {e}"))?;
    let words = |name: &X509Name<'_>| {
        let mut parts = name
            .iter_common_name()
            .chain(name.iter_organization())
            .filter_map(|a| a.as_str().ok());
        parts
            .next()
            .map_or_else(|| name.to_string(), str::to_string)
    };
    let mut names: Vec<String> = cert
        .subject_alternative_name()
        .ok()
        .flatten()
        .map(|san| {
            let names = &san.value.general_names;
            names.iter().filter_map(general_name).collect()
        })
        .unwrap_or_default();
    if names.is_empty() {
        // Before such names there was only this one.
        let subject = cert.subject().iter_common_name();
        names = subject
            .filter_map(|a| a.as_str().ok())
            .map(str::to_string)
            .collect();
    }
    Ok(Certificate {
        names,
        issuer: words(cert.issuer()),
        self_signed: cert.issuer() == cert.subject(),
        from: cert.validity().not_before.timestamp(),
        until: cert.validity().not_after.timestamp(),
        fingerprint: ring::digest::digest(&ring::digest::SHA256, der)
            .as_ref()
            .iter()
            .map(|b| format!("{b:02X}"))
            .collect::<Vec<_>>()
            .join(":"),
    })
}

fn general_name(name: &GeneralName<'_>) -> Option<String> {
    match name {
        GeneralName::DNSName(n) => Some((*n).to_string()),
        GeneralName::IPAddress(b) => match b.len() {
            4 => Some(std::net::Ipv4Addr::from(<[u8; 4]>::try_from(*b).ok()?).to_string()),
            16 => Some(std::net::Ipv6Addr::from(<[u8; 16]>::try_from(*b).ok()?).to_string()),
            _ => None,
        },
        _ => None,
    }
}

/// Reads the first certificate in the PEM file at `path`.
pub fn read_file(path: &Path) -> Result<Certificate, String> {
    let text = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    for pem in Pem::iter_from_buffer(&text) {
        let pem = pem.map_err(|e| format!("{}: {e}", path.display()))?;
        if pem.label == "CERTIFICATE" {
            return read(&pem.contents);
        }
    }
    Err(format!("{}: no certificate in it", path.display()))
}

/// How many days before its end it is told of.
const TOLD_BEFORE: [i64; 3] = [21, 7, 1];

/// How often it is looked at.
const EVERY: u64 = 3600;

/// What was told of the end of the page's own certificate, kept so that a
/// restart does not tell again.
#[derive(Debug, Default)]
pub struct Watch {
    file: Option<PathBuf>,
    /// The end it was told of, and with how many days left; and when it was
    /// last looked at.
    state: Mutex<(Option<(i64, i64)>, u64)>,
}

impl Watch {
    /// What is kept in `file`.
    pub fn new(file: Option<PathBuf>) -> Watch {
        let told = file.as_deref().and_then(crate::record::load).flatten();
        Watch {
            file,
            state: Mutex::new((told, 0)),
        }
    }

    /// What to tell, `now`, of the certificate at `path`: whether it is
    /// urgent, the subject and the body.
    pub fn look(&self, path: &Path, now: u64) -> Option<(bool, String, String)> {
        let mut state = self.state.lock().unwrap();
        if now.saturating_sub(state.1) < EVERY && now >= state.1 {
            return None;
        }
        state.1 = now;
        let cert = read_file(path).ok()?;
        let left = cert.until - now as i64;
        let stage = if left <= 0 {
            0
        } else {
            let days = left / 86400;
            *TOLD_BEFORE.iter().rev().find(|d| days < **d)?
        };
        if state.0.is_some_and(|(u, s)| u == cert.until && s <= stage) {
            return None;
        }
        state.0 = Some((cert.until, stage));
        if let Some(file) = &self.file {
            let bytes = serde_json::to_vec(&state.0).expect("it is plain data");
            if let Err(e) = crate::record::save(file, &bytes) {
                eprintln!("paritasd: {}: {e}", file.display());
            }
        }
        let how = "Put a new one in its place under Settings › System › Certificate, or with \
                   paritas certificate set.";
        Some(if stage == 0 {
            (
                true,
                "The web page's certificate has ended".into(),
                format!("Browsers warn about the page until it has a new one. {how}"),
            )
        } else {
            let days = left / 86400;
            let when = match days {
                0 => "in less than a day".to_string(),
                1 => "in a day".to_string(),
                n => format!("in {n} days"),
            };
            (
                stage == 1,
                format!("The web page's certificate ends {when}"),
                format!("After that browsers warn about the page. {how}"),
            )
        })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Made with OpenSSL for this test: for nas.example.com, *.lan.example
    /// and 192.0.2.7, signed by "Home CA", from 2025-01-01 to 2035-01-01.
    pub(crate) const CERT: &str = "-----BEGIN CERTIFICATE-----
MIIBmjCCAT+gAwIBAgIBATAKBggqhkjOPQQDAjASMRAwDgYDVQQDDAdIb21lIENB
MB4XDTI1MDEwMTAwMDAwMFoXDTM1MDEwMTAwMDAwMFowGjEYMBYGA1UEAwwPbmFz
LmV4YW1wbGUuY29tMFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEUg+lV/V5r6/V
MgQhPKLvLVyEIljBq3TnCI7HXIrOARYLld3f/dbZBP/tXjuGg8mbX2gd/jAS/mVQ
55l5agsinqN+MHwwLwYDVR0RBCgwJoIPbmFzLmV4YW1wbGUuY29tgg0qLmxhbi5l
eGFtcGxlhwTAAAIHMAkGA1UdEwQCMAAwHQYDVR0OBBYEFPWfNtxAypVw2cPFVccN
D7zNuACqMB8GA1UdIwQYMBaAFK9GBFK9Z2Fj/OaUmGILUm3cpkG4MAoGCCqGSM49
BAMCA0kAMEYCIQCHsWw0qo8/cxU/+FnGXASEjgXVk/nm6U18AlTZJi7GLgIhANNU
g43ScHTRSC4xsrQAa0Eom7/lsy1wUP06bv21c0Sa
-----END CERTIFICATE-----
";

    #[test]
    fn what_it_says() {
        let file = std::env::temp_dir().join(format!("paritas-cert-{}.pem", std::process::id()));
        std::fs::write(&file, CERT).unwrap();
        let c = read_file(&file).unwrap();
        assert_eq!(c.names, ["nas.example.com", "*.lan.example", "192.0.2.7"]);
        assert_eq!(c.issuer, "Home CA");
        assert!(!c.self_signed);
        assert_eq!(c.fingerprint.len(), 32 * 3 - 1);
        assert_eq!((c.from, c.until), (1_735_689_600, 2_051_222_400));
        assert!(read(b"nonsense").is_err());
        std::fs::remove_file(&file).unwrap();
        assert!(read_file(&file).is_err());
    }

    #[test]
    fn its_end_is_told_in_time() {
        let dir = std::env::temp_dir().join(format!("paritas-cert-end-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (file, kept) = (dir.join("own.pem"), dir.join("told.json"));
        std::fs::write(&file, CERT).unwrap();
        let end = 2_051_222_400u64;
        let day = 86400;
        let w = Watch::new(Some(kept.clone()));
        assert_eq!(w.look(&file, end - 30 * day), None);
        let told = w.look(&file, end - 20 * day).unwrap();
        assert!(!told.0 && told.1.ends_with("ends in 20 days"), "{told:?}");
        assert_eq!(w.look(&file, end - 19 * day), None);
        // Nor after a restart, until it is nearer.
        let w = Watch::new(Some(kept.clone()));
        assert_eq!(w.look(&file, end - 18 * day), None);
        assert!(w.look(&file, end - 6 * day).is_some());
        assert!(w.look(&file, end - 600).unwrap().0);
        assert!(w.look(&file, end + 60).is_none(), "looked at just now");
        assert!(w.look(&file, end + day).unwrap().1.contains("has ended"));
        assert_eq!(w.look(&file, end + 2 * day), None);
        // One that is not there is nothing to tell of.
        std::fs::remove_file(&file).unwrap();
        assert_eq!(w.look(&file, end + 3 * day), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

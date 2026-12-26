//! HTTPS for the web interface: a certificate and key, either supplied or
//! made (self-signed) at first start and kept for the next.

use rustls::ServerConfig;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::server::ResolvesServerCert;
use rustls::sign::{CertifiedKey, SingleCertAndKey};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Where a made certificate is kept by default.
pub const DEFAULT_CERT: &str = "/var/lib/paritas/web-cert.pem";
/// Where its key is kept by default.
pub const DEFAULT_KEY: &str = "/var/lib/paritas/web-key.pem";

/// A loaded certificate, ready to serve.
pub struct Tls {
    /// The rustls configuration.
    pub config: Arc<ServerConfig>,
    /// The SHA-256 fingerprint of the certificate, as browsers show it
    /// (colon-separated hex), for checking a self-signed certificate.
    pub fingerprint: String,
    /// Whether it was made just now.
    pub created: bool,
    /// Whether it is signed by someone else (a certificate authority), so
    /// that browsers can trust it: not self-signed.
    pub trusted: bool,
}

/// Reads a DER element's header at the start of `der`: its tag, and its
/// contents and what follows it.
fn der_element(der: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let (&tag, rest) = der.split_first()?;
    let (&first, rest) = rest.split_first()?;
    let (len, rest) = if first < 0x80 {
        (first as usize, rest)
    } else {
        let n = (first & 0x7f) as usize;
        if n == 0 || n > 4 || rest.len() < n {
            return None;
        }
        let len = rest[..n].iter().fold(0usize, |a, &b| (a << 8) | b as usize);
        (len, &rest[n..])
    };
    (rest.len() >= len).then(|| (tag, &rest[..len], &rest[len..]))
}

/// Whether the certificate `der` names itself as its issuer: self-signed.
/// `None` if it cannot be read.
pub fn self_signed(der: &[u8]) -> Option<bool> {
    let (_, cert, _) = der_element(der)?;
    let (_, tbs, _) = der_element(cert)?;
    let mut rest = tbs;
    let mut fields = Vec::new();
    while let Some((tag, contents, next)) = der_element(rest) {
        fields.push((tag, contents));
        rest = next;
    }
    // [0] version (optional), serial, signature algorithm, issuer,
    // validity, subject.
    let skip = usize::from(fields.first()?.0 == 0xa0);
    let issuer = fields.get(skip + 2)?.1;
    let subject = fields.get(skip + 4)?.1;
    Some(issuer == subject)
}

fn fail(path: &Path, what: &str, e: impl std::fmt::Display) -> String {
    format!("{}: {what}: {e}", path.display())
}

/// The SHA-256 fingerprint of a certificate.
pub fn fingerprint(der: &[u8]) -> String {
    aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, der)
        .as_ref()
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(":")
}

/// This machine's host name, if known.
fn host_name() -> Option<String> {
    ["/proc/sys/kernel/hostname", "/etc/hostname"]
        .iter()
        .find_map(|p| std::fs::read_to_string(p).ok())
        .or_else(|| std::env::var("COMPUTERNAME").ok())
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

/// Makes a self-signed certificate for this machine: its host name (and
/// `<name>.local`), `localhost`, 127.0.0.1 and ::1. Returns the certificate
/// and key, PEM-encoded.
pub fn make_certificate() -> Result<(String, String), String> {
    make_certificate_for(host_name())
}

/// The same for a machine named `host`.
pub fn make_certificate_for(host: Option<String>) -> Result<(String, String), String> {
    let mut names = vec![
        "localhost".to_owned(),
        "127.0.0.1".to_owned(),
        "::1".to_owned(),
    ];
    if let Some(host) = host {
        names.insert(0, format!("{host}.local"));
        names.insert(0, host);
    }
    let key = rcgen::KeyPair::generate().map_err(|e| e.to_string())?;
    let mut params = rcgen::CertificateParams::new(names).map_err(|e| e.to_string())?;
    params
        .distinguished_name
        .push(rcgen::DnType::CommonName, "Paritas web interface");
    params.not_before = rcgen::date_time_ymd(2025, 1, 1);
    params.not_after = rcgen::date_time_ymd(2045, 1, 1);
    let cert = params.self_signed(&key).map_err(|e| e.to_string())?;
    Ok((cert.pem(), key.serialize_pem()))
}

/// Writes `contents` to `path`, readable by its owner only.
pub(crate) fn write_private(path: &Path, contents: &str) -> Result<(), String> {
    paritasd::record::save(path, contents.as_bytes()).map_err(|e| fail(path, "write", e))
}

/// Whether there is no whole pair at `cert` and `key`, and nothing of worth: a
/// power cut while the first pair was made can leave one of them, or empty
/// files. A certificate an authority signed is somebody's, also without its key.
fn no_pair(cert: &Path, key: &Path) -> bool {
    let none = |p: &Path| {
        std::fs::metadata(p).map_or_else(
            |e| e.kind() == std::io::ErrorKind::NotFound,
            |m| m.len() == 0,
        )
    };
    if none(cert) {
        return true;
    }
    none(key)
        && CertificateDer::from_pem_file(cert).is_ok_and(|c| self_signed(c.as_ref()) == Some(true))
}

/// Loads the certificate and key at `cert` and `key`. If there is no pair
/// and `create` is set, makes a self-signed one there first.
pub fn load(cert: &Path, key: &Path, create: bool) -> Result<Tls, String> {
    let mut created = false;
    if create && no_pair(cert, key) {
        let (cert_pem, key_pem) = make_certificate()?;
        write_private(key, &key_pem)?;
        write_private(cert, &cert_pem)?;
        created = true;
    }
    let certs: Vec<CertificateDer<'static>> = CertificateDer::pem_file_iter(cert)
        .map_err(|e| fail(cert, "read", e))?
        .collect::<Result<_, _>>()
        .map_err(|e| fail(cert, "read", e))?;
    let Some(first) = certs.first() else {
        return Err(fail(cert, "read", "no certificate in it"));
    };
    let fingerprint = fingerprint(first.as_ref());
    let trusted = self_signed(first.as_ref()) == Some(false);
    let key_der = PrivateKeyDer::from_pem_file(key).map_err(|e| fail(key, "read", e))?;
    let config = fixed_config(certs, key_der)
        .map_err(|e| format!("{} and {}: {e}", cert.display(), key.display()))?;
    Ok(Tls {
        config,
        fingerprint,
        created,
        trusted,
    })
}

/// Serves this certificate, whatever comes.
fn fixed_config(
    certs: Vec<CertificateDer<'static>>,
    key: PrivateKeyDer<'static>,
) -> Result<Arc<ServerConfig>, String> {
    let key =
        rustls::crypto::aws_lc_rs::sign::any_supported_type(&key).map_err(|e| e.to_string())?;
    let key = CertifiedKey::new(certs, key);
    key.keys_match().map_err(|e| e.to_string())?;
    server_config(Arc::new(SingleCertAndKey::from(key)))
}

pub(crate) fn server_config(
    certs: Arc<dyn ResolvesServerCert>,
) -> Result<Arc<ServerConfig>, String> {
    let mut config = ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .map_err(|e| e.to_string())?
    .with_no_client_auth()
    .with_cert_resolver(certs);
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(Arc::new(config))
}

/// Where the certificate and key are, by default or as given.
pub fn paths(cert: Option<PathBuf>, key: Option<PathBuf>) -> (PathBuf, PathBuf) {
    (
        cert.unwrap_or_else(|| DEFAULT_CERT.into()),
        key.unwrap_or_else(|| DEFAULT_KEY.into()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signed_by_an_authority_is_trusted() {
        let (mine, _) = make_certificate().unwrap();
        let der = |pem: &str| {
            CertificateDer::pem_slice_iter(pem.as_bytes())
                .next()
                .unwrap()
                .unwrap()
        };
        assert_eq!(self_signed(der(&mine).as_ref()), Some(true));
        let ca_key = rcgen::KeyPair::generate().unwrap();
        let mut ca = rcgen::CertificateParams::new(Vec::<String>::new()).unwrap();
        ca.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        ca.distinguished_name
            .push(rcgen::DnType::CommonName, "Home CA");
        let issuer = rcgen::Issuer::new(ca, ca_key);
        let key = rcgen::KeyPair::generate().unwrap();
        let mut leaf = rcgen::CertificateParams::new(vec!["nas.home".to_owned()]).unwrap();
        leaf.distinguished_name
            .push(rcgen::DnType::CommonName, "nas.home");
        let cert = leaf.signed_by(&key, &issuer).unwrap();
        assert_eq!(self_signed(cert.der().as_ref()), Some(false));
        assert_eq!(self_signed(b"\x30\x03\x02\x01"), None);
    }

    #[test]
    fn made_and_kept() {
        let dir = std::env::temp_dir().join(format!("paritas-tls-{}", std::process::id()));
        let (cert, key) = (dir.join("cert.pem"), dir.join("key.pem"));
        assert!(load(&cert, &key, false).is_err(), "nothing to load");
        let first = load(&cert, &key, true).unwrap();
        assert!(first.created);
        assert_eq!(first.fingerprint.len(), 32 * 3 - 1);
        assert!(!first.trusted, "self-signed");
        let again = load(&cert, &key, true).unwrap();
        assert!(!again.created, "kept for the next start");
        assert_eq!(again.fingerprint, first.fingerprint);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&key).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        // A key that does not match the certificate is refused.
        let (_, other_key) = make_certificate().unwrap();
        std::fs::write(&key, other_key).unwrap();
        assert!(load(&cert, &key, true).is_err());
        // A power cut while the first pair was made: another is made.
        for (gone, emptied) in [(&cert, &key), (&key, &cert)] {
            std::fs::remove_file(gone).unwrap();
            assert!(load(&cert, &key, true).unwrap().created);
            std::fs::write(emptied, "").unwrap();
            assert!(load(&cert, &key, false).is_err());
            assert!(load(&cert, &key, true).unwrap().created);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

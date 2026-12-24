//! The certificate the page is served with, which can be changed while it
//! runs: the one made at first start, or the administrator's own.
//!
//! The own one is a PEM file (see [`paritasd::certificate::OWN`]) looked at
//! every few seconds, so one put there by `paritas certificate` or by a
//! restored backup is used at once. One that cannot be used is never a
//! reason not to serve the page: it is served with the made one, and says
//! why.
//!
//! With an own certificate browsers are not told to use HTTPS only (HSTS):
//! once it ended, or was taken away, they would refuse the page for good.

use crate::tls::server_config;
use paritasd::certificate::{Certificate, read};
use rustls::ServerConfig;
use rustls::crypto::aws_lc_rs::sign::any_supported_type;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::server::{ClientHello, ResolvesServerCert};
use rustls::sign::CertifiedKey;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};
use std::time::SystemTime;

/// A certificate and its key, ready to serve.
#[derive(Debug)]
struct Loaded {
    key: Arc<CertifiedKey>,
    says: Certificate,
}

/// Reads PEM text: the certificate, those leading to its authority in any
/// order, and the key, wherever they are in it.
fn load(pem: &str) -> Result<Loaded, String> {
    if pem.contains("ENCRYPTED") {
        return Err(
            "the key has a password: take it off first (openssl pkey -in key.pem -out plain.pem)"
                .into(),
        );
    }
    let mut certs: Vec<CertificateDer<'static>> = CertificateDer::pem_slice_iter(pem.as_bytes())
        .collect::<Result<_, _>>()
        .map_err(|e| format!("the certificate cannot be read: {e}"))?;
    if certs.is_empty() {
        return Err(
            "no certificate in it: a PEM file is needed, which has -----BEGIN CERTIFICATE-----"
                .into(),
        );
    }
    let key = PrivateKeyDer::from_pem_slice(pem.as_bytes()).map_err(|_| {
        "no key in it: a PEM file is needed, which has -----BEGIN PRIVATE KEY----- or the like"
            .to_string()
    })?;
    let key = any_supported_type(&key).map_err(|e| format!("the key cannot be used: {e}"))?;
    // The certificate the key belongs to goes first, as browsers expect.
    let own = (0..certs.len()).find(|&i| {
        CertifiedKey::new(vec![certs[i].clone()], Arc::clone(&key))
            .keys_match()
            .is_ok()
    });
    let own = own.ok_or("the key does not belong to this certificate")?;
    let first = certs.remove(own);
    let says = read(first.as_ref())?;
    certs.insert(0, first);
    Ok(Loaded {
        key: Arc::new(CertifiedKey::new(certs, key)),
        says,
    })
}

/// What tells that a file changed.
type Seen = Option<(SystemTime, u64)>;

#[derive(Debug, Default)]
struct Own {
    /// Used, if it can be.
    loaded: Option<Arc<Loaded>>,
    /// Why not, if it is there and cannot.
    problem: Option<String>,
    seen: Seen,
}

/// The page's certificates.
#[derive(Debug)]
pub struct Certs {
    made: Arc<Loaded>,
    /// Where the own one is; `None` for the demo, which keeps none.
    file: Option<PathBuf>,
    own: RwLock<Own>,
    /// Held while it is changed.
    changing: Mutex<()>,
}

impl ResolvesServerCert for Certs {
    fn resolve(&self, _: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        Some(Arc::clone(&self.served().key))
    }
}

impl Certs {
    /// The one made here, `cert` and `key` in PEM, unless there is one in
    /// `file`.
    pub fn new(cert: &str, key: &str, file: Option<PathBuf>) -> Result<Arc<Certs>, String> {
        let certs = Certs {
            made: Arc::new(load(&format!("{cert}\n{key}"))?),
            file,
            own: RwLock::default(),
            changing: Mutex::new(()),
        };
        certs.refresh();
        Ok(Arc::new(certs))
    }

    /// The demo's, in memory only, for the demo's name.
    pub fn demo() -> Result<Arc<Certs>, String> {
        let (cert, key) = crate::tls::make_certificate_for(Some("paritas".into()))?;
        Certs::new(&cert, &key, None)
    }

    /// For the server: which certificate is served is asked at each
    /// connection.
    pub fn config(self: &Arc<Self>) -> Result<Arc<ServerConfig>, String> {
        server_config(Arc::clone(self) as Arc<dyn ResolvesServerCert>)
    }

    fn served(&self) -> Arc<Loaded> {
        let own = self.own.read().unwrap();
        Arc::clone(own.loaded.as_ref().unwrap_or(&self.made))
    }

    /// Looks whether the own one is another now.
    pub fn refresh(&self) {
        let Some(file) = &self.file else { return };
        let seen = std::fs::metadata(file)
            .ok()
            .and_then(|m| Some((m.modified().ok()?, m.len())));
        if self.own.read().unwrap().seen == seen {
            return;
        }
        let mut new = Own {
            seen,
            ..Own::default()
        };
        if seen.is_some() {
            let text = std::fs::read_to_string(file).map_err(|e| e.to_string());
            match text.and_then(|t| load(&t)) {
                Ok(l) => {
                    println!(
                        "serving your own certificate: SHA-256 {}",
                        l.says.fingerprint
                    );
                    new.loaded = Some(Arc::new(l));
                }
                Err(why) => {
                    eprintln!("{}: not used: {why}", file.display());
                    new.problem = Some(why);
                }
            }
        }
        *self.own.write().unwrap() = new;
    }

    /// What is served, for the page.
    pub fn status(&self) -> Value {
        self.refresh();
        let served = self.served();
        let own = self.own.read().unwrap();
        json!({
            "own": own.loaded.is_some(),
            "problem": own.problem,
            "names": served.says.names,
            "issuer": served.says.issuer,
            "self_signed": served.says.self_signed,
            "from": served.says.from,
            "until": served.says.until,
            "fingerprint": served.says.fingerprint,
        })
    }

    /// Serves the certificate and key in `pem` from now on.
    pub fn set(&self, pem: &str) -> Result<String, String> {
        let loaded = check(pem)?;
        let _changing = self.changing.lock().unwrap();
        let said = words(&loaded.says);
        match &self.file {
            Some(file) => {
                crate::tls::write_private(file, pem)?;
                // Looked at again, whatever its time says.
                self.own.write().unwrap().seen = None;
                self.refresh();
                if let Some(why) = &self.own.read().unwrap().problem {
                    return Err(why.clone());
                }
            }
            None => {
                self.own.write().unwrap().loaded = Some(Arc::new(loaded));
            }
        }
        Ok(said)
    }

    /// Serves the one made here again.
    pub fn remove(&self) -> Result<String, String> {
        let _changing = self.changing.lock().unwrap();
        if let Some(file) = &self.file {
            remove_file(file)?;
        }
        *self.own.write().unwrap() = Own::default();
        Ok("the page has the certificate Paritas made again: browsers warn about it".into())
    }
}

fn remove_file(file: &std::path::Path) -> Result<(), String> {
    match std::fs::remove_file(file) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            Err(format!("{}: {e}", file.display()))
        }
        _ => Ok(()),
    }
}

/// Refuses what cannot be used, or not any more.
fn check(pem: &str) -> Result<Loaded, String> {
    let loaded = load(pem)?;
    if loaded.says.until <= paritasd::record::now() as i64 {
        return Err("this certificate has ended: browsers would refuse it".into());
    }
    Ok(loaded)
}

fn words(c: &Certificate) -> String {
    let names = match c.names.is_empty() {
        true => "no name".to_string(),
        false => c.names.join(", "),
    };
    format!(
        "the page has your certificate now, for {names}, signed by {}",
        c.issuer
    )
}

/// Puts the certificate and key in `pem` at `file`, for the running server
/// to take up: for `paritas certificate set`.
pub fn put(file: &std::path::Path, pem: &str) -> Result<String, String> {
    let loaded = check(pem)?;
    crate::tls::write_private(file, pem)?;
    Ok(words(&loaded.says))
}

/// Takes it away again.
pub fn take_away(file: &std::path::Path) -> Result<(), String> {
    remove_file(file)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A certificate for `name` signed by an authority, its key, and the
    /// authority's certificate; ended if `old`.
    pub(crate) fn signed(name: &str, old: bool) -> (String, String, String) {
        let ca_key = rcgen::KeyPair::generate().unwrap();
        let mut ca = rcgen::CertificateParams::new(Vec::<String>::new()).unwrap();
        ca.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        ca.distinguished_name
            .push(rcgen::DnType::CommonName, "Home CA");
        let ca_cert = ca.self_signed(&ca_key).unwrap().pem();
        let issuer = rcgen::Issuer::new(ca, ca_key);
        let key = rcgen::KeyPair::generate().unwrap();
        let mut leaf = rcgen::CertificateParams::new(vec![name.to_owned()]).unwrap();
        leaf.not_before = rcgen::date_time_ymd(2020, 1, 1);
        leaf.not_after = rcgen::date_time_ymd(if old { 2021 } else { 2090 }, 1, 1);
        let cert = leaf.signed_by(&key, &issuer).unwrap().pem();
        (cert, key.serialize_pem(), ca_cert)
    }

    #[test]
    fn an_own_one_takes_the_place_of_the_made_one() {
        let dir = std::env::temp_dir().join(format!("paritas-certs-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("own.pem");
        let (cert, key) = crate::tls::make_certificate().unwrap();
        let c = Certs::new(&cert, &key, Some(file.clone())).unwrap();
        let made = c.status();
        assert_eq!(
            (&made["own"], &made["self_signed"]),
            (&json!(false), &json!(true))
        );

        // Refused, with nothing changed: no key, another's key, one with a
        // password, no certificate, one that ended.
        let (cert, key, ca) = signed("nas.home", false);
        let (_, other, _) = signed("nas.home", false);
        let (ended, its_key, _) = signed("nas.home", true);
        for (pem, why) in [
            (cert.clone(), "no key"),
            (format!("{cert}{other}"), "does not belong"),
            (key.clone(), "no certificate"),
            (
                "-----BEGIN ENCRYPTED PRIVATE KEY-----".into(),
                "has a password",
            ),
            (format!("{ended}{its_key}"), "has ended"),
            ("nonsense".into(), "no certificate"),
        ] {
            let e = c.set(&pem).unwrap_err();
            assert!(e.contains(why), "{e}: not {why}");
        }
        assert_eq!(c.status(), made);
        assert!(!file.exists());

        // In any order, the server's own certificate is served first.
        let said = c.set(&format!("{key}\n{ca}\n{cert}")).unwrap();
        assert!(said.contains("nas.home, signed by Home CA"), "{said}");
        let own = c.status();
        assert_eq!(
            (&own["own"], &own["names"]),
            (&json!(true), &json!(["nas.home"]))
        );
        assert_eq!(c.served().key.cert.len(), 2);
        assert_ne!(own["fingerprint"], made["fingerprint"]);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&file).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        // Kept for the next start.
        let (mc, mk) = crate::tls::make_certificate().unwrap();
        let next = Certs::new(&mc, &mk, Some(file.clone())).unwrap();
        assert_eq!(next.status(), own);

        // Broken on the disk, the page is served all the same, and says so.
        std::fs::write(&file, "cut short").unwrap();
        let broken = next.status();
        assert_eq!(broken["own"], false);
        assert!(
            broken["problem"]
                .as_str()
                .unwrap()
                .contains("no certificate")
        );
        // Put right from outside, it is taken up.
        put(&file, &format!("{cert}{key}")).unwrap();
        assert_eq!(next.status()["fingerprint"], own["fingerprint"]);
        next.remove().unwrap();
        assert!(!file.exists() && next.status()["own"] == false);
        c.refresh();
        assert_eq!(c.status(), made);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

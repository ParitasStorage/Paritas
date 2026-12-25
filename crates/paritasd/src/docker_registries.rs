//! Registries of one's own: where images come from besides Docker Hub.
//!
//! An image named `registry.example.com/app` comes from there without any
//! setting, unless the registry wants a login, has a certificate no public
//! authority signed, or has none. What it needs is kept with Docker's
//! settings, and given to the engine and to `docker` each time the engine
//! starts, as the system's own files are in memory:
//!
//! - logins in root's `~/.docker/config.json`, beside any that someone made
//!   there with `docker login`;
//! - certificates in `/etc/docker/certs.d/<address>/ca.crt`;
//! - in the engine's settings, those reached without HTTPS or without
//!   checking it, and those that stand in for Docker Hub.
//!
//! Passwords are never shown again: [`RegistryInfo`] says only that there
//! is one.

use crate::docker::Docker;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// Where root's `docker` keeps its logins.
const LOGINS: &str = "/root/.docker/config.json";
/// Where the engine looks for registries' certificates.
const CERTIFICATES: &str = "/etc/docker/certs.d";
/// The longest certificate text taken, in bytes.
const MAX_CERTIFICATE: usize = 128 << 10;
/// Docker Hub, and what `docker` calls it among its logins.
const HUB: &str = "docker.io";
const HUB_LOGIN: &str = "https://index.docker.io/v1/";

/// A registry, as it is kept.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Registry {
    /// Its address, as images are named by it: `registry.example.com` or
    /// `192.0.2.7:5000`.
    pub address: String,
    /// The user to log in as, if it wants a login.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub user: String,
    /// Their password, or an access token.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub password: String,
    /// Reached without HTTPS, or without checking its certificate.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub insecure: bool,
    /// The certificate of the authority that signed its own (PEM).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub ca: String,
    /// Asked for Docker Hub's images first.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mirror: bool,
}

impl std::fmt::Debug for Registry {
    /// Without the password.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Registry({}, user {:?})", self.address, self.user)
    }
}

/// A registry, as it is shown.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegistryInfo {
    /// Its address.
    pub address: String,
    /// The user logged in as; empty for none.
    #[serde(default)]
    pub user: String,
    /// Reached without HTTPS, or without checking its certificate.
    #[serde(default)]
    pub insecure: bool,
    /// Whether it has a certificate authority of its own.
    #[serde(default)]
    pub own_ca: bool,
    /// Asked for Docker Hub's images first.
    #[serde(default)]
    pub mirror: bool,
}

/// What is to be changed of a registry, or the first said of a new one;
/// what is `None` stays.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewRegistry {
    /// Its address.
    pub address: String,
    /// The user; empty for no login.
    #[serde(default)]
    pub user: Option<String>,
    /// The password.
    #[serde(default)]
    pub password: Option<String>,
    /// See [`Registry::insecure`].
    #[serde(default)]
    pub insecure: Option<bool>,
    /// See [`Registry::ca`]; empty for none.
    #[serde(default)]
    pub ca: Option<String>,
    /// See [`Registry::mirror`].
    #[serde(default)]
    pub mirror: Option<bool>,
}

impl std::fmt::Debug for NewRegistry {
    /// Without the password.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "NewRegistry({}, user {:?})", self.address, self.user)
    }
}

/// A registry's address from what was typed: a host's name or IPv4 address,
/// with a port or without. `https://` before it and a `/` after it are let
/// go of.
pub fn address(typed: &str) -> Result<String, String> {
    let words = typed.trim().to_ascii_lowercase();
    let words = words
        .strip_prefix("https://")
        .or_else(|| words.strip_prefix("http://"))
        .unwrap_or(&words)
        .trim_end_matches('/');
    let wrong = || {
        format!(
            "{typed:?} is not a registry's address: give its name as in the images' names, such as \
             registry.example.com or 192.0.2.7:5000, without a path"
        )
    };
    if ["index.docker.io", "hub.docker.com", "registry-1.docker.io"].contains(&words) {
        return Ok(HUB.into());
    }
    let (host, port) = match words.split_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (words, None),
    };
    let label = |l: &str| {
        !l.is_empty()
            && l.len() <= 63
            && !l.starts_with('-')
            && !l.ends_with('-')
            && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    };
    let port_ok = port.is_none_or(|p| p.parse::<u16>().is_ok_and(|n| n > 0 && n.to_string() == p));
    // Without a dot or a port, Docker takes it for a folder of Docker Hub.
    let named = host == "localhost" || host.contains('.') || port.is_some();
    if host.len() > 253 || !host.split('.').all(label) || !port_ok || !named {
        return Err(wrong());
    }
    Ok(words.to_string())
}

/// The registry's address that an image's name begins with, if any: Docker
/// Hub's images are named without.
pub fn registry_of(image: &str) -> &str {
    match image.split_once('/') {
        Some((first, _)) if first.contains(['.', ':']) || first == "localhost" => first,
        _ => HUB,
    }
}

/// The logins file with those of `registries` in it, and without those of
/// `gone`; whatever else is in `before` stays.
fn logins(before: &str, registries: &[Registry], gone: &[String]) -> String {
    use base64::Engine;
    let mut file: Value = serde_json::from_str(before)
        .ok()
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}));
    if !file["auths"].is_object() {
        file["auths"] = json!({});
    }
    let key = |address: &str| {
        if address == HUB {
            HUB_LOGIN.to_string()
        } else {
            address.to_string()
        }
    };
    let auths = file["auths"].as_object_mut().expect("made above");
    for address in gone {
        auths.remove(&key(address));
    }
    for r in registries {
        if r.user.is_empty() {
            auths.remove(&key(&r.address));
        } else {
            let both = format!("{}:{}", r.user, r.password);
            let auth = base64::engine::general_purpose::STANDARD.encode(both);
            auths.insert(key(&r.address), json!({ "auth": auth }));
        }
    }
    serde_json::to_string_pretty(&file).expect("serialises") + "\n"
}

/// What the engine's settings say of `registries`.
pub(crate) fn engine_settings(registries: &[Registry]) -> Vec<(&'static str, Value)> {
    let insecure: Vec<&str> = registries
        .iter()
        .filter(|r| r.insecure)
        .map(|r| r.address.as_str())
        .collect();
    let mirrors: Vec<String> = registries
        .iter()
        .filter(|r| r.mirror && r.address != HUB)
        .map(|r| format!("https://{}", r.address))
        .collect();
    let mut settings = Vec::new();
    if !insecure.is_empty() {
        settings.push(("insecure-registries", json!(insecure)));
    }
    if !mirrors.is_empty() {
        settings.push(("registry-mirrors", json!(mirrors)));
    }
    settings
}

/// `docker login`'s words for why it failed, in plainer ones where they are
/// known.
fn plainer(said: &str) -> String {
    let has = |s: &str| said.contains(s);
    if has("401") || has("unauthorized") || has("incorrect username or password") {
        "it does not take that user and password".into()
    } else if has("server gave HTTP response to HTTPS client") {
        "it does not speak HTTPS: allow it without, if it is in your own network".into()
    } else if has("has expired or is not yet valid") {
        "its certificate has expired, or is not valid yet: renew it there, or check this \
         server's clock"
            .into()
    } else if has("x509") || has("certificate") {
        "its certificate is not signed by an authority this server knows: give the \
         authority's certificate"
            .into()
    } else if has("no such host") || has("server misbehaving") {
        "there is no such host".into()
    } else if has("connection refused") {
        "it refuses connections there: is the port right?".into()
    } else if has("deadline exceeded") || has("timeout") || has("no route to host") {
        "it does not answer".into()
    } else {
        said.lines().last().unwrap_or(said).trim().to_string()
    }
}

impl Docker {
    /// The registries, as they are shown.
    pub fn registries(&self) -> Vec<RegistryInfo> {
        self.config()
            .registries
            .iter()
            .map(|r| RegistryInfo {
                address: r.address.clone(),
                user: r.user.clone(),
                insecure: r.insecure,
                own_ca: !r.ca.is_empty(),
                mirror: r.mirror,
            })
            .collect()
    }

    /// Adds a registry, or changes one. While the engine runs, a login is
    /// tried, and nothing is changed if it does not work.
    pub fn set_registry(&self, new: &NewRegistry) -> Result<String, String> {
        self.config_file()?;
        let address = address(&new.address)?;
        let _turn = self.changing_registries.lock().unwrap();
        let before = self.config();
        let mut config = before.clone();
        let found = config.registries.iter().position(|r| r.address == address);
        let mut r = found.map_or_else(
            || Registry {
                address: address.clone(),
                ..Registry::default()
            },
            |i| config.registries[i].clone(),
        );
        if let Some(user) = &new.user {
            let user = user.trim();
            if user.contains(':') || user.chars().any(char::is_control) {
                return Err("a user's name has no ':' in it".into());
            }
            if user != r.user {
                r.password.clear();
            }
            r.user = user.to_string();
        }
        if let Some(password) = new.password.as_ref().filter(|p| !p.is_empty()) {
            if password.chars().any(char::is_control) {
                return Err("the password has characters in it that cannot be typed".into());
            }
            r.password = password.clone();
        }
        if r.user.is_empty() {
            r.password.clear();
        } else if r.password.is_empty() {
            return Err(format!(
                "give the password, or an access token, of {}",
                r.user
            ));
        }
        r.insecure = new.insecure.unwrap_or(r.insecure);
        r.mirror = new.mirror.unwrap_or(r.mirror);
        if let Some(ca) = &new.ca {
            let ca = ca.trim();
            if !ca.is_empty()
                && (ca.len() > MAX_CERTIFICATE || !ca.contains("-----BEGIN CERTIFICATE-----"))
            {
                return Err(
                    "that is no certificate: it begins with BEGIN CERTIFICATE (PEM)".into(),
                );
            }
            if ca.contains("PRIVATE KEY") {
                return Err("there is a private key in it: give the certificate alone".into());
            }
            r.ca = if ca.is_empty() {
                String::new()
            } else {
                format!("{ca}\n")
            };
        }
        if r.mirror && r.insecure {
            return Err(
                "one that stands in for Docker Hub has to be reached by HTTPS that is checked"
                    .into(),
            );
        }
        if address == HUB && (r.insecure || r.mirror || !r.ca.is_empty()) {
            return Err("Docker Hub needs a login only".into());
        }
        match found {
            Some(i) => config.registries[i] = r.clone(),
            None => config.registries.push(r.clone()),
        }
        config.registries.sort_by(|a, b| a.address.cmp(&b.address));
        let running = self.engine_root().is_some() && self.need_engine().is_ok();
        self.give_registries(&config.registries, &[], running)?;
        if running && !r.user.is_empty() {
            let place = if address == HUB { "" } else { &address };
            let mut args = vec!["login", "--username", &r.user, "--password-stdin"];
            args.extend((!place.is_empty()).then_some(place));
            if let Err(e) = self.feed("docker", &args, &r.password) {
                // As it was.
                let gone = [address.clone()];
                let gone = if found.is_none() { &gone[..] } else { &[] };
                let _ = self.give_registries(&before.registries, gone, running);
                return Err(format!("{address}: {}", plainer(&e)));
            }
        }
        self.save_config(&config)?;
        let done = if found.is_some() { "changed" } else { "added" };
        Ok(match (running, r.user.is_empty()) {
            (true, false) => format!("{address} {done}: logged in as {}", r.user),
            (false, false) => format!("{address} {done}; the login is used once Docker runs"),
            _ => format!("{address} {done}: its images are named {address}/…"),
        })
    }

    /// Forgets a registry, and its login.
    pub fn remove_registry(&self, typed: &str) -> Result<String, String> {
        self.config_file()?;
        let address = address(typed)?;
        let _turn = self.changing_registries.lock().unwrap();
        let mut config = self.config();
        let before = config.registries.len();
        config.registries.retain(|r| r.address != address);
        if config.registries.len() == before {
            return Err(format!("there is no registry {address} here"));
        }
        self.save_config(&config)?;
        let running = self.engine_root().is_some();
        self.give_registries(&config.registries, std::slice::from_ref(&address), running)?;
        Ok(format!("{address} removed, with its login"))
    }

    /// Writes what `docker` and the engine need to reach `registries`, and
    /// takes away that of `gone`. An engine that is running reads its
    /// settings again, without its containers stopping.
    pub(crate) fn give_registries(
        &self,
        registries: &[Registry],
        gone: &[String],
        running: bool,
    ) -> Result<(), String> {
        let file = Path::new(LOGINS);
        let before = std::fs::read_to_string(self.host(file)).unwrap_or_default();
        if !before.is_empty() || registries.iter().any(|r| !r.user.is_empty()) {
            self.write(file, &logins(&before, registries, gone))?;
        }
        let folder = |address: &str| PathBuf::from(CERTIFICATES).join(address);
        for r in registries.iter().filter(|r| !r.ca.is_empty()) {
            self.write(&folder(&r.address).join("ca.crt"), &r.ca)?;
        }
        let without = registries
            .iter()
            .filter(|r| r.ca.is_empty())
            .map(|r| &r.address);
        for address in without.chain(gone) {
            let folder = folder(address);
            if self.host(&folder).is_dir() {
                std::fs::remove_dir_all(self.host(&folder))
                    .map_err(|e| format!("{}: {e}", folder.display()))?;
            }
        }
        if running {
            self.write_daemon_json(registries)?;
            self.run("systemctl", &["reload", "docker.service"])?;
        }
        Ok(())
    }

    /// What the engine is told to log in with at the registry of `image`,
    /// for what it is asked itself: `docker` and Compose read the logins.
    pub(crate) fn login_for(&self, image: &str) -> Option<String> {
        use base64::Engine;
        let config = self.config();
        let r = config
            .registries
            .iter()
            .find(|r| r.address == registry_of(image) && !r.user.is_empty())?;
        let server = if r.address == HUB {
            HUB_LOGIN
        } else {
            &r.address
        };
        let login = json!({ "username": r.user, "password": r.password, "serveraddress": server });
        Some(base64::engine::general_purpose::URL_SAFE.encode(login.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        for (typed, meant) in [
            ("registry.example.com", "registry.example.com"),
            (" https://Registry.Example.com/ ", "registry.example.com"),
            ("192.0.2.7:5000", "192.0.2.7:5000"),
            ("nas:5000", "nas:5000"),
            ("localhost", "localhost"),
            ("hub.docker.com", "docker.io"),
        ] {
            assert_eq!(address(typed).unwrap(), meant);
        }
        for wrong in [
            "",
            "registry",
            "example.com/app",
            "a b.com",
            "-x.com",
            "../etc",
            "..",
            "example.com:0",
            "example.com:99999",
            "example.com:080",
            "example.com:1:2",
            "user@example.com",
        ] {
            assert!(address(wrong).is_err(), "{wrong}");
        }
        assert_eq!(registry_of("nginx:1"), "docker.io");
        assert_eq!(registry_of("library/nginx"), "docker.io");
        assert_eq!(registry_of("ghcr.io/x/y:1"), "ghcr.io");
        assert_eq!(registry_of("nas:5000/x"), "nas:5000");
    }

    #[test]
    fn the_logins_file() {
        let r = |address: &str, user: &str| Registry {
            address: address.into(),
            user: user.into(),
            password: "pw".into(),
            ..Registry::default()
        };
        let by_hand = r#"{"auths":{"other.example":{"auth":"eDp5"}},"psFormat":"x"}"#;
        let one = logins(by_hand, &[r("a.example", "me"), r("docker.io", "hub")], &[]);
        let v: Value = serde_json::from_str(&one).unwrap();
        assert_eq!(v["auths"]["a.example"]["auth"], "bWU6cHc=");
        assert_eq!(v["auths"][HUB_LOGIN]["auth"], "aHViOnB3");
        assert_eq!(v["auths"]["other.example"]["auth"], "eDp5", "made by hand");
        assert_eq!(v["psFormat"], "x");
        // One without a login any more, and one that is gone.
        let two = logins(&one, &[r("a.example", "")], &["docker.io".into()]);
        let v: Value = serde_json::from_str(&two).unwrap();
        assert_eq!(v["auths"].as_object().unwrap().len(), 1, "{two}");
        assert!(logins("not json", &[], &[]).contains("auths"));
    }

    #[test]
    fn passwords_are_not_shown() {
        let r = Registry {
            address: "a.example".into(),
            user: "me".into(),
            password: "secret".into(),
            ..Registry::default()
        };
        assert!(!format!("{r:?}").contains("secret"));
        let new = NewRegistry {
            address: "a.example".into(),
            password: Some("secret".into()),
            ..NewRegistry::default()
        };
        assert!(!format!("{new:?}").contains("secret"));
    }

    #[test]
    fn what_a_login_says() {
        for (said, meant) in [
            (
                "Error response from daemon: login attempt to https://a/v2/ failed with status: 401 Unauthorized",
                "does not take that user",
            ),
            (
                "Get \"https://a:5000/v2/\": http: server gave HTTP response to HTTPS client",
                "does not speak HTTPS",
            ),
            (
                "tls: failed to verify certificate: x509: certificate signed by unknown authority",
                "give the authority's certificate",
            ),
            (
                "tls: failed to verify certificate: x509: certificate has expired or is not yet valid: current time",
                "has expired",
            ),
            (
                "dial tcp: lookup a on 192.0.2.1:53: no such host",
                "no such host",
            ),
            ("something\nelse", "else"),
        ] {
            assert!(plainer(said).contains(meant), "{said}: {}", plainer(said));
        }
    }
}

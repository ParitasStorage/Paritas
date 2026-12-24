//! A certificate for the web page that browsers trust, gotten from Let's
//! Encrypt and renewed in time, for a domain of the user's.
//!
//! That a domain is one's own is shown by a record in its DNS, which works
//! for a server that nobody reaches from the internet. `lego`, an optional
//! package of the release, makes that record with the help of the domain's
//! DNS provider, and gets the certificate; it runs in a unit of its own that
//! sees little of the server. What it gets is put where an administrator's
//! own certificate goes ([`crate::certificate::OWN`]), and the web page uses
//! it from then on.
//!
//! The access to the DNS provider has to be kept for the renewals: with the
//! settings, on the boot stick, which only root can read. It is never given
//! out again.

use crate::docker::Programs;
use crate::packages::Packages;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// Where the settings are kept by default.
pub const DEFAULT_CONFIG: &str = "/etc/paritas/acme.json";
/// The package with `lego`.
pub const PACKAGE: &str = "lego";
/// Where `lego` keeps its account.
const FOLDER: &str = "/var/lib/paritas/acme";
/// Where what it needs is while it runs.
const RUN: &str = "/run/paritas";
/// The unit it runs in.
const UNIT: &str = "paritas-acme.service";

/// A certificate is renewed this long before its end.
const RENEW_BEFORE: i64 = 30 * 86_400;
/// How long after a try that failed the next one is.
const AGAIN: u64 = 12 * 3600;

/// Said where it is not managed.
pub const NOT_MANAGED: &str = "Paritas gets certificates on the Paritas OS only";

/// What the user chose.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcmeSettings {
    /// The name the page is opened by: `nas.example.com`.
    pub domain: String,
    /// Where Let's Encrypt can write to; may be empty.
    #[serde(default)]
    pub email: String,
    /// The DNS provider, as `lego` calls it: `cloudflare`.
    pub provider: String,
    /// The access to it, as `lego` wants it: `CLOUDFLARE_DNS_API_TOKEN`.
    #[serde(default)]
    pub access: BTreeMap<String, String>,
}

/// How the last try went.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Try {
    /// When it ended, in seconds since 1970.
    pub at: u64,
    /// Why it did not work, if it did not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// What is shown.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcmeInfo {
    /// Why it cannot be used here, if so.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable: Option<String>,
    /// The settings, if it is on: the access without its values.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settings: Option<AcmeSettings>,
    /// Whether one is being gotten.
    pub working: bool,
    /// How the last try went.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last: Option<Try>,
}

impl AcmeSettings {
    /// Checks, and tidies, what the user gave.
    pub fn check(&mut self) -> Result<(), String> {
        self.domain = self
            .domain
            .trim()
            .trim_end_matches('.')
            .to_ascii_lowercase();
        self.email = self.email.trim().to_string();
        self.provider = self.provider.trim().to_ascii_lowercase();
        let label = |l: &str| {
            !l.is_empty()
                && l.len() <= 63
                && !l.starts_with('-')
                && !l.ends_with('-')
                && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        };
        let labels: Vec<&str> = self.domain.split('.').collect();
        if labels.len() < 2 || self.domain.len() > 253 || !labels.iter().all(|l| label(l)) {
            return Err(format!(
                "{:?} is not a full domain name, such as nas.example.com",
                self.domain
            ));
        }
        let last = labels[labels.len() - 1];
        if ["local", "lan", "home", "internal", "localhost", "arpa"].contains(&last)
            || last.bytes().all(|b| b.is_ascii_digit())
        {
            return Err(format!(
                "{} is not a name on the internet: a domain that you own is needed",
                self.domain
            ));
        }
        let plain = |s: &str| {
            s.chars()
                .all(|c| c.is_ascii_graphic() && !"\"'\\$`".contains(c))
        };
        if !self.email.is_empty() && !(self.email.contains('@') && plain(&self.email)) {
            return Err(format!("{:?} is not an e-mail address", self.email));
        }
        let word = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-';
        if self.provider.is_empty()
            || self.provider.starts_with('-')
            || self.provider.len() > 40
            || !self.provider.chars().all(word)
        {
            return Err("choose the domain's DNS provider".into());
        }
        // These run a program, or wait for someone to type.
        if ["exec", "manual"].contains(&self.provider.as_str()) {
            return Err(format!("{} cannot be used here", self.provider));
        }
        if self.access.len() > 20 {
            return Err("that is too much for the access to a DNS provider".into());
        }
        for (key, value) in &self.access {
            let key_ok = !key.is_empty()
                && key.len() <= 64
                && key
                    .bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
                && !["LEGO", "LD_", "PATH", "HOME", "SSL_"]
                    .iter()
                    .any(|p| key.starts_with(p));
            if !key_ok {
                return Err(format!("{key:?} is not a setting of a DNS provider"));
            }
            if value.len() > 4096 || value.chars().any(char::is_control) {
                return Err(format!("{key}: that value cannot be used"));
            }
        }
        Ok(())
    }

    /// The access as systemd reads it from a file.
    fn environment(&self) -> String {
        let quoted = |v: &str| {
            v.replace('\\', "\\\\")
                .replace('"', "\\\"")
                .replace('$', "\\$")
        };
        self.access
            .iter()
            .map(|(k, v)| format!("{k}=\"{}\"\n", quoted(v)))
            .collect()
    }
}

/// What `lego` says went wrong, in one line.
fn plainer(said: &str) -> String {
    let line = said
        .lines()
        .rev()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("it ended with an error");
    // Its log's date and time.
    let line = line
        .split_once(' ')
        .filter(|(d, _)| d.len() == 10 && d.contains('/'))
        .and_then(|(_, rest)| rest.split_once(' '))
        .map_or(line, |(_, rest)| rest);
    let has = |w: &str| line.contains(w);
    if has("rateLimited") {
        return "Let's Encrypt has given out too many certificates for this name for now: try \
                again in some days"
            .into();
    }
    if has("some credentials information are missing") {
        return format!("the access to the DNS provider is not complete ({line})");
    }
    let clean: String = line.chars().filter(|c| !c.is_control()).take(400).collect();
    clean
}

/// Whether it is time to get one: there is none, it is for another name, or it
/// ends within [`RENEW_BEFORE`].
fn due(now: u64, domain: &str, there: Option<&crate::certificate::Certificate>) -> bool {
    there.is_none_or(|c| {
        !c.names.iter().any(|n| n.eq_ignore_ascii_case(domain))
            || c.self_signed
            || c.until - (now as i64) < RENEW_BEFORE
    })
}

#[derive(Debug, Default)]
struct State {
    working: bool,
    last: Option<Try>,
}

/// Getting and renewing the certificate, for the server.
pub struct Acme {
    /// Where the settings are; `None` where it is not managed.
    config: Option<PathBuf>,
    /// Where the certificate goes.
    own: PathBuf,
    programs: Box<dyn Programs>,
    state: Mutex<State>,
}

impl Default for Acme {
    /// Not managed: everything is refused.
    fn default() -> Acme {
        Acme::new(None)
    }
}

impl std::fmt::Debug for Acme {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Acme")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

impl Acme {
    /// With the settings in `config` (`None`: not managed).
    pub fn new(config: Option<PathBuf>) -> Acme {
        Acme::with_programs(
            config,
            crate::certificate::OWN.into(),
            crate::docker::system_programs(),
        )
    }

    /// The same, with the certificate put at `own`, and the system reached by
    /// `programs`.
    pub fn with_programs(
        config: Option<PathBuf>,
        own: PathBuf,
        programs: Box<dyn Programs>,
    ) -> Acme {
        Acme {
            config,
            own,
            programs,
            state: Mutex::default(),
        }
    }

    fn settings(&self) -> Option<AcmeSettings> {
        crate::record::load(self.config.as_deref()?)
    }

    /// What there is to show.
    pub fn info(&self) -> AcmeInfo {
        let state = self.state.lock().unwrap();
        AcmeInfo {
            unavailable: self.config.is_none().then(|| NOT_MANAGED.to_string()),
            settings: self.settings().map(|mut s| {
                s.access.values_mut().for_each(String::clear);
                s
            }),
            working: state.working,
            last: state.last.clone(),
        }
    }

    /// Keeps `new`, and gets a certificate by them in the background. Values
    /// of the access that are empty stay as they were, for the same provider.
    pub fn set(
        self: &Arc<Self>,
        packages: &Arc<Packages>,
        mut new: AcmeSettings,
        tell: impl Fn(bool, &str, &str) + Send + 'static,
    ) -> Result<String, String> {
        let file = self.config.as_deref().ok_or(NOT_MANAGED)?;
        new.check()?;
        if let Some(old) = self.settings().filter(|o| o.provider == new.provider) {
            for (key, value) in &mut new.access {
                if value.is_empty() {
                    *value = old.access.get(key).cloned().unwrap_or_default();
                }
            }
        }
        if let Some((key, _)) = new.access.iter().find(|(_, v)| v.is_empty()) {
            return Err(format!("give {key} a value"));
        }
        if self.state.lock().unwrap().working {
            return Err("a certificate is being gotten already".into());
        }
        let text = serde_json::to_vec_pretty(&new).expect("serialises");
        crate::record::save(file, &text).map_err(|e| format!("{}: {e}", file.display()))?;
        let _ = std::fs::remove_file(crate::record::tmp_of(file));
        self.get(packages, new.clone(), tell);
        Ok(format!(
            "a certificate for {} is being gotten: it takes some minutes",
            new.domain
        ))
    }

    /// Ends it: the settings are forgotten. The certificate stays until it is
    /// removed, or ends.
    pub fn forget(&self) -> Result<String, String> {
        let file = self.config.as_deref().ok_or(NOT_MANAGED)?;
        match std::fs::remove_file(file) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err("no certificate is gotten".into());
            }
            Err(e) => return Err(format!("{}: {e}", file.display())),
            Ok(()) => {}
        }
        self.state.lock().unwrap().last = None;
        Ok("the certificate is not renewed any more: it can be used until it ends".into())
    }

    /// Renews the certificate if it is time to; `tell` is told, with whether
    /// it is bad news, a subject and the text.
    pub fn look(
        self: &Arc<Self>,
        packages: &Arc<Packages>,
        now: u64,
        tell: impl Fn(bool, &str, &str) + Send + 'static,
    ) {
        let Some(settings) = self.settings() else {
            return;
        };
        {
            let state = self.state.lock().unwrap();
            let tried = state.last.as_ref();
            if state.working || tried.is_some_and(|t| t.error.is_some() && now < t.at + AGAIN) {
                return;
            }
        }
        let there = crate::certificate::read_file(&self.own).ok();
        if due(now, &settings.domain, there.as_ref()) {
            self.get(packages, settings, tell);
        }
    }

    fn get(
        self: &Arc<Self>,
        packages: &Arc<Packages>,
        settings: AcmeSettings,
        tell: impl Fn(bool, &str, &str) + Send + 'static,
    ) {
        self.state.lock().unwrap().working = true;
        let (me, packages) = (Arc::clone(self), Arc::clone(packages));
        let work = move || {
            let result = me.fetch(&packages, &settings);
            let error = result.err();
            {
                let mut state = me.state.lock().unwrap();
                state.working = false;
                state.last = Some(Try {
                    at: crate::notify::now(),
                    error: error.clone(),
                });
            }
            match error {
                None => tell(
                    false,
                    "The web page has a new certificate",
                    &format!(
                        "It is for {}, and is renewed by itself. Browsers trust it when the page \
                         is opened by that name.",
                        settings.domain
                    ),
                ),
                Some(e) => tell(
                    true,
                    "The web page's certificate could not be gotten",
                    &format!(
                        "{}: {e}. It is tried again in some hours (Settings \u{203a} System \
                         \u{203a} Certificate).",
                        settings.domain
                    ),
                ),
            }
        };
        let started = std::thread::Builder::new()
            .name("paritas-acme".into())
            .spawn(work);
        if started.is_err() {
            self.state.lock().unwrap().working = false;
        }
    }

    /// Has `lego` get one, and puts it in its place.
    fn fetch(&self, packages: &Packages, settings: &AcmeSettings) -> Result<(), String> {
        let there = packages.info().packages;
        if !there.iter().any(|p| p.package.name == PACKAGE && p.active) {
            packages.install(PACKAGE)?;
        }
        let host = |p: &Path| self.programs.host(p);
        let folder = host(Path::new(FOLDER));
        std::fs::create_dir_all(&folder).map_err(|e| format!("{FOLDER}: {e}"))?;
        let given = Path::new(RUN).join("acme.env");
        crate::record::save(&host(&given), settings.environment().as_bytes())
            .map_err(|e| format!("{}: {e}", given.display()))?;
        let mut args: Vec<String> = ["--pipe", "--wait", "--collect", "--quiet"]
            .map(String::from)
            .to_vec();
        args.push(format!("--unit={UNIT}"));
        for p in [
            "NoNewPrivileges=yes",
            "ProtectSystem=strict",
            "ProtectHome=yes",
            "PrivateTmp=yes",
            "PrivateDevices=yes",
            "ProtectKernelTunables=yes",
            "ProtectKernelModules=yes",
            "ProtectControlGroups=yes",
            "RestrictSUIDSGID=yes",
            "RestrictNamespaces=yes",
            "RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6",
            "CapabilityBoundingSet=",
            "InaccessiblePaths=-/etc/paritas -/etc/shadow -/etc/ssh -/boot -/mnt",
            "RuntimeMaxSec=900",
        ] {
            args.push(format!("--property={p}"));
        }
        args.push(format!(
            "--property=TemporaryFileSystem=/var/lib/paritas {RUN}"
        ));
        args.push(format!("--property=BindPaths={FOLDER}"));
        args.push(format!("--property=EnvironmentFile={}", given.display()));
        args.extend(["--", "/usr/bin/lego", "--accept-tos", "--path", FOLDER].map(String::from));
        // One is wanted, though nothing is sent to it: at the user's own
        // domain if they gave none.
        let email = match settings.email.as_str() {
            "" => format!("paritas@{}", settings.domain),
            e => e.to_string(),
        };
        for (key, value) in [
            ("--email", email.as_str()),
            ("--dns", settings.provider.as_str()),
            ("--domains", settings.domain.as_str()),
        ] {
            args.extend([key.to_string(), value.to_string()]);
        }
        if let Ok(server) = std::env::var("PARITAS_ACME_SERVER") {
            // For tests: an authority of their own.
            args.extend(["--server".to_string(), server]);
            args.push("--dns.disable-cp".into());
        }
        args.push("run".into());
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let done = self.programs.run("systemd-run", &args);
        let given = host(&given);
        let _ = std::fs::remove_file(&given);
        let _ = std::fs::remove_file(crate::record::tmp_of(&given));
        done.map_err(|e| plainer(&e))?;

        let made = folder.join("certificates");
        let read = |end: &str| {
            let file = made.join(format!("{}.{end}", settings.domain));
            std::fs::read_to_string(&file).map_err(|e| format!("{}: {e}", file.display()))
        };
        let pem = format!("{}\n{}", read("crt")?.trim(), read("key")?);
        crate::record::save(&self.own, pem.as_bytes())
            .map_err(|e| format!("{}: {e}", self.own.display()))?;
        // The key is in one place only.
        let _ = std::fs::remove_dir_all(made);
        Ok(())
    }
}

/// Answers a request about it, or gives it back.
pub fn answer(
    acme: &Arc<Acme>,
    packages: &Arc<Packages>,
    notifier: &Arc<crate::notify::Notifier>,
    req: crate::control::Request,
) -> Result<crate::control::Response, Box<crate::control::Request>> {
    use crate::control::{Request, Response};
    let done = |r: Result<String, String>| match r {
        Ok(m) => Response::Done(m),
        Err(e) => Response::Error(e),
    };
    Ok(match req {
        Request::Acme => Response::Acme(acme.info()),
        Request::SetAcme { settings } => done(acme.set(packages, settings, teller(notifier))),
        Request::ForgetAcme => done(acme.forget()),
        other => return Err(Box::new(other)),
    })
}

/// Tells of it by `notifier`.
pub fn teller(
    notifier: &Arc<crate::notify::Notifier>,
) -> impl Fn(bool, &str, &str) + Send + 'static {
    let notifier = Arc::clone(notifier);
    move |bad, subject, body| {
        let level = if bad {
            crate::notify::Level::Warning
        } else {
            crate::notify::Level::Info
        };
        notifier.notify(level, subject.to_string(), body.to_string());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::certificate::Certificate;

    fn settings() -> AcmeSettings {
        AcmeSettings {
            domain: " NAS.Example.com. ".into(),
            email: "me@example.com".into(),
            provider: "cloudflare".into(),
            access: [("CLOUDFLARE_DNS_API_TOKEN".into(), "a\"b\\c$d".into())].into(),
        }
    }

    #[test]
    fn what_is_refused() {
        let mut s = settings();
        s.check().unwrap();
        assert_eq!(s.domain, "nas.example.com");
        assert_eq!(
            s.environment(),
            "CLOUDFLARE_DNS_API_TOKEN=\"a\\\"b\\\\c\\$d\"\n"
        );
        let with = |f: &dyn Fn(&mut AcmeSettings)| {
            let mut s = settings();
            f(&mut s);
            s.check().is_err()
        };
        for domain in [
            "",
            "nas",
            "nas.local",
            "nas.lan",
            "192.0.2.7",
            "*.example.com",
            "a..com",
        ] {
            assert!(with(&|s| s.domain = domain.into()), "{domain}");
        }
        for domain in ["-x.example.com", "a b.com", "a;b.com", "a.com/x"] {
            assert!(with(&|s| s.domain = domain.into()), "{domain}");
        }
        for provider in ["", "exec", "manual", "a b", "--http"] {
            assert!(with(&|s| s.provider = provider.into()), "{provider:?}");
        }
        for key in [
            "",
            "lower",
            "LD_PRELOAD",
            "PATH",
            "LEGO_PATH",
            "A B",
            "A=B",
            "HOME",
        ] {
            assert!(
                with(&|s| s.access = [(key.into(), "x".into())].into()),
                "{key:?}"
            );
        }
        assert!(with(&|s| s.access = [("A".into(), "x\nB=y".into())].into()));
        assert!(with(&|s| s.email = "me".into()));
        assert!(!with(&|s| s.email.clear()));
    }

    #[test]
    fn when_it_is_renewed() {
        let day = 86_400;
        let now = 1_800_000_000u64;
        let cert = |names: &[&str], days: i64| Certificate {
            names: names.iter().map(|n| n.to_string()).collect(),
            until: now as i64 + days * day,
            ..Certificate::default()
        };
        assert!(due(now, "nas.example.com", None));
        assert!(!due(
            now,
            "nas.example.com",
            Some(&cert(&["NAS.example.com"], 31))
        ));
        assert!(due(
            now,
            "nas.example.com",
            Some(&cert(&["nas.example.com"], 29))
        ));
        assert!(due(
            now,
            "nas.example.com",
            Some(&cert(&["old.example.com"], 80))
        ));
    }

    #[test]
    fn what_went_wrong() {
        let said = "2026/12/24 04:12:01 [INFO] acme: Registering account\n\
                    2026/12/24 04:12:02 cloudflare: some credentials information are missing: \
                    CLOUDFLARE_EMAIL\n";
        let e = plainer(said);
        assert!(
            e.starts_with("the access to the DNS provider is not complete (cloudflare:"),
            "{e}"
        );
        assert_eq!(plainer("no date here"), "no date here");
        assert_eq!(plainer("\n"), "it ended with an error");
    }

    #[test]
    fn the_access_is_not_given_out() {
        let dir = std::env::temp_dir().join(format!("paritas-acme-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let file = dir.join("acme.json");
        let mut s = settings();
        s.check().unwrap();
        crate::record::save(&file, &serde_json::to_vec(&s).unwrap()).unwrap();
        let acme = Acme::with_programs(
            Some(file),
            dir.join("own.pem"),
            crate::docker::system_programs(),
        );
        let shown = acme.info().settings.unwrap();
        assert_eq!(shown.access["CLOUDFLARE_DNS_API_TOKEN"], "");
        assert_eq!(shown.domain, "nas.example.com");
        acme.forget().unwrap();
        assert!(acme.info().settings.is_none() && acme.forget().is_err());
        assert!(Acme::default().forget().is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

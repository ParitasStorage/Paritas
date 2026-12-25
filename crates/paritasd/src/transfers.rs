//! Copying files between a folder here and another computer, started from
//! the web page's File Transfer: over SFTP, SCP, FTP (with TLS or without)
//! or SMB.
//!
//! `rclone`, an optional package of the release, speaks all of them but
//! SCP, for which OpenSSH's `scp` is used; that protocol cannot list
//! folders. Each runs in a unit of its own that sees none of the array but
//! the folder chosen: what the other computer sends, or a link someone left
//! in a share, reaches nothing else. It is a job like the file browser's
//! ([`crate::files::FileJobs`]), with its progress, and can be cancelled.
//!
//! Passwords are used and forgotten: a saved connection has none. For SSH
//! the server can have a key of its own instead. The other computer's host
//! keys are shown when first met, and kept with the connection: another
//! one later is refused.

// The tools are run on Linux only.
#![cfg_attr(not(target_os = "linux"), allow(dead_code, unused_imports))]

use crate::docker::Programs;
use crate::packages::Packages;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

/// Where the connections are kept by default.
pub const DEFAULT_CONFIG: &str = "/etc/paritas/transfers.json";
/// The transfers on a schedule, beside them.
const PLANS: &str = "transfer-plans.json";
/// This server's own SSH key, beside them.
const KEY: &str = "transfer-key";
/// The package with rclone.
pub const PACKAGE: &str = "rclone";
/// Where what a transfer needs is kept while it goes.
const RUN: &str = "/run/paritas";
/// Prints the password in the file it is told of, for `scp`.
const ASKPASS: &str = "/usr/local/lib/paritas/askpass";
/// The most entries of a folder that are listed.
const MOST_ENTRIES: usize = 5000;
/// The most connections kept, and items copied at a time.
const MOST: usize = 200;

/// Said where it is not managed.
pub const NOT_MANAGED: &str = "files are transferred by Paritas on the Paritas OS only: on \
     another system, use its own tools";

/// How the other computer is spoken to.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Protocol {
    /// Files over SSH.
    #[default]
    Sftp,
    /// SSH's older copying, for computers without SFTP.
    Scp,
    /// FTP.
    Ftp,
    /// Windows' and Samba's shares.
    Smb,
}

impl Protocol {
    fn port(self) -> u16 {
        match self {
            Protocol::Sftp | Protocol::Scp => 22,
            Protocol::Ftp => 21,
            Protocol::Smb => 445,
        }
    }

    pub(crate) fn ssh(self) -> bool {
        matches!(self, Protocol::Sftp | Protocol::Scp)
    }
}

/// Whether FTP is encrypted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FtpTls {
    /// It is, after the greeting (FTPES).
    #[default]
    Explicit,
    /// It is, from the start (FTPS, usually port 990).
    Implicit,
    /// It is not: the password and the files can be read on the way.
    None,
}

/// Another computer.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Remote {
    /// How it is spoken to.
    pub protocol: Protocol,
    /// Its name or address.
    pub host: String,
    /// Its port, if not the protocol's usual one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    /// The user there; for FTP and SMB, a guest if empty.
    #[serde(default)]
    pub user: String,
    /// For SMB: the user's domain.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub domain: String,
    /// For FTP.
    #[serde(default)]
    pub tls: FtpTls,
    /// For FTP with TLS: take any certificate, such as one it made itself.
    #[serde(default)]
    pub any_certificate: bool,
    /// For SSH: its host keys (`ssh-ed25519 AAAA…`), as confirmed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub host_keys: Vec<String>,
}

/// A connection, as kept: without a password.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Connection {
    /// Its name.
    pub name: String,
    /// The computer.
    #[serde(flatten)]
    pub remote: Remote,
    /// The folder there it opens with.
    #[serde(default)]
    pub path: String,
}

/// What there is to transfer with.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransfersInfo {
    /// Why nothing can be transferred here, if so.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable: Option<String>,
    /// The connections kept, by name.
    pub connections: Vec<Connection>,
    /// The public half of this server's own SSH key, if it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// The transfers done on a schedule.
    #[serde(default)]
    pub plans: Vec<crate::plans::PlanInfo>,
}

/// The host keys a computer showed.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostKeys {
    /// The keys.
    pub keys: Vec<String>,
    /// Each one's kind and fingerprint, as `ssh-keygen -l` prints it:
    /// `ED25519 SHA256:…`.
    pub fingerprints: Vec<String>,
}

/// An entry of a folder on the other computer.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteEntry {
    /// Its name.
    pub name: String,
    /// Whether it is a folder (or a share).
    pub folder: bool,
    /// Its size, for a file.
    pub bytes: u64,
    /// When it was changed, as given: `2026-12-23T07:20:52-06:00`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub modified: String,
}

/// Which way files go.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    /// From the other computer to this server.
    #[default]
    Get,
    /// From this server to the other computer.
    Put,
}

/// What happens to a file that is there already.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Existing {
    /// It stays as it is.
    #[default]
    Skip,
    /// It is replaced by a newer one.
    Newer,
    /// It is replaced if it differs in size or time.
    Replace,
}

/// A transfer to start.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Transfer {
    /// The other computer.
    pub remote: Remote,
    /// The user's password there; for SSH this server's own key if `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
    /// Which way.
    pub direction: Direction,
    /// The folder there. For SMB it starts with the share.
    pub remote_path: String,
    /// The place here (`share/media`), and the folder in it.
    pub place: String,
    /// See `place`.
    #[serde(default)]
    pub path: String,
    /// The files and folders to copy, by name, in the folder they are in.
    #[serde(default)]
    pub names: Vec<String>,
    /// Everything in the folder instead, also what is added later.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub all: bool,
    /// What happens to those there already.
    #[serde(default)]
    pub existing: Existing,
}

/// Plain words for a tool's settings: no line breaks, nor what its
/// settings file gives a meaning.
fn plain(what: &str, s: &str, most: usize) -> Result<(), String> {
    let bad = |c: char| c.is_control() || "\"'`".contains(c);
    if s.len() > most || s.chars().any(bad) || s.trim() != s || s.starts_with('-') {
        return Err(format!("{s:?} cannot be used as {what}"));
    }
    Ok(())
}

impl Remote {
    /// Checks, and tidies, what the user gave.
    pub fn check(&mut self) -> Result<(), String> {
        self.host = self.host.trim().trim_matches(['[', ']']).to_string();
        self.user = self.user.trim().to_string();
        let host_ok = !self.host.is_empty()
            && self.host.len() <= 253
            && !self.host.starts_with('-')
            && self
                .host
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || ".-_:%".contains(c));
        if !host_ok {
            return Err(format!(
                "{:?} is not a computer's name or address",
                self.host
            ));
        }
        if self.port == Some(0) {
            return Err("ports go from 1 to 65535".into());
        }
        plain("a user name", &self.user, 128)?;
        plain("a domain", &self.domain, 128)?;
        if self.protocol.ssh() {
            if self.user.is_empty() {
                return Err("give the user to log in as".into());
            }
            // `user@host` is one word to scp.
            if self.user.contains(char::is_whitespace) || self.user.contains(['@', ':', '/']) {
                return Err(format!("{:?} is not a user name for SSH", self.user));
            }
        }
        if self.host_keys.len() > 10 || !self.host_keys.iter().all(|k| host_key(k).is_some()) {
            return Err("those are not SSH host keys".into());
        }
        Ok(())
    }

    fn port(&self) -> u16 {
        self.port.unwrap_or(match (self.protocol, self.tls) {
            (Protocol::Ftp, FtpTls::Implicit) => 990,
            (p, _) => p.port(),
        })
    }

    /// The computer as `known_hosts` names it.
    fn known_name(&self) -> String {
        match self.port() {
            22 => self.host.clone(),
            port => format!("[{}]:{port}", self.host),
        }
    }

    /// rclone's settings for it, as a remote named `r`. `password` is as
    /// rclone obscures it, and `dir` holds the files it needs.
    fn rclone(&self, password: Option<&str>, dir: &str) -> String {
        let mut lines = vec![
            "[r]".to_string(),
            format!("host = {}", self.host),
            format!("port = {}", self.port()),
        ];
        let mut set = |key: &str, value: &str| lines.push(format!("{key} = {value}"));
        match self.protocol {
            Protocol::Sftp | Protocol::Scp => {
                set("type", "sftp");
                set("user", &self.user);
                set("known_hosts_file", &format!("{dir}/known_hosts"));
                // No commands are run there, only files read and written.
                set("shell_type", "none");
                set("disable_hashcheck", "true");
                match password {
                    Some(p) => set("pass", p),
                    None => set("key_file", &format!("{dir}/key")),
                }
            }
            Protocol::Ftp => {
                set("type", "ftp");
                let guest = self.user.is_empty();
                set("user", if guest { "anonymous" } else { &self.user });
                if let Some(p) = password {
                    set("pass", p);
                }
                match self.tls {
                    FtpTls::Explicit => set("explicit_tls", "true"),
                    FtpTls::Implicit => set("tls", "true"),
                    FtpTls::None => {}
                }
                if self.any_certificate {
                    set("no_check_certificate", "true");
                }
            }
            Protocol::Smb => {
                set("type", "smb");
                let guest = self.user.is_empty();
                set("user", if guest { "guest" } else { &self.user });
                if let Some(p) = password {
                    set("pass", p);
                }
                if !self.domain.is_empty() {
                    set("domain", &self.domain);
                }
            }
        }
        lines.join("\n") + "\n"
    }
}

/// A host key's kind and its bytes: `ssh-ed25519 AAAA…`.
fn host_key(line: &str) -> Option<(&str, Vec<u8>)> {
    use base64::Engine;
    let (kind, blob) = line.split_once(' ')?;
    let known = [
        "ssh-ed25519",
        "ssh-rsa",
        "ecdsa-sha2-nistp256",
        "ecdsa-sha2-nistp384",
        "ecdsa-sha2-nistp521",
    ];
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(blob)
        .ok()?;
    // The key names its own kind too.
    let own = bytes.get(4..4 + kind.len())?;
    (known.contains(&kind) && own == kind.as_bytes()).then_some((kind, bytes))
}

/// `ED25519 SHA256:…`, as SSH shows a host key.
fn fingerprint(line: &str) -> Option<String> {
    use base64::Engine;
    let (kind, bytes) = host_key(line)?;
    let hash = ring::digest::digest(&ring::digest::SHA256, &bytes);
    let words = match kind {
        "ssh-ed25519" => "ED25519",
        "ssh-rsa" => "RSA",
        _ => "ECDSA",
    };
    let text = base64::engine::general_purpose::STANDARD_NO_PAD.encode(hash);
    Some(format!("{words} SHA256:{text}"))
}

/// The host keys in what `ssh-keyscan` prints, the best first.
fn scanned(text: &str) -> HostKeys {
    let mut keys: Vec<String> = text
        .lines()
        .filter(|l| !l.starts_with('#'))
        .filter_map(|l| l.split_once(' ').map(|(_, key)| key.trim().to_string()))
        .filter(|k| host_key(k).is_some())
        .collect();
    keys.sort_by_key(|k| (!k.contains("ed25519"), !k.contains("ecdsa"), k.clone()));
    keys.dedup();
    HostKeys {
        fingerprints: keys.iter().filter_map(|k| fingerprint(k)).collect(),
        keys,
    }
}

/// A name in rclone's filters, where some characters stand for others.
fn literal(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars() {
        if "\\*?[]{}".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// rclone's filters for `names` in a folder, each whole, and no other; or for
/// `all` of it, but for what Paritas keeps there itself: what was deleted, and
/// uploads not finished.
fn filters(names: &[String], all: bool) -> String {
    if all {
        return format!(
            "- /{}/**\n- .paritas-*\n- .paritas-*/**\n+ **\n",
            crate::exports::BIN
        );
    }
    let mut out = String::new();
    for n in names {
        let n = literal(n);
        out += &format!("+ /{n}\n+ /{n}/**\n");
    }
    out + "- **\n"
}

/// A word in the other computer's shell, which `scp` has read the path.
fn quoted(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

fn check_names(names: &[String]) -> Result<(), String> {
    if names.is_empty() || names.len() > MOST {
        return Err(format!("choose from 1 to {MOST} files or folders"));
    }
    for n in names {
        if n.is_empty()
            || n == "."
            || n == ".."
            || n.contains('/')
            || n.contains(|c: char| c.is_control())
        {
            return Err(format!("{n:?} cannot be copied by that name"));
        }
    }
    Ok(())
}

fn check_remote_path(path: &str) -> Result<(), String> {
    if path.len() > 4096 || path.chars().any(char::is_control) {
        return Err("that is not a path on the other computer".into());
    }
    Ok(())
}

/// What a line of rclone's log says.
#[derive(Debug, Default, PartialEq)]
struct Said {
    /// A file that was copied.
    copied: Option<String>,
    /// What went wrong.
    error: Option<String>,
    /// Bytes and files done, and in all.
    progress: Option<[u64; 4]>,
    /// The files it is copying.
    copying: Vec<String>,
}

fn said(line: &str) -> Said {
    let Ok(v) = serde_json::from_str::<Value>(line) else {
        // What ends it at once is not said as JSON, but after the time.
        let line = line.trim();
        let rest = line.split_once(' ').and_then(|(_, r)| r.split_once(' '));
        let words = rest.map_or(line, |(_, r)| r);
        let words: String = words
            .chars()
            .filter(|c| !c.is_control())
            .take(300)
            .collect();
        return Said {
            error: line.contains("Failed").then_some(words),
            ..Said::default()
        };
    };
    let msg = v["msg"].as_str().unwrap_or_default();
    let object = v["object"].as_str().map(str::to_string);
    let clean = |s: &str| -> String {
        let s: String = s.chars().filter(|c| !c.is_control()).take(300).collect();
        s.trim().to_string()
    };
    let mut out = Said::default();
    if msg.starts_with("Copied (") {
        out.copied = object;
    } else if matches!(v["level"].as_str(), Some("error" | "critical" | "fatal")) {
        // Said once more for each try: the file's own message is enough.
        out.error = Some(match &object {
            Some(o) => format!("{}: {}", clean(o), clean(msg)),
            None => clean(msg),
        });
    }
    let s = &v["stats"];
    if s.is_object() {
        let n = |k: &str| s[k].as_u64().unwrap_or(0);
        out.progress = Some([
            n("bytes"),
            n("totalBytes"),
            n("transfers"),
            n("totalTransfers"),
        ]);
        out.copying = s["transferring"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|t| t["name"].as_str().map(str::to_string))
            .collect();
    }
    out
}

const REFUSED: &str = "the user or password was refused";

/// What a tool says when it cannot connect, in plainer words.
fn plainer(why: &str) -> String {
    let has = |w: &str| why.contains(w);
    if has("knownhosts: key mismatch") || has("REMOTE HOST IDENTIFICATION HAS CHANGED") {
        return "the other computer's host key is not the one confirmed: if it was not set up anew, \
                something may be posing as it. Confirm the new key only if you know why"
            .into();
    }
    if has("unable to authenticate")
        || has("Permission denied")
        || has("530 ")
        || has("STATUS_LOGON_FAILURE")
        || has("attempted logon is invalid")
    {
        return REFUSED.into();
    }
    if has("no such host") || has("Could not resolve hostname") {
        return "there is no computer by that name".into();
    }
    if has("connection refused") || has("Connection refused") {
        return "it refuses connections on that port: is the service on there?".into();
    }
    if has("i/o timeout") || has("timed out") || has("no route to host") {
        return "it does not answer".into();
    }
    if has("x509") || has("certificate") {
        return format!(
            "its certificate cannot be trusted ({}): allow any certificate if you know the computer",
            why.trim()
        );
    }
    why.trim().to_string()
}

/// Transfers, for the server.
pub struct Transfers {
    /// Where the connections are; `None` where it is not managed.
    config: Option<PathBuf>,
    programs: Box<dyn Programs>,
    /// One change of the connections at a time.
    change: Mutex<()>,
    /// Those done on a schedule.
    pub plans: crate::plans::Plans,
    /// Set while the server stops: what is cut short then goes on later.
    ending: std::sync::atomic::AtomicBool,
    /// Who is told when one of those fails.
    pub notifier: std::sync::OnceLock<std::sync::Arc<crate::notify::Notifier>>,
}

impl Default for Transfers {
    /// Not managed: everything is refused.
    fn default() -> Transfers {
        Transfers::new(None)
    }
}

impl std::fmt::Debug for Transfers {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Transfers")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

/// The files a tool is given, removed when it is done with them. Only
/// files, and never a folder's contents: the folder here is mounted in it
/// while a transfer goes, and what is in that is the user's.
struct Given {
    dir: PathBuf,
    /// The same, as the system names it.
    name: String,
}

impl Drop for Given {
    fn drop(&mut self) {
        for e in std::fs::read_dir(&self.dir).into_iter().flatten().flatten() {
            if e.file_type().is_ok_and(|t| t.is_file()) {
                let _ = std::fs::remove_file(e.path());
            }
        }
        // Not while anything is left in it.
        let _ = std::fs::remove_dir(&self.dir);
    }
}

/// What every unit that speaks to another computer is kept to.
const SANDBOX: [&str; 17] = [
    "NoNewPrivileges=yes",
    "ProtectSystem=strict",
    "ProtectHome=yes",
    "PrivateTmp=yes",
    "PrivateDevices=yes",
    "ProtectKernelTunables=yes",
    "ProtectKernelModules=yes",
    "ProtectKernelLogs=yes",
    "ProtectControlGroups=yes",
    "ProtectClock=yes",
    "RestrictSUIDSGID=yes",
    "RestrictNamespaces=yes",
    "RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6",
    "LockPersonality=yes",
    "InaccessiblePaths=-/etc/paritas -/boot -/var/lib/paritas -/etc/shadow",
    "TemporaryFileSystem=/mnt /run/paritas",
    "Nice=10",
];

impl Transfers {
    /// Transfers with their connections in `config` (`None`: not managed).
    pub fn new(config: Option<PathBuf>) -> Transfers {
        Transfers::with_programs(config, crate::docker::system_programs())
    }

    /// The same, with the system reached by `programs`.
    pub fn with_programs(config: Option<PathBuf>, programs: Box<dyn Programs>) -> Transfers {
        Transfers {
            config,
            programs,
            change: Mutex::new(()),
            plans: crate::plans::Plans::default(),
            ending: std::sync::atomic::AtomicBool::new(false),
            notifier: std::sync::OnceLock::new(),
        }
    }

    /// The same, with transfers on a schedule, whose past is kept in `past`.
    pub fn with_plans(mut self, past: PathBuf) -> Transfers {
        let file = self.config.as_ref().map(|c| c.with_file_name(PLANS));
        self.plans = crate::plans::Plans::new(file, Some(past));
        self
    }

    /// Notes that the server stops, or that it started.
    pub fn set_ending(&self, ending: bool) {
        self.ending
            .store(ending, std::sync::atomic::Ordering::SeqCst);
    }

    fn connections(&self) -> Vec<Connection> {
        self.config
            .as_deref()
            .and_then(crate::record::load)
            .unwrap_or_default()
    }

    fn keep(&self, mut all: Vec<Connection>) -> Result<(), String> {
        let file = self.config.as_deref().ok_or(NOT_MANAGED)?;
        all.sort_by_key(|c| c.name.to_lowercase());
        let text = serde_json::to_vec_pretty(&all).expect("serialises");
        crate::record::save(file, &text).map_err(|e| format!("{}: {e}", file.display()))
    }

    fn key_file(&self) -> Option<PathBuf> {
        Some(self.config.as_ref()?.with_file_name(KEY))
    }

    /// What there is.
    pub fn info(&self) -> TransfersInfo {
        TransfersInfo {
            unavailable: self.config.is_none().then(|| NOT_MANAGED.to_string()),
            connections: self.connections(),
            key: self
                .key_file()
                .and_then(|k| std::fs::read_to_string(k.with_extension("pub")).ok())
                .map(|k| k.trim().to_string()),
            plans: self.plans.list(crate::plans::local_now()),
        }
    }

    /// Keeps a connection, in place of one by its name.
    pub fn save(&self, mut c: Connection) -> Result<String, String> {
        self.config.as_ref().ok_or(NOT_MANAGED)?;
        c.name = c.name.trim().to_string();
        if c.name.is_empty() || c.name.len() > 60 || c.name.chars().any(char::is_control) {
            return Err("give the connection a name of up to 60 characters".into());
        }
        c.remote.check()?;
        check_remote_path(&c.path)?;
        let _one = self.change.lock().unwrap();
        let mut all = self.connections();
        all.retain(|o| o.name != c.name);
        if all.len() >= MOST {
            return Err(format!("at most {MOST} connections are kept"));
        }
        let name = c.name.clone();
        all.push(c);
        self.keep(all)?;
        Ok(format!("the connection {name} is kept, without a password"))
    }

    /// Forgets a connection.
    pub fn forget(&self, name: &str) -> Result<String, String> {
        self.config.as_ref().ok_or(NOT_MANAGED)?;
        let _one = self.change.lock().unwrap();
        let mut all = self.connections();
        let before = all.len();
        all.retain(|c| c.name != name);
        if all.len() == before {
            return Err(format!("there is no connection {name}"));
        }
        self.keep(all)?;
        Ok(format!("the connection {name} is forgotten"))
    }

    /// Makes this server an SSH key of its own, unless it has one.
    pub fn make_key(&self) -> Result<String, String> {
        let file = self.key_file().ok_or(NOT_MANAGED)?;
        let _one = self.change.lock().unwrap();
        if !file.is_file() {
            // Made in memory and written as one file each, as the stick's
            // others are.
            let given = self.given("key")?;
            let made = format!("{}/key", given.name);
            self.programs.run(
                "ssh-keygen",
                &[
                    "-q", "-t", "ed25519", "-N", "", "-C", "paritas", "-f", &made,
                ],
            )?;
            for (from, to) in [
                (given.dir.join("key"), file.clone()),
                (given.dir.join("key.pub"), file.with_extension("pub")),
            ] {
                let bytes = std::fs::read(&from).map_err(|e| format!("the key: {e}"))?;
                crate::record::save(&to, &bytes).map_err(|e| format!("{}: {e}", to.display()))?;
            }
        }
        Ok("this server has an SSH key: add its public half to the other computer".into())
    }

    /// A folder of its own for what a tool needs.
    fn given(&self, what: &str) -> Result<Given, String> {
        let mut id = [0u8; 6];
        getrandom::fill(&mut id).map_err(|e| format!("no randomness: {e}"))?;
        let id: String = id.iter().map(|b| format!("{b:02x}")).collect();
        let name = format!("{RUN}/transfer-{what}-{id}");
        let dir = self.programs.host(Path::new(&name));
        std::fs::create_dir_all(&dir).map_err(|e| format!("{name}: {e}"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
        }
        Ok(Given { dir, name })
    }

    /// Asks a computer for its host keys.
    pub fn identify(&self, host: &str, port: Option<u16>) -> Result<HostKeys, String> {
        self.config.as_ref().ok_or(NOT_MANAGED)?;
        let mut r = Remote {
            host: host.into(),
            port,
            user: "x".into(),
            ..Remote::default()
        };
        r.check()?;
        let port = r.port().to_string();
        let mut args: Vec<String> = ["--pipe", "--wait", "--collect", "--quiet"]
            .map(String::from)
            .to_vec();
        args.extend(SANDBOX.iter().map(|p| format!("--property={p}")));
        args.push("--property=DynamicUser=yes".into());
        args.extend(
            [
                "--",
                "/usr/bin/ssh-keyscan",
                "-T",
                "10",
                "-p",
                &port,
                &r.host,
            ]
            .map(String::from),
        );
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        // It ends well only if it found all kinds.
        let text = self.programs.run("systemd-run", &args).unwrap_or_default();
        let found = scanned(&text);
        if found.keys.is_empty() {
            return Err(format!(
                "{} does not answer on port {port} as an SSH server",
                r.host
            ));
        }
        Ok(found)
    }

    /// Has rclone installed, which nothing else needs.
    fn need_rclone(&self, packages: &Packages) -> Result<(), String> {
        let there = packages.info().packages;
        if !there.iter().any(|p| p.package.name == PACKAGE && p.active) {
            packages.install(PACKAGE)?;
        }
        Ok(())
    }

    /// Puts what is needed to log in to `remote` in a folder of its own.
    fn prepare(&self, remote: &Remote, password: Option<&str>) -> Result<Given, String> {
        let password = password.filter(|p| !p.is_empty());
        if password.is_some_and(|p| p.len() > 1000 || p.contains(['\n', '\r', '\0'])) {
            return Err("that password cannot be used".into());
        }
        let given = self.given("job")?;
        let put = |name: &str, bytes: &[u8]| {
            let file = given.dir.join(name);
            crate::record::save(&file, bytes)
                .map_err(|e| format!("{name}: {e}"))
                .map(|()| {
                    let _ = std::fs::remove_file(crate::record::tmp_of(&file));
                })
        };
        if remote.protocol.ssh() {
            if remote.host_keys.is_empty() {
                return Err("confirm the other computer's host key first".into());
            }
            let known: String = remote
                .host_keys
                .iter()
                .map(|k| format!("{} {k}\n", remote.known_name()))
                .collect();
            put("known_hosts", known.as_bytes())?;
            if password.is_none() {
                let key = self
                    .key_file()
                    .and_then(|k| std::fs::read(k).ok())
                    .ok_or("give a password, or make this server a key")?;
                put("key", &key)?;
            }
        }
        if remote.protocol == Protocol::Scp {
            if let Some(p) = password {
                put("password", format!("{p}\n").as_bytes())?;
            }
        } else {
            // FTP wants one from guests too, any.
            let guest = remote.protocol == Protocol::Ftp;
            let password = password.or(guest.then_some("anonymous"));
            let obscured = match password {
                Some(p) => {
                    let out = self.programs.feed("rclone", &["obscure", "-"], p)?;
                    Some(out.trim().to_string())
                }
                None => None,
            };
            let text = remote.rclone(obscured.as_deref(), &given.name);
            put("rclone.conf", text.as_bytes())?;
        }
        Ok(given)
    }

    /// The entries of folder `path` on `remote`, folders first.
    pub fn list(
        &self,
        packages: &Packages,
        mut remote: Remote,
        password: Option<&str>,
        path: &str,
    ) -> Result<Vec<RemoteEntry>, String> {
        self.config.as_ref().ok_or(NOT_MANAGED)?;
        remote.check()?;
        check_remote_path(path)?;
        if remote.protocol == Protocol::Scp {
            return Err("SCP cannot list folders: give the path".into());
        }
        self.need_rclone(packages)?;
        let given = self.prepare(&remote, password)?;
        let mut args: Vec<String> = ["--pipe", "--wait", "--collect", "--quiet"]
            .map(String::from)
            .to_vec();
        args.extend(SANDBOX.iter().map(|p| format!("--property={p}")));
        args.push(format!("--property=BindReadOnlyPaths={}", given.name));
        // Root, to read its files, and nothing root can do.
        args.push("--property=CapabilityBoundingSet=".into());
        args.push("--property=RuntimeMaxSec=60".into());
        let config = format!("--config={}/rclone.conf", given.name);
        args.extend(
            [
                "--",
                "/usr/bin/rclone",
                &config,
                "lsjson",
                &format!("r:{path}"),
                "--no-mimetype",
                "--contimeout=10s",
                "--timeout=20s",
                "--retries=1",
                "--low-level-retries=1",
            ]
            .map(String::from),
        );
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let text = self
            .programs
            .run("systemd-run", &args)
            .map_err(|e| match plainer(&e) {
                e if e == REFUSED && remote.user.is_empty() => {
                    "it lets no guests in: give a user and a password".into()
                }
                e => e,
            })?;
        let all: Vec<Value> =
            serde_json::from_str(&text).map_err(|_| "its answer was not understood".to_string())?;
        let mut entries: Vec<RemoteEntry> = all
            .iter()
            .filter_map(|e| {
                Some(RemoteEntry {
                    name: e["Name"].as_str()?.to_string(),
                    folder: e["IsDir"] == true,
                    bytes: e["Size"].as_u64().unwrap_or(0),
                    modified: e["ModTime"].as_str().unwrap_or_default().to_string(),
                })
            })
            // SMB's shares that are for its own use.
            .filter(|e| {
                let top = path.trim_matches('/').is_empty();
                !(remote.protocol == Protocol::Smb && top && e.name.ends_with('$'))
            })
            .filter(|e| !e.name.chars().any(char::is_control))
            .collect();
        entries.sort_by_key(|e| (!e.folder, e.name.to_lowercase()));
        entries.truncate(MOST_ENTRIES);
        Ok(entries)
    }
}

impl Transfer {
    /// Checks what can be without the system.
    pub fn check(&mut self) -> Result<(), String> {
        self.remote.check()?;
        if self.all {
            self.names.clear();
            if self.remote.protocol == Protocol::Scp {
                return Err(
                    "SCP cannot copy all that is in a folder: choose what, or use SFTP".into(),
                );
            }
        } else {
            check_names(&self.names)?;
        }
        check_remote_path(&self.remote_path)?;
        if self.remote.protocol == Protocol::Scp && self.existing != Existing::Replace {
            return Err("SCP replaces files that are there: it cannot leave them".into());
        }
        if self.remote.protocol == Protocol::Smb && self.remote_path.trim_matches('/').is_empty() {
            return Err("choose a share on the other computer first".into());
        }
        Ok(())
    }

    /// What it does, in words.
    fn words(&self, here: &str) -> String {
        let what = match &self.names[..] {
            [] => "everything".to_string(),
            [one] => one.clone(),
            all => format!("{} items", all.len()),
        };
        match self.direction {
            Direction::Get => format!("Copying {what} from {} to {here}", self.remote.host),
            Direction::Put => format!("Copying {what} from {here} to {}", self.remote.host),
        }
    }

    /// The tool and its arguments. `given` is the folder with what it
    /// needs, where the folder here is `here`.
    fn command(&self, given: &str, password: bool) -> Vec<String> {
        let here = format!("{given}/here");
        if self.remote.protocol == Protocol::Scp {
            return self.scp(given, &here, password);
        }
        let there = format!("r:{}", self.remote_path);
        let (from, to) = match self.direction {
            Direction::Get => (there, here),
            Direction::Put => (here, there),
        };
        let mut args: Vec<String> = [
            "/usr/bin/rclone",
            &format!("--config={given}/rclone.conf"),
            "copy",
            &from,
            &to,
            &format!("--filter-from={given}/filters"),
            "--use-json-log",
            "-v",
            "--stats=1s",
            "--stats-log-level=NOTICE",
            "--contimeout=15s",
            "--timeout=1m",
            "--retries=2",
            "--low-level-retries=5",
        ]
        .map(String::from)
        .to_vec();
        match self.existing {
            Existing::Skip => args.push("--ignore-existing".into()),
            Existing::Newer => args.push("--update".into()),
            Existing::Replace => {}
        }
        args
    }

    fn scp(&self, given: &str, here: &str, password: bool) -> Vec<String> {
        let r = &self.remote;
        let mut args: Vec<String> = [
            "/usr/bin/scp",
            // The older protocol, which is what was asked for.
            "-O",
            "-r",
            "-p",
            "-q",
            "-P",
            &r.port().to_string(),
            "-o",
            &format!("UserKnownHostsFile={given}/known_hosts"),
            "-o",
            "GlobalKnownHostsFile=/dev/null",
            "-o",
            "StrictHostKeyChecking=yes",
            "-o",
            "ConnectTimeout=15",
            "-o",
            "ServerAliveInterval=15",
            "-o",
            "NumberOfPasswordPrompts=1",
        ]
        .map(String::from)
        .to_vec();
        if password {
            args.extend(["-o", "PubkeyAuthentication=no"].map(String::from));
        } else {
            args.extend(
                [
                    "-i",
                    &format!("{given}/key"),
                    "-o",
                    "IdentitiesOnly=yes",
                    "-o",
                    "BatchMode=yes",
                ]
                .map(String::from),
            );
        }
        args.push("--".into());
        let host = if r.host.contains(':') {
            format!("[{}]", r.host)
        } else {
            r.host.clone()
        };
        let there = |name: &str| {
            let folder = match self.remote_path.as_str() {
                "" => String::new(),
                p if p.ends_with('/') => p.to_string(),
                p => format!("{p}/"),
            };
            let path = format!("{folder}{name}");
            // Not an option to the scp there.
            let path = if path.starts_with('-') {
                format!("./{path}")
            } else {
                path
            };
            format!("{}@{host}:{}", r.user, quoted(&path))
        };
        match self.direction {
            Direction::Get => {
                args.extend(self.names.iter().map(|n| there(n)));
                args.push(format!("{here}/"));
            }
            Direction::Put => {
                args.extend(self.names.iter().map(|n| format!("{here}/{n}")));
                args.push(there(if self.remote_path.is_empty() { "." } else { "" }));
            }
        }
        args
    }
}

#[cfg(target_os = "linux")]
pub use sys::answer;

#[cfg(target_os = "linux")]
mod sys {
    use super::*;
    use crate::files::{FileJobs, JobState, OpKind};
    use std::io::{BufRead, BufReader};
    use std::os::fd::{AsFd, OwnedFd};
    use std::process::Stdio;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    /// What is done once a transfer has ended: how, what is said of it, and
    /// the bytes copied.
    type Then = Box<dyn FnOnce(JobState, &str, u64) + Send>;

    /// Answers a request about transfers, or gives it back.
    pub fn answer(
        transfers: &Arc<Transfers>,
        packages: &Packages,
        jobs: &Arc<FileJobs>,
        mount_root: Option<&Path>,
        req: crate::control::Request,
    ) -> Result<crate::control::Response, Box<crate::control::Request>> {
        use crate::control::{Request, Response};
        let done = |r: Result<String, String>| match r {
            Ok(m) => Response::Done(m),
            Err(e) => Response::Error(e),
        };
        Ok(match req {
            Request::Transfers => Response::Transfers(transfers.info()),
            Request::SaveConnection { connection } => done(transfers.save(connection)),
            Request::ForgetConnection { name } => done(transfers.forget(&name)),
            Request::MakeTransferKey => done(transfers.make_key()),
            Request::IdentifyHost { host, port } => match transfers.identify(&host, port) {
                Ok(k) => Response::HostKeys(k),
                Err(e) => Response::Error(e),
            },
            Request::ListRemote {
                remote,
                password,
                path,
            } => match transfers.list(packages, remote, password.as_deref(), &path) {
                Ok(l) => Response::RemoteFiles(l),
                Err(e) => Response::Error(e),
            },
            Request::StartTransfer { transfer } => done(match mount_root {
                Some(root) => transfers.start(packages, jobs, root, transfer),
                None => Err("this server mounts no disks (started with --no-mount)".into()),
            }),
            Request::SavePlan { plan } => {
                done(transfers.plans.save(plan, crate::plans::local_now()))
            }
            Request::ForgetPlan { name } => done(transfers.plans.forget(&name)),
            Request::RunPlan { name } => done(match mount_root {
                Some(root) => transfers.plans.get(&name).and_then(|plan| {
                    transfers.run_plan(packages, jobs, root, plan)?;
                    Ok(format!("{name} started"))
                }),
                None => Err("this server mounts no disks (started with --no-mount)".into()),
            }),
            other => return Err(Box::new(other)),
        })
    }

    /// Removes the backup of the settings, and the folder it was in: only
    /// this one file, whatever else may be there.
    fn clear_settings(given: &Given, name: &str) {
        let here = given.dir.join("here");
        let _ = std::fs::remove_file(here.join(name));
        let _ = std::fs::remove_dir(here);
    }

    impl Transfers {
        /// Starts a transfer in the background: says what, with its job.
        pub fn start(
            self: &Arc<Self>,
            packages: &Packages,
            jobs: &Arc<FileJobs>,
            mount_root: &Path,
            t: Transfer,
        ) -> Result<String, String> {
            self.start_then(packages, jobs, mount_root, t, false, Box::new(|_, _, _| {}))
        }

        /// Does a transfer of the schedule now, and keeps how it went; it is
        /// told of if it fails.
        pub fn run_plan(
            self: &Arc<Self>,
            packages: &Packages,
            jobs: &Arc<FileJobs>,
            mount_root: &Path,
            plan: crate::plans::Plan,
        ) -> Result<(), String> {
            use crate::plans::{Ended, Run, What, local_now, settings_file};
            let name = plan.name.clone();
            if !self.plans.begin(&name) {
                return Err(format!("{name} is under way already"));
            }
            let (started, began) = (crate::notify::now(), local_now());
            let settings = plan.what == What::Settings;
            let mut t = plan.transfer;
            if settings {
                t.names = vec![settings_file(local_now().day)];
            }
            let me = Arc::clone(self);
            let ended = move |state: JobState, message: &str, bytes: u64| {
                let run = Run {
                    started,
                    ended: crate::notify::now(),
                    result: match state {
                        JobState::Done => Ended::Done,
                        JobState::Cancelled if me.ending.load(Ordering::SeqCst) => Ended::CutShort,
                        JobState::Cancelled => Ended::Cancelled,
                        _ => Ended::Failed,
                    },
                    message: message.to_string(),
                    bytes,
                };
                let told = me.plans.end(&name, run, began);
                if let Some((bad, subject, body)) = told
                    && let Some(notifier) = me.notifier.get()
                {
                    let level = if bad {
                        crate::notify::Level::Warning
                    } else {
                        crate::notify::Level::Info
                    };
                    notifier.notify(level, subject, body);
                }
            };
            let ended = Arc::new(ended);
            let then = Arc::clone(&ended);
            self.start_then(
                packages,
                jobs,
                mount_root,
                t,
                settings,
                Box::new(move |state, message, bytes| then(state, message, bytes)),
            )
            .map(drop)
            .inspect_err(|e| ended(JobState::Failed, e, 0))
        }

        /// Does the transfers of the schedule whose time has come. Those that
        /// cannot start are noted as failed.
        pub fn do_due(
            self: &Arc<Self>,
            packages: &Packages,
            jobs: &Arc<FileJobs>,
            mount_root: &Path,
        ) {
            for plan in self.plans.due(crate::plans::local_now()) {
                let name = plan.name.clone();
                eprintln!("paritasd: the scheduled transfer {name} starts");
                if let Err(e) = self.run_plan(packages, jobs, mount_root, plan) {
                    eprintln!("paritasd: the scheduled transfer {name}: {e}");
                }
            }
        }

        /// Puts a backup of this server's settings in the folder `here` of
        /// `given`, named `name`: the folder.
        fn put_settings(&self, given: &Given, name: &str) -> Result<OwnedFd, String> {
            let stick = crate::stick::in_system(Path::new(crate::system::STICK));
            // The other computer may be the one with the copies that this key
            // opens.
            let without = [crate::mirror_backup::sending::KEY_FILE];
            let tar = crate::stick::archive_without(&stick, "config", &without)
                .map_err(|e| format!("this server's settings: {e}"))?;
            let here = given.dir.join("here");
            std::fs::create_dir(&here).map_err(|e| format!("{}: {e}", here.display()))?;
            std::fs::write(here.join(name), tar).map_err(|e| format!("{name}: {e}"))?;
            Ok(std::fs::File::open(&here)
                .map_err(|e| format!("{}: {e}", here.display()))?
                .into())
        }

        /// [`start`](Self::start), of this server's settings if `settings`,
        /// with what is done once it has ended: how, what is said of it, and
        /// the bytes copied.
        fn start_then(
            self: &Arc<Self>,
            packages: &Packages,
            jobs: &Arc<FileJobs>,
            mount_root: &Path,
            mut t: Transfer,
            settings: bool,
            then: Then,
        ) -> Result<String, String> {
            self.config.as_ref().ok_or(NOT_MANAGED)?;
            t.check()?;
            let folder = match settings {
                true => None,
                false => Some(crate::files::folder(mount_root, &t.place, &t.path)?),
            };
            if t.remote.protocol != Protocol::Scp {
                self.need_rclone(packages)?;
            }
            let password = t.password.take().filter(|p| !p.is_empty());
            let given = self.prepare(&t.remote, password.as_deref())?;
            crate::record::save(
                &given.dir.join("filters"),
                filters(&t.names, t.all).as_bytes(),
            )
            .map_err(|e| format!("filters: {e}"))?;
            let (fd, what) = match folder {
                Some((path, label, fd)) => {
                    self.bind(&given, &path, &fd)?;
                    (fd, t.words(&label))
                }
                None => {
                    let made = self.put_settings(&given, &t.names[0]);
                    let what = format!("Copying this server's settings to {}", t.remote.host);
                    match made {
                        Ok(fd) => (fd, what),
                        Err(e) => {
                            clear_settings(&given, &t.names[0]);
                            return Err(e);
                        }
                    }
                }
            };
            let (id, stop) = jobs.start(OpKind::Transfer, what.clone());
            let (me, jobs2) = (Arc::clone(self), Arc::clone(jobs));
            let secret = password.is_some();
            std::thread::Builder::new()
                .name("paritas-transfer".into())
                .spawn(move || {
                    let (state, message) = me.go(&t, &given, &fd, secret, &jobs2, id, &stop);
                    if settings {
                        clear_settings(&given, &t.names[0]);
                    } else {
                        me.unbind(&given);
                    }
                    drop(given);
                    let bytes = jobs2
                        .list()
                        .iter()
                        .find(|j| j.id == id)
                        .map_or(0, |j| j.bytes_done);
                    then(state, &message, bytes);
                    jobs2.end(id, state, message);
                })
                .map_err(|e| format!("cannot start the job: {e}"))?;
            Ok(format!("{what} (job {id})"))
        }

        /// At the server's start: ends what an earlier one left behind.
        pub fn tidy(&self) {
            if self.config.is_none() {
                return;
            }
            let run = self.programs.host(Path::new(RUN));
            let left: Vec<String> = std::fs::read_dir(run)
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|n| n.starts_with("transfer-"))
                .collect();
            if left.is_empty() {
                return;
            }
            let _ = self
                .programs
                .run("systemctl", &["stop", "paritas-transfer-*.service"]);
            for n in left {
                let name = format!("{RUN}/{n}");
                let given = Given {
                    dir: self.programs.host(Path::new(&name)),
                    name,
                };
                if given.dir.join("here").is_dir() {
                    self.unbind(&given);
                }
            }
        }

        /// Mounts the folder here beside what the tool needs, by a name
        /// without surprises. A share's user could have put a link in the
        /// folder's place since it was opened: it must be the one opened.
        fn bind(&self, given: &Given, path: &Path, fd: &OwnedFd) -> Result<(), String> {
            let at = format!("{}/here", given.name);
            let run = |program: &str, args: &[&str]| self.programs.run(program, args);
            std::fs::create_dir(given.dir.join("here")).map_err(|e| format!("{at}: {e}"))?;
            run("mount", &["--bind", "--", &path.display().to_string(), &at])?;
            let same = {
                use std::os::unix::fs::MetadataExt;
                let there = std::fs::metadata(crate::stick::in_system(Path::new(&at)));
                let opened = std::fs::File::from(fd.try_clone().map_err(|e| e.to_string())?);
                match (there, opened.metadata()) {
                    (Ok(a), Ok(b)) => (a.dev(), a.ino()) == (b.dev(), b.ino()),
                    _ => false,
                }
            };
            if !same {
                self.unbind(given);
                return Err(format!("{}: not a folder of its own", path.display()));
            }
            Ok(())
        }

        fn unbind(&self, given: &Given) {
            let at = format!("{}/here", given.name);
            for _ in 0..20 {
                if self.programs.run("umount", &[&at]).is_ok() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(250));
            }
            // Never what is in the folder: only the empty place it was
            // mounted on, or nothing if it still is.
            let _ = std::fs::remove_dir(given.dir.join("here"));
        }

        /// Runs the tool to its end: how the job ended, and what to say.
        #[allow(clippy::too_many_arguments)]
        fn go(
            &self,
            t: &Transfer,
            given: &Given,
            fd: &OwnedFd,
            secret: bool,
            jobs: &FileJobs,
            id: u64,
            stop: &AtomicBool,
        ) -> (JobState, String) {
            let unit = format!("paritas-transfer-{id}.service");
            let mut args: Vec<String> = ["--pipe", "--wait", "--collect", "--quiet"]
                .map(String::from)
                .to_vec();
            args.push(format!("--unit={unit}"));
            args.push(format!("--description=Paritas: file transfer {id}"));
            args.extend(SANDBOX.iter().map(|p| format!("--property={p}")));
            args.push(format!("--property=BindReadOnlyPaths={}", given.name));
            let here = format!("{}/here", given.name);
            args.push(match t.direction {
                Direction::Get => format!("--property=BindPaths={here}"),
                Direction::Put => format!("--property=BindReadOnlyPaths={here}"),
            });
            // Reads and writes files whoever owns them, and keeps times.
            args.push("--property=CapabilityBoundingSet=CAP_DAC_OVERRIDE CAP_FOWNER".into());
            if t.remote.protocol == Protocol::Scp && secret {
                args.push(format!("--setenv=SSH_ASKPASS={ASKPASS}"));
                args.push("--setenv=SSH_ASKPASS_REQUIRE=force".into());
                args.push(format!("--setenv=PARITAS_PASSWORD={}/password", given.name));
            }
            args.push("--".into());
            args.extend(t.command(&given.name, secret));
            let os: Vec<&std::ffi::OsStr> = args.iter().map(std::ffi::OsStr::new).collect();
            let child = crate::fs::host_command("systemd-run").and_then(|mut c| {
                c.args(&os)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::piped())
                    .spawn()
                    .map_err(|e| format!("cannot run systemd-run: {e}"))
            });
            let mut child = match child {
                Ok(c) => c,
                Err(e) => return (JobState::Failed, e),
            };
            let told = child.stderr.take().expect("piped");
            let scp = t.remote.protocol == Protocol::Scp;
            let ended = AtomicBool::new(false);
            let mut copied = 0u64;
            let mut errors: Vec<String> = Vec::new();
            let mut copying: Vec<String> = Vec::new();
            std::thread::scope(|s| {
                s.spawn(|| {
                    let mut asked = false;
                    while !ended.load(Ordering::SeqCst) {
                        if stop.load(Ordering::SeqCst) && !asked {
                            asked = true;
                            let _ = self.programs.run("systemctl", &["stop", &unit]);
                        }
                        if scp {
                            // It says nothing of how far it is: what it has
                            // read and written does.
                            if let Some(n) = self.moved(&unit, t.direction) {
                                jobs.update(id, |j| j.bytes_done = n);
                            }
                        }
                        std::thread::sleep(Duration::from_millis(500));
                    }
                });
                for line in BufReader::new(told).lines().map_while(Result::ok) {
                    if scp {
                        if !line.trim().is_empty() && errors.len() < 20 {
                            errors
                                .push(line.chars().filter(|c| !c.is_control()).take(300).collect());
                        }
                        continue;
                    }
                    let said = said(&line);
                    if let Some(name) = said.copied {
                        copied += 1;
                        copying.retain(|c| *c != name);
                        if t.direction == Direction::Get {
                            crate::files::fit_copied(fd.as_fd(), Path::new(&name));
                        }
                    }
                    if let Some(e) = said.error
                        && errors.len() < 20
                    {
                        errors.push(e);
                    }
                    if let Some([bytes, all, files, all_files]) = said.progress {
                        copying = said.copying;
                        jobs.update(id, |j| {
                            (j.bytes_done, j.bytes_total) = (bytes, all);
                            (j.items_done, j.items_total) = (files, all_files);
                        });
                    }
                }
                ended.store(true, Ordering::SeqCst);
            });
            let ok = child.wait().is_ok_and(|s| s.success());
            if scp && t.direction == Direction::Get {
                for n in &t.names {
                    crate::files::fit_tree(fd.as_fd(), Path::new(n));
                }
            }
            if stop.load(Ordering::SeqCst) || !ok {
                // A file cut short looks like a whole one: it goes.
                if t.direction == Direction::Get {
                    for c in &copying {
                        crate::files::remove_part(fd.as_fd(), Path::new(c));
                    }
                }
            }
            let files = match copied {
                1 => "1 file".to_string(),
                n => format!("{n} files"),
            };
            if stop.load(Ordering::SeqCst) {
                let more = if scp || t.direction == Direction::Put {
                    ", and the file being copied is cut short there"
                } else {
                    ""
                };
                let what = if scp { "cancelled" } else { "cancelled after" };
                let files = if scp { "" } else { &files };
                return (
                    JobState::Cancelled,
                    format!("{what} {files}{more}").replace("  ", " "),
                );
            }
            if ok {
                return (
                    JobState::Done,
                    if scp {
                        "copied".into()
                    } else if copied == 0 {
                        "nothing to copy: all of it is there already".into()
                    } else {
                        format!("{files} copied")
                    },
                );
            }
            errors.dedup();
            let why = errors
                .iter()
                .map(|e| plainer(e))
                .find(|e| !e.starts_with("Attempt "))
                .unwrap_or_else(|| "it ended with an error".into());
            (
                JobState::Failed,
                if copied > 0 {
                    format!("{why} ({files} copied before)")
                } else {
                    why
                },
            )
        }

        /// Bytes the unit's program has read (going there) or written.
        fn moved(&self, unit: &str, direction: Direction) -> Option<u64> {
            let args = ["show", "--property=MainPID", "--value", unit];
            let pid = self.programs.run("systemctl", &args).ok()?;
            let io = std::fs::read_to_string(format!("/proc/{}/io", pid.trim())).ok()?;
            let key = match direction {
                Direction::Get => "wchar:",
                Direction::Put => "rchar:",
            };
            io.lines()
                .find_map(|l| l.strip_prefix(key))
                .and_then(|n| n.trim().parse().ok())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whatever goes wrong with unmounting, nothing in the folder goes.
    #[test]
    fn clean_up_spares_the_folder() {
        let dir = std::env::temp_dir().join(format!("paritas-given-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("here/photos")).unwrap();
        std::fs::write(dir.join("here/photos/a.jpg"), "precious").unwrap();
        std::fs::write(dir.join("password"), "x").unwrap();
        drop(Given {
            dir: dir.clone(),
            name: "x".into(),
        });
        assert!(!dir.join("password").exists());
        assert!(dir.join("here/photos/a.jpg").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    const ED: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIGg4cXk2bmV3a2V5Zm9ydGVzdGluZ3BhcmkK";

    fn remote(protocol: Protocol) -> Remote {
        Remote {
            protocol,
            host: "nas.example".into(),
            user: "me".into(),
            host_keys: if protocol.ssh() {
                vec![ED.into()]
            } else {
                Vec::new()
            },
            ..Remote::default()
        }
    }

    #[test]
    fn what_is_refused() {
        assert_eq!(remote(Protocol::Sftp).check(), Ok(()));
        let with = |f: &dyn Fn(&mut Remote)| {
            let mut r = remote(Protocol::Sftp);
            f(&mut r);
            r.check()
        };
        for host in ["", "-oProxyCommand=x", "a b", "a;b", "a\nb", "a/b", "a@b"] {
            assert!(with(&|r| r.host = host.into()).is_err(), "{host:?}");
        }
        for host in ["192.0.2.7", "2001:db8::7", "[2001:db8::7]", "nas.example"] {
            assert!(with(&|r| r.host = host.into()).is_ok(), "{host}");
        }
        for user in ["", "a\nkey_file = /etc/shadow", "a b", "a@b", "-x", "a\"b"] {
            assert!(with(&|r| r.user = user.into()).is_err(), "{user:?}");
        }
        assert!(with(&|r| r.port = Some(0)).is_err());
        assert!(with(&|r| r.host_keys = vec!["ssh-ed25519 AAAA\nx".into()]).is_err());
        assert!(with(&|r| r.host_keys = vec![ED.replace("ed25519", "rsa")]).is_err());
        let mut guest = remote(Protocol::Smb);
        guest.user.clear();
        assert_eq!(guest.check(), Ok(()));

        for names in [
            vec![],
            vec!["..".to_string()],
            vec!["a/b".into()],
            vec!["a\nb".into()],
        ] {
            assert!(check_names(&names).is_err(), "{names:?}");
        }
        assert!(check_names(&["a b [1]*.txt".into()]).is_ok());
        let mut t = Transfer {
            remote: remote(Protocol::Scp),
            names: vec!["x".into()],
            ..Transfer::default()
        };
        assert!(t.check().unwrap_err().contains("SCP replaces"));
        t.existing = Existing::Replace;
        assert!(t.check().is_ok());
        t.remote = remote(Protocol::Smb);
        assert!(t.check().unwrap_err().contains("share"));
    }

    #[test]
    fn settings_for_each() {
        let sftp = remote(Protocol::Sftp).rclone(None, "/run/x");
        assert!(sftp.contains("type = sftp\n") && sftp.contains("key_file = /run/x/key\n"));
        assert!(sftp.contains("known_hosts_file = /run/x/known_hosts\n") && !sftp.contains("pass"));
        let mut ftp = remote(Protocol::Ftp);
        let text = ftp.rclone(Some("obscured"), "/run/x");
        assert!(text.contains("explicit_tls = true\n") && text.contains("pass = obscured\n"));
        assert!(text.contains("port = 21\n") && !text.contains("no_check"));
        (ftp.tls, ftp.any_certificate) = (FtpTls::Implicit, true);
        ftp.user.clear();
        let text = ftp.rclone(None, "/run/x");
        assert!(text.contains("port = 990\n") && text.contains("user = anonymous\n"));
        assert!(text.contains("\ntls = true\n") && text.contains("no_check_certificate = true\n"));
        let mut smb = remote(Protocol::Smb);
        smb.domain = "HOME".into();
        assert!(smb.rclone(None, "/run/x").contains("domain = HOME\n"));
        let mut r = remote(Protocol::Sftp);
        assert_eq!(r.known_name(), "nas.example");
        r.port = Some(2222);
        assert_eq!(r.known_name(), "[nas.example]:2222");
    }

    #[test]
    fn what_ends_it_at_once() {
        let line = "2026/12/24 11:28:02 Failed to create file system for \"r:/x\": NewFs: couldn't \
                    connect SSH: dial tcp 127.0.0.1:2222: connect: connection refused";
        let e = said(line).error.unwrap();
        assert!(e.starts_with("Failed to create"), "{e}");
        assert!(plainer(&e).contains("refuses connections"));
        assert_eq!(said("not JSON, and nothing wrong"), Said::default());
    }

    #[test]
    fn commands() {
        let mut t = Transfer {
            remote: remote(Protocol::Sftp),
            direction: Direction::Get,
            remote_path: "/data/new".into(),
            names: vec!["a [1].mkv".into(), "it's".into()],
            existing: Existing::Skip,
            ..Transfer::default()
        };
        let line = t.command("/run/x", true).join(" ");
        assert!(line.contains("copy r:/data/new /run/x/here --filter-from=/run/x/filters"));
        assert!(line.contains("--ignore-existing"), "{line}");
        t.direction = Direction::Put;
        t.existing = Existing::Newer;
        let line = t.command("/run/x", true).join(" ");
        assert!(line.contains("copy /run/x/here r:/data/new ") && line.contains("--update"));
        assert_eq!(
            filters(&t.names, false),
            "+ /a \\[1\\].mkv\n+ /a \\[1\\].mkv/**\n+ /it's\n+ /it's/**\n- **\n"
        );

        t.remote = remote(Protocol::Scp);
        t.remote.host = "2001:db8::7".into();
        let args = t.command("/run/x", false);
        assert_eq!(args.last().unwrap(), "me@[2001:db8::7]:'/data/new/'");
        assert!(args.contains(&"/run/x/here/a [1].mkv".to_string()));
        assert!(args.contains(&"BatchMode=yes".to_string()));
        t.direction = Direction::Get;
        t.remote_path = String::new();
        t.names = vec!["it's".into(), "-rf".into()];
        let args = t.command("/run/x", true);
        let n = args.len();
        assert_eq!(args[n - 3], "me@[2001:db8::7]:'it'\\''s'");
        assert_eq!(args[n - 2], "me@[2001:db8::7]:'./-rf'");
        assert_eq!(args[n - 1], "/run/x/here/");
        assert!(args.contains(&"PubkeyAuthentication=no".to_string()));
    }

    #[test]
    fn what_rclone_says() {
        let s = said(r#"{"level":"info","msg":"Copied (new)","object":"sub/a b.txt"}"#);
        assert_eq!(s.copied.as_deref(), Some("sub/a b.txt"));
        let s = said(
            r#"{"level":"warning","msg":"Transferred","stats":{"bytes":7,"totalBytes":30,"transfers":1,"totalTransfers":3,"transferring":[{"name":"big.bin"}]}}"#,
        );
        assert_eq!(s.progress, Some([7, 30, 1, 3]));
        assert_eq!(s.copying, ["big.bin"]);
        let s = said(r#"{"level":"error","msg":"Failed to copy: disk full\n","object":"a"}"#);
        assert_eq!(s.error.as_deref(), Some("a: Failed to copy: disk full"));
        assert_eq!(said("not json"), Said::default());
        assert!(plainer("ssh: handshake failed: knownhosts: key mismatch").contains("posing"));
        assert!(plainer("ssh: unable to authenticate, attempted").contains("refused"));
    }

    #[test]
    fn host_keys_as_ssh_shows_them() {
        // `ssh-keygen -lf` of this key says the same.
        let line =
            format!("# nas.example:22 SSH-2.0-x\nnas.example {ED}\nnas.example ssh-dss AAAA\n");
        let k = scanned(&line);
        assert_eq!(k.keys, [ED]);
        assert_eq!(k.fingerprints.len(), 1);
        assert!(k.fingerprints[0].starts_with("ED25519 SHA256:"), "{k:?}");
        assert_eq!(k.fingerprints[0].len(), "ED25519 SHA256:".len() + 43);
        assert!(scanned("").keys.is_empty());
    }

    #[test]
    fn connections_are_kept_without_secrets() {
        let dir = std::env::temp_dir().join(format!("paritas-transfers-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let t = Transfers::new(Some(dir.join("transfers.json")));
        let c = |name: &str| Connection {
            name: name.into(),
            remote: remote(Protocol::Sftp),
            path: "/data".into(),
        };
        t.save(c("Old NAS ")).unwrap();
        t.save(c("another")).unwrap();
        t.save(c("Old NAS")).unwrap();
        let names: Vec<String> = t.info().connections.into_iter().map(|c| c.name).collect();
        assert_eq!(names, ["another", "Old NAS"]);
        assert!(t.save(c("")).is_err());
        let text = std::fs::read_to_string(dir.join("transfers.json")).unwrap();
        assert!(!text.contains("password"), "{text}");
        t.forget("another").unwrap();
        assert!(t.forget("another").is_err());
        assert!(Transfers::default().save(c("x")).is_err());
        assert!(Transfers::default().info().unavailable.is_some());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

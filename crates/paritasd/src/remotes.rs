//! Shares of other computers, mounted here over SMB (`/mnt/remotes/<name>`),
//! to read and write or to read only: for the file browser, containers,
//! virtual machines and transfers.
//!
//! The kernel does it (`cifs`, with `mount.cifs` of cifs-utils). The password is
//! kept with the settings on the stick, for root only, is not shown again,
//! and reaches `mount.cifs` in a file that is gone right after. One that is to be
//! there always is tried again until it is, and told of if it stays away.
//!
//! A computer that is gone must not hold anything up here: it is only ever
//! asked by a program that is ended after a while, and the mounts are `soft`:
//! reading fails then, and does not wait forever.

// The tools are run on Linux only.
#![cfg_attr(not(target_os = "linux"), allow(dead_code))]

use crate::docker::Programs;
use crate::notify::{KEPT, Level};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Where they are kept by default.
pub const DEFAULT_CONFIG: &str = "/etc/paritas/remotes.json";
/// The folder, under the mount root, that they are mounted in.
pub const REMOTES_DIR: &str = "remotes";
/// Where a password is while it is handed over.
const RUN: &str = "/run/paritas";
/// How long a computer may take to answer, in seconds.
const PATIENCE: &str = "40";
/// How long after it failed one is tried again; then every last of them.
const AGAIN: [u64; 4] = [15, 30, 60, 300];
/// How long after the user or the password was refused: many computers lock a
/// user out who is refused too often.
const REFUSED_AGAIN: u64 = 3600;
/// How often one that is mounted is looked at.
const LOOK_EVERY: Duration = Duration::from_secs(60);
/// It is told of if it is away for this long.
const TOLD_AFTER: Duration = Duration::from_secs(600);
/// The most of them.
const MOST: usize = 100;
/// Where SMB is spoken, unless another port is given.
const SMB_PORT: u16 = 445;

/// Said where they are not managed.
pub const NOT_MANAGED: &str = "shares of other computers are mounted by Paritas on the Paritas OS \
     only: on another system, use its /etc/fstab";

/// Which SMB is spoken.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Version {
    /// The newest that both know, from 2.1 on.
    #[default]
    #[serde(rename = "auto")]
    Auto,
    /// 3.0 or newer.
    #[serde(rename = "3")]
    V3,
    /// 2.0, for old devices.
    #[serde(rename = "2")]
    V2,
    /// 1.0, for very old ones: not safe.
    #[serde(rename = "1")]
    V1,
}

/// A share of another computer.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteShare {
    /// What it is called here: also its folder's name.
    pub name: String,
    /// The computer: a name, or an address.
    pub host: String,
    /// The port there, if it is not SMB's own, 445.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    /// The share there.
    pub share: String,
    /// A folder in it, if not all of it is wanted.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub folder: String,
    /// The user there; a guest if empty.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub user: String,
    /// Their password.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub password: String,
    /// The user's domain, if they are of one.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub domain: String,
    /// Nothing can be changed there from here.
    #[serde(default)]
    pub read_only: bool,
    /// Refuse to go on unencrypted (SMB 3 only).
    #[serde(default)]
    pub encrypt: bool,
    /// Mounted whenever the server runs, and again when it was away.
    #[serde(default = "yes")]
    pub automatic: bool,
    /// Which SMB is spoken.
    #[serde(default)]
    pub version: Version,
}

fn yes() -> bool {
    true
}

/// How one is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// It is mounted, and answers.
    Connected,
    /// It is mounted, but the other computer does not answer now.
    Silent,
    /// It could not be mounted; it is tried again if it is automatic.
    Failed,
    /// It is not mounted, and nobody asked for it.
    #[default]
    Off,
}

/// One, as shown.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteStatus {
    /// Its settings; the password as [`KEPT`].
    #[serde(flatten)]
    pub settings: RemoteShare,
    /// How it is.
    pub state: State,
    /// Where it is, or would be, mounted.
    pub point: PathBuf,
    /// Why it is not there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Its size.
    #[serde(default)]
    pub bytes: u64,
    /// What is free of it.
    #[serde(default)]
    pub free: u64,
}

/// All of them.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemotesInfo {
    /// Why none can be mounted here, if so.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable: Option<String>,
    /// The shares, by name.
    pub shares: Vec<RemoteStatus>,
}

/// What is done with one that is kept.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "what")]
pub enum RemoteAction {
    /// Mounts it now.
    Connect,
    /// Unmounts it, until it is connected again or the server starts anew.
    Disconnect {
        /// Even if something uses it.
        #[serde(default)]
        force: bool,
    },
    /// Unmounts it, and forgets it. Its files there stay.
    Forget {
        /// Even if something uses it.
        #[serde(default)]
        force: bool,
    },
}

/// `s` as a part of what `mount` is told: it separates options by commas.
fn plain(what: &str, s: &str, bad: &str) -> Result<(), String> {
    let wrong = |c: char| c.is_control() || c == ',' || bad.contains(c);
    if s.len() > 255 || s.chars().any(wrong) || s.trim() != s || s.starts_with('-') {
        return Err(format!("{s:?} cannot be used as {what}"));
    }
    Ok(())
}

impl RemoteShare {
    /// Checks, and tidies, what the user gave.
    pub fn check(&mut self) -> Result<(), String> {
        self.name = self.name.trim().to_owned();
        crate::shares::check_name(&self.name)?;
        // As Windows writes it: \\nas\films\new.
        let whole = self.host.trim().replace('\\', "/");
        if let Some(rest) = whole.strip_prefix("//").or(whole.strip_prefix("smb://")) {
            let mut parts = rest.splitn(3, '/');
            let mut next = || parts.next().unwrap_or("").to_owned();
            let (host, share, folder) = (next(), next(), next());
            self.host = host;
            if self.share.trim().is_empty() && !share.is_empty() {
                (self.share, self.folder) = (share, folder);
            }
        } else {
            self.host = whole;
        }
        self.host = self.host.trim_matches('/').to_owned();
        // nas:1445, but not an IPv6 address, which has more of them.
        if let Some((host, port)) = self.host.clone().rsplit_once(':')
            && (!host.contains(':') || host.ends_with(']'))
        {
            let number = port.parse::<u16>().ok().filter(|p| *p > 0);
            let number = number.ok_or_else(|| format!("{port:?} is not a port"))?;
            (self.host, self.port) = (host.to_owned(), Some(number));
        }
        self.port = self.port.filter(|p| *p != SMB_PORT);
        self.host = self.host.trim_matches(['[', ']']).to_owned();
        let ok = |c: char| c.is_ascii_alphanumeric() || ".-_:".contains(c);
        if self.host.is_empty() {
            return Err("give the computer's name or address".into());
        }
        if self.host.len() > 253 || !self.host.chars().all(ok) || self.host.starts_with('-') {
            return Err(format!(
                "{:?} is not a computer's name or address",
                self.host
            ));
        }
        self.share = self.share.trim().trim_matches(['/', '\\']).to_owned();
        if self.share.is_empty() {
            return Err("give the share's name".into());
        }
        plain("a share's name", &self.share, "/\\:*?\"<>|")?;
        let folder = self.folder.trim().replace('\\', "/");
        self.folder = folder.trim_matches('/').to_owned();
        plain("a folder", &self.folder, ":*?\"<>|")?;
        if self.folder.split('/').any(|p| p == ".." || p == ".") {
            return Err(format!("{:?} is not a folder of the share", self.folder));
        }
        self.user = self.user.trim().to_owned();
        self.domain = self.domain.trim().to_owned();
        // HOME\anna, as Windows writes it.
        if let Some((domain, user)) = self.user.clone().split_once('\\') {
            (self.domain, self.user) = (domain.to_owned(), user.to_owned());
        }
        plain("a user's name", &self.user, "/\\")?;
        plain("a domain", &self.domain, "/\\")?;
        if self.password.len() > 512 || self.password.chars().any(char::is_control) {
            return Err("that password cannot be used: it is too long, or has a line break".into());
        }
        if self.user.is_empty() {
            self.password.clear();
        }
        if self.encrypt && matches!(self.version, Version::V1 | Version::V2) {
            return Err("only SMB 3 can be encrypted: choose that version, or automatic".into());
        }
        Ok(())
    }

    /// What is mounted: `//nas/films/new`.
    pub fn source(&self) -> String {
        let folder = match self.folder.as_str() {
            "" => String::new(),
            f => format!("/{f}"),
        };
        format!("//{}/{}{folder}", self.host, self.share)
    }

    /// The same as people write it, with the port if it is not the usual one:
    /// `//nas:1445/films/new`.
    pub fn address(&self) -> String {
        let source = self.source();
        let Some(port) = self.port else {
            return source;
        };
        let host = match self.host.contains(':') {
            true => format!("[{}]", self.host),
            false => self.host.clone(),
        };
        format!("//{host}:{port}{}", &source[2 + self.host.len()..])
    }

    /// The options of the mount. Who may do what is for the other computer
    /// to say: here everybody who gets to the folder may use it.
    fn options(&self, login: &str) -> String {
        let mut o: Vec<String> = vec![if self.read_only { "ro" } else { "rw" }.into()];
        o.push(login.to_owned());
        o.extend(
            [
                "soft",
                "nosuid",
                "nodev",
                "noperm",
                "file_mode=0666",
                "dir_mode=0777",
                "iocharset=utf8",
                "echo_interval=15",
            ]
            .map(str::to_owned),
        );
        match self.version {
            Version::Auto => {}
            Version::V3 => o.push("vers=3".into()),
            Version::V2 => o.push("vers=2.0".into()),
            Version::V1 => o.push("vers=1.0".into()),
        }
        if self.encrypt {
            o.push("seal".into());
        }
        if let Some(port) = self.port {
            o.push(format!("port={port}"));
        }
        o.join(",")
    }
}

/// A guest by name, as Windows comes. Samba gives one without any name no
/// right to the files they made: they could write each only once.
const GUEST: &str = "username=guest,password=";
/// One without a name, where that name is refused.
const NOBODY: &str = "guest";

/// What `mount.cifs` said was the matter.
fn code_of(said: &str) -> Option<u32> {
    let (_, rest) = said.split_once("mount error(")?;
    rest.split_once(')')?.0.parse().ok()
}

/// Whether that means that this user may not.
fn not_let_in(code: Option<u32>) -> bool {
    matches!(code, Some(1 | 13 | 126 | 127 | 128 | 129))
}

/// Whether the other computer refused the user, from [`why`]'s words.
fn refused(why: &str) -> bool {
    why.contains(" refused the user ")
}

/// Whether a program was ended as it took too long, from what is said of it.
fn ended(said: &str) -> bool {
    said.trim().is_empty() || said.starts_with("timeout failed")
}

/// Why it was not mounted, in words, from what `mount.cifs` said.
fn why(share: &RemoteShare, said: &str) -> String {
    let code = code_of(said);
    let host = &share.host;
    match code {
        _ if not_let_in(code) && share.user.is_empty() => format!(
            "{host} does not let guests use {}: give a user and their password",
            share.share
        ),
        _ if not_let_in(code) => format!(
            "{host} refused the user or the password, or {} may not use {}",
            share.user, share.share
        ),
        Some(2 | 6 | 53) if share.folder.is_empty() => {
            format!("{host} has no share called {}", share.share)
        }
        Some(2 | 6 | 53) => format!("{host} has no {} in a share {}", share.folder, share.share),
        Some(95) if share.encrypt => {
            format!("{host} does not encrypt: it speaks no SMB 3. Do not ask for encryption there")
        }
        Some(95) => format!(
            "{host} speaks no version of SMB that is allowed here: choose an older one if it is an \
             old device"
        ),
        Some(101 | 103 | 104 | 110 | 111 | 112 | 113 | 115) => {
            let old = match share.version {
                Version::V1 => "",
                _ => ", or only SMB 1, as very old devices do",
            };
            format!("{host} does not answer: it is off, or takes no SMB{old}")
        }
        _ if said.contains("could not resolve") => format!("no computer called {host} was found"),
        _ if said.contains("unknown filesystem type") => {
            "this system cannot mount SMB shares: its kernel lacks cifs".into()
        }
        // `timeout` ended it, which says nothing itself.
        _ if ended(said) => format!("{host} did not answer in time"),
        _ => {
            let last = said.lines().rfind(|l| {
                let l = l.trim();
                !l.is_empty() && !l.starts_with("Refer to")
            });
            last.unwrap_or(said).trim().to_owned()
        }
    }
}

/// How one was, when last looked at.
#[derive(Clone, Debug, Default)]
struct Seen {
    error: Option<String>,
    silent: bool,
    bytes: u64,
    free: u64,
    /// How often it failed in a row, and when it is tried again.
    failed: usize,
    next: Option<Instant>,
    looked: Option<Instant>,
    /// Since when it is away, and whether that was told.
    away: Option<Instant>,
    told: bool,
    /// Taken off by the user, until they say otherwise.
    off: bool,
}

/// The shares of other computers that are mounted here.
pub struct Remotes {
    config: Option<PathBuf>,
    root: PathBuf,
    programs: Box<dyn Programs>,
    seen: Mutex<BTreeMap<String, Seen>>,
    /// Held while one is mounted, unmounted or changed.
    one: Mutex<()>,
    /// Held while all are let go of.
    going: Mutex<()>,
}

impl Default for Remotes {
    fn default() -> Remotes {
        Remotes::new(None, Path::new("/mnt"))
    }
}

impl std::fmt::Debug for Remotes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Remotes")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

/// Answers the requests that are about them, or gives the request back.
pub fn answer(
    remotes: &Remotes,
    req: crate::control::Request,
) -> Result<crate::control::Response, Box<crate::control::Request>> {
    use crate::control::{Request, Response};
    let done = |r: Result<String, String>| match r {
        Ok(m) => Response::Done(m),
        Err(e) => Response::Error(e),
    };
    Ok(match req {
        Request::Remotes => Response::Remotes(Box::new(remotes.info())),
        Request::SaveRemote { share, was } => done(remotes.save(share, was.as_deref())),
        Request::ActOnRemote { name, action } => done(remotes.act(&name, &action)),
        other => return Err(Box::new(other)),
    })
}

impl Remotes {
    /// Those in `config` (`None`: not managed here), mounted under `root`.
    pub fn new(config: Option<PathBuf>, root: &Path) -> Remotes {
        Remotes::with_programs(config, root, crate::docker::system_programs())
    }

    /// The same, with the system reached by `programs`.
    pub fn with_programs(
        config: Option<PathBuf>,
        root: &Path,
        programs: Box<dyn Programs>,
    ) -> Remotes {
        Remotes {
            config,
            root: root.join(REMOTES_DIR),
            programs,
            seen: Mutex::default(),
            one: Mutex::new(()),
            going: Mutex::new(()),
        }
    }

    fn list(&self) -> Vec<RemoteShare> {
        let kept = self.config.as_deref().and_then(crate::record::load);
        kept.unwrap_or_default()
    }

    fn keep(&self, list: &[RemoteShare]) -> Result<(), String> {
        let file = self.config.as_deref().ok_or(NOT_MANAGED)?;
        let text = serde_json::to_vec_pretty(list).expect("serialises");
        crate::record::save(file, &text).map_err(|e| format!("{}: {e}", file.display()))
    }

    fn point(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }

    fn unavailable(&self) -> Option<String> {
        if self.config.is_none() {
            return Some(NOT_MANAGED.into());
        }
        let there = |p: &str| self.programs.host(Path::new(p)).exists();
        (!there("/usr/sbin/mount.cifs") && !there("/sbin/mount.cifs"))
            .then(|| "this system has no mount.cifs (the package cifs-utils)".into())
    }

    fn with<T>(&self, name: &str, change: impl FnOnce(&mut Seen) -> T) -> T {
        change(
            self.seen
                .lock()
                .unwrap()
                .entry(name.to_owned())
                .or_default(),
        )
    }

    /// All of them, as they are.
    pub fn info(&self) -> RemotesInfo {
        let mut shares: Vec<RemoteStatus> = self
            .list()
            .into_iter()
            .map(|mut settings| {
                let point = self.point(&settings.name);
                let seen = self.with(&settings.name, |s| s.clone());
                let mounted = self.programs.mounted(&point);
                if !settings.password.is_empty() {
                    settings.password = KEPT.into();
                }
                RemoteStatus {
                    state: match (mounted, seen.silent, &seen.error) {
                        (true, false, _) => State::Connected,
                        (true, true, _) => State::Silent,
                        (false, _, Some(_)) => State::Failed,
                        (false, _, None) => State::Off,
                    },
                    error: seen.error.filter(|_| !mounted || seen.silent),
                    bytes: if mounted { seen.bytes } else { 0 },
                    free: if mounted { seen.free } else { 0 },
                    settings,
                    point,
                }
            })
            .collect();
        shares.sort_by_key(|s| s.settings.name.to_lowercase());
        RemotesInfo {
            unavailable: self.unavailable(),
            shares,
        }
    }

    /// Keeps a new one, or changes the one called `was`, and mounts it.
    pub fn save(&self, mut share: RemoteShare, was: Option<&str>) -> Result<String, String> {
        if let Some(why) = self.unavailable() {
            return Err(why);
        }
        share.check()?;
        let _one = self.one.lock().unwrap();
        let mut list = self.list();
        let old = match was {
            None => None,
            Some(was) => Some(
                list.iter()
                    .position(|s| s.name == was)
                    .ok_or_else(|| format!("there is no remote share {was}"))?,
            ),
        };
        let taken = |(i, s): (usize, &RemoteShare)| {
            Some(i) != old && s.name.eq_ignore_ascii_case(&share.name)
        };
        if list.iter().enumerate().any(taken) {
            return Err(format!("there is a remote share {} already", share.name));
        }
        if share.password == KEPT {
            let kept = old.map(|i| &list[i]);
            // To another computer the password is not sent unasked.
            share.password = match kept {
                Some(k) if (&k.host, k.port, &k.user) == (&share.host, share.port, &share.user) => {
                    k.password.clone()
                }
                _ => return Err("give the password again for another computer or user".into()),
            };
        }
        if list.len() >= MOST && old.is_none() {
            return Err(format!("there are {MOST} remote shares already"));
        }
        let name = share.name.clone();
        if let Some(i) = old {
            self.unmount(&list[i].name, false)?;
            self.seen.lock().unwrap().remove(&list[i].name);
            list[i] = share.clone();
        } else {
            list.push(share.clone());
        }
        self.keep(&list)?;
        let point = self.point(&name);
        match self.mount(&share) {
            Ok(()) => Ok(format!(
                "remote share {name} is at {}{}",
                point.display(),
                if share.read_only {
                    ", to read only"
                } else {
                    ""
                }
            )),
            Err(e) => Err(format!(
                "remote share {name} is saved, but was not connected: {e}{}",
                match (share.automatic, refused(&e)) {
                    (false, _) => "",
                    (true, false) => " (it is tried again)",
                    (true, true) => " (it is tried again in an hour)",
                }
            )),
        }
    }

    /// Does what is asked with the one called `name`.
    pub fn act(&self, name: &str, action: &RemoteAction) -> Result<String, String> {
        if self.config.is_none() {
            return Err(NOT_MANAGED.into());
        }
        let _one = self.one.lock().unwrap();
        let mut list = self.list();
        let at = list.iter().position(|s| s.name == name);
        let at = at.ok_or_else(|| format!("there is no remote share {name}"))?;
        match action {
            RemoteAction::Connect => {
                let point = self.point(name);
                if self.programs.mounted(&point) {
                    self.look(name);
                    return Ok(format!("remote share {name} is connected already"));
                }
                self.mount(&list[at])?;
                Ok(format!("remote share {name} is at {}", point.display()))
            }
            RemoteAction::Disconnect { force } => {
                self.unmount(name, *force)?;
                self.seen.lock().unwrap().insert(
                    name.to_owned(),
                    Seen {
                        off: true,
                        ..Seen::default()
                    },
                );
                Ok(format!("remote share {name} is disconnected"))
            }
            RemoteAction::Forget { force } => {
                self.unmount(name, *force)?;
                self.release_folder(name);
                self.seen.lock().unwrap().remove(name);
                list.remove(at);
                self.keep(&list)?;
                Ok(format!(
                    "remote share {name} is forgotten: its files on the other computer stay"
                ))
            }
        }
    }

    /// Mounts `share`, and notes how that went.
    fn mount(&self, share: &RemoteShare) -> Result<(), String> {
        let result = self.mount_now(share);
        let now = Instant::now();
        self.with(&share.name, |s| {
            s.off = false;
            match &result {
                Ok(()) => {
                    *s = Seen {
                        told: s.told,
                        away: s.away,
                        ..Seen::default()
                    };
                }
                Err(e) => {
                    s.error = Some(e.clone());
                    let wait = match refused(e) {
                        true => REFUSED_AGAIN,
                        false => AGAIN[s.failed.min(AGAIN.len() - 1)],
                    };
                    s.failed += 1;
                    s.next = Some(now + Duration::from_secs(wait));
                }
            }
        });
        if result.is_ok() {
            self.look(&share.name);
        }
        result
    }

    fn mount_now(&self, share: &RemoteShare) -> Result<(), String> {
        let point = self.point(&share.name);
        if self.programs.mounted(&point) {
            return Ok(());
        }
        let folder = self.programs.host(&point);
        std::fs::create_dir_all(&folder).map_err(|e| format!("{}: {e}", point.display()))?;
        // What a container writes there while nothing is mounted would be in
        // memory, and gone: the empty folder takes nothing.
        let shown = point.to_string_lossy().into_owned();
        let _ = self.programs.run("chattr", &["+i", &shown]);
        let file = Path::new(RUN).join(format!("remote-{}", std::process::id()));
        let credentials = (!share.user.is_empty()).then_some(file.as_path());
        if let Some(file) = credentials {
            let mut text = format!("username={}\npassword={}\n", share.user, share.password);
            if !share.domain.is_empty() {
                text += &format!("domain={}\n", share.domain);
            }
            self.programs.write(file, &text)?;
        }
        let source = share.source();
        let mount = |login: &str| {
            let options = share.options(login);
            let args = [
                "-k", "5", PATIENCE, "mount", "-t", "cifs", "-o", &options, &source, &shown,
            ];
            self.programs.run("timeout", &args)
        };
        let result = match credentials {
            Some(file) => mount(&format!("credentials={}", file.display())),
            None => mount(GUEST).or_else(|e| match not_let_in(code_of(&e)) {
                true => mount(NOBODY),
                false => Err(e),
            }),
        };
        if let Some(file) = credentials {
            let file = self.programs.host(file);
            let _ = std::fs::remove_file(crate::record::tmp_of(&file));
            let _ = std::fs::remove_file(file);
        }
        result.map(drop).map_err(|e| why(share, &e))
    }

    fn unmount(&self, name: &str, force: bool) -> Result<(), String> {
        let point = self.point(name);
        if !self.programs.mounted(&point) {
            return Ok(());
        }
        let shown = point.to_string_lossy().into_owned();
        // What is not written there yet is; not for long if it goes anyway.
        let patience = if force { "10" } else { PATIENCE };
        let plainly = self
            .programs
            .run("timeout", &["-k", "5", patience, "umount", &shown]);
        match plainly {
            Ok(_) => Ok(()),
            // Taken off at once, whoever uses it: they get errors.
            Err(_) if force => self
                .programs
                .run("umount", &["-f", "-l", &shown])
                .map(drop)
                .map_err(|e| format!("remote share {name} was not disconnected: {e}")),
            Err(e) if e.contains("busy") => Err(format!(
                "remote share {name} is in use, by a container, a virtual machine or an open file: \
                 stop that first, or disconnect it by force"
            )),
            Err(e) if ended(&e) => Err(format!(
                "remote share {name} was not disconnected: the other computer does not answer. \
                 By force it goes at once, and what was not written there yet is lost"
            )),
            Err(e) => Err(format!("remote share {name} was not disconnected: {e}")),
        }
    }

    /// Takes away the folder of one that is forgotten, if it is empty.
    fn release_folder(&self, name: &str) {
        let point = self.point(name);
        let shown = point.to_string_lossy().into_owned();
        let _ = self.programs.run("chattr", &["-i", &shown]);
        let _ = std::fs::remove_dir(self.programs.host(&point));
    }

    /// Asks one that is mounted for its size: whether it answers.
    fn look(&self, name: &str) {
        let shown = self.point(name).to_string_lossy().into_owned();
        let args = ["-k", "2", "20", "stat", "-f", "-c", "%S %b %a", &shown];
        let said = self.programs.run("timeout", &args);
        let numbers: Option<Vec<u64>> = said.ok().and_then(|s| {
            let of = s.split_whitespace().map(|n| n.parse().ok());
            of.collect()
        });
        self.with(name, |s| {
            s.looked = Some(Instant::now());
            match numbers.as_deref() {
                Some([block, all, free]) => {
                    s.silent = false;
                    s.error = None;
                    (s.bytes, s.free) = (all.saturating_mul(*block), free.saturating_mul(*block));
                }
                _ => {
                    s.silent = true;
                    s.error = Some("the other computer does not answer".into());
                }
            }
        });
    }

    /// Whether the system goes down. Asked for only before something is
    /// mounted, and once this server is told to end.
    pub fn system_ends(&self) -> bool {
        let args = ["show", "-P", "SystemState"];
        let state = self.programs.run("systemctl", &args);
        state.is_ok_and(|s| s.trim() == "stopping")
    }

    /// The system goes down: what does not answer now is taken off, and holds
    /// nothing up. The others are systemd's to unmount, which writes what is not
    /// written there yet. Takes some seconds; asked again meanwhile, it waits.
    pub fn let_go(&self) {
        let _going = self.going.lock().unwrap();
        std::thread::scope(|s| {
            for share in self.list() {
                s.spawn(move || self.let_go_of(&share));
            }
        });
    }

    fn let_go_of(&self, share: &RemoteShare) {
        let name = &share.name;
        let point = self.point(name);
        let shown = point.to_string_lossy().into_owned();
        if !self.programs.mounted(&point) {
            return;
        }
        let asked = ["-k", "1", "5", "stat", "-f", "-c", "%S", &shown];
        if self.programs.run("timeout", &asked).is_ok() {
            return;
        }
        // Whoever has something to write there waits until the kernel gives that
        // computer up, for 45 seconds, and taking the share off does not end
        // that. Its connection cut, it does at once.
        if let Some(address) = self.address(&point) {
            let port = format!(":{}", share.port.unwrap_or(SMB_PORT));
            let args = ["-K", "dst", &address, "dport", "=", &port];
            let _ = self.programs.run("ss", &args);
        }
        // Nor does systemd's own `umount`, which waits already.
        let args = ["-p", "--suffix=mount", &shown];
        if let Ok(unit) = self.programs.run("systemd-escape", &args) {
            let args = ["kill", "--signal=KILL", unit.trim()];
            let _ = self.programs.run("systemctl", &args);
        }
        let args = ["-k", "1", "5", "umount", "-f", "-l", &shown];
        match self.programs.run("timeout", &args) {
            Ok(_) => eprintln!(
                "paritasd: remote share {name}: the other computer does not answer: taken off, as \
                 the system goes down"
            ),
            Err(e) => eprintln!("paritasd: remote share {name} was not taken off: {e}"),
        }
    }

    /// The address of the computer whose share is mounted at `point`.
    fn address(&self, point: &Path) -> Option<String> {
        let mounts = self.programs.host(Path::new("/proc/1/mountinfo"));
        let mounts = std::fs::read_to_string(mounts).ok()?;
        let of = |l: &&str| {
            l.split(' ').nth(4).map(crate::fs::unescape) == point.to_str().map(Into::into)
        };
        let options = mounts.lines().rfind(of)?.rsplit(' ').next()?;
        let address = options.split(',').find_map(|o| o.strip_prefix("addr="))?;
        // An IPv6 one as `ss` takes it, whose colons are not a port's.
        Some(match address.contains(':') {
            true => format!("[{address}]"),
            false => address.to_owned(),
        })
    }

    /// Mounts what is to be there and is not, looks at what is, and says what
    /// is worth telling. Called every few seconds.
    pub fn keep_up(&self, notify: &mut dyn FnMut(Level, &str, &str)) {
        if self.config.is_none() {
            return;
        }
        let list = self.list();
        if list.is_empty() || self.unavailable().is_some() {
            return;
        }
        // Those due a look, all at once: each of a computer that is gone is
        // waited for as long as the first.
        {
            let Ok(_one) = self.one.try_lock() else {
                return;
            };
            let now = Instant::now();
            std::thread::scope(|threads| {
                for share in &list {
                    let looked = self.with(&share.name, |s| s.looked);
                    if looked.is_none_or(|at| now - at >= LOOK_EVERY)
                        && self.programs.mounted(&self.point(&share.name))
                    {
                        threads.spawn(|| self.look(&share.name));
                    }
                }
            });
        }
        for share in &list {
            let name = &share.name;
            // One that is being changed now is left alone.
            let Ok(_one) = self.one.try_lock() else {
                return;
            };
            let now = Instant::now();
            let seen = self.with(name, |s| s.clone());
            if !self.programs.mounted(&self.point(name))
                && share.automatic
                && !seen.off
                && seen.next.is_none_or(|at| now >= at)
                && !self.system_ends()
                && let Err(e) = self.mount(share)
                && seen.failed == 0
            {
                eprintln!("paritasd: remote share {name}: {e}");
            }
            if share.automatic && !seen.off {
                self.tell(name, now, notify);
            }
        }
    }

    fn tell(&self, name: &str, now: Instant, notify: &mut dyn FnMut(Level, &str, &str)) {
        let point = self.point(name);
        let there = self.programs.mounted(&point);
        let news = self.with(name, |s| {
            if there && !s.silent {
                s.away = None;
                return std::mem::take(&mut s.told).then_some(None);
            }
            let since = *s.away.get_or_insert(now);
            if s.told || now - since < TOLD_AFTER {
                return None;
            }
            s.told = true;
            Some(Some(s.error.clone().unwrap_or_default()))
        });
        match news {
            None => {}
            Some(None) => notify(
                Level::Info,
                &format!("Remote share {name} is back"),
                &format!("It is at {} again.", point.display()),
            ),
            Some(Some(why)) => notify(
                Level::Warning,
                &format!("Remote share {name} is away"),
                &format!(
                    "It cannot be used for ten minutes now: {why}. It is tried again by itself. \
                     Containers that use it find an empty folder, or errors, until then."
                ),
            ),
        }
    }
}

#[cfg(all(test, unix))]
#[path = "remotes_tests.rs"]
mod tests;

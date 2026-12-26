//! Sending copies of shares to other servers.
//!
//! Each share is sent on days and at a time of its own, to a server whose
//! [`Invitation`] was accepted. restic encrypts here, with this server's
//! [`Key`], and sends what the other one does not have yet. It runs in a unit
//! that can read the share's files and nothing else of the array, and knows the
//! other server by a name that only its certificate has, whatever its address.
//!
//! Nothing is sent before someone typed the key back: whoever cannot do that
//! has no copy, only the belief in one.

use super::receiving::{CERTIFICATE_NAME, NOT_MANAGED};
use super::{Invitation, Key, PACKAGE, Said, said};
use crate::docker::Programs;
use crate::packages::Packages;
use crate::plans::{Ended, Local};
use crate::snapshots::Keep;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Where what is set is kept by default. It has the key and the logins, and is
/// for root only, as the whole boot stick is.
pub const DEFAULT_CONFIG: &str = "/etc/paritas/mirror-sending.json";
/// The key, beside it. In a file of its own, as it is left out where this
/// server's settings are sent to another computer: that may be the one with
/// the copies.
pub const KEY_FILE: &str = "mirror-key.json";
/// Where a unit finds what it is given.
const RUN: &str = "/run/paritas";
/// Where it finds the share: the same each time, as restic goes by it.
pub(super) const SHARE: &str = "/share";
/// Where it puts what it gets back.
pub(super) const TARGET: &str = "/target";
/// Root's powers a unit has: to read files whoever owns them, or to write them
/// as they were, with owner, mode and time.
pub(super) const READS: &str = "CAP_DAC_READ_SEARCH";
pub(super) const WRITES: &str = "CAP_CHOWN CAP_DAC_OVERRIDE CAP_FOWNER CAP_FSETID";
/// Said where there are servers, and no key.
const NO_KEY_HERE: &str = "the key is not here: this server's settings were restored without it. \
     Enter it as you wrote it down (I Have a Key Already…, or paritas mirror key --enter)";
/// What follows the server's name in a version that is a part of the share.
const PART: &str = ", part";
/// The most servers, and the most copies.
const MOST: usize = 50;

/// What every unit is kept to, but for the powers it has of root's.
const SANDBOX: [&str; 20] = [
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
    "ProtectProc=invisible",
    "RestrictNamespaces=yes",
    "RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6",
    "LockPersonality=yes",
    "UMask=0077",
    "InaccessiblePaths=-/etc/paritas -/boot -/var/lib/paritas -/etc/shadow",
    "TemporaryFileSystem=/mnt /run/paritas",
    "Nice=10",
    "IOSchedulingClass=idle",
    "CPUWeight=20",
];

/// A share that is sent to a server.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Copy {
    /// The share.
    pub share: String,
    /// The server, by the login there.
    pub to: String,
    /// The days, 0 for Monday to 6 for Sunday; every day if none is named.
    #[serde(default)]
    pub days: Vec<u8>,
    /// The time of day: `02:30`.
    pub at: String,
    /// The most it may send, in KiB a second, if that is limited.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    /// Whether it waits: nothing is sent until it goes on.
    #[serde(default)]
    pub paused: bool,
    /// Which versions stay there, where the other server lets old ones be
    /// removed: one for each of the last so many hours, days, weeks and months.
    /// All, if none is said.
    #[serde(default)]
    pub keep: Keep,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Kept {
    /// The key, and whether someone typed it back: in [`KEY_FILE`].
    #[serde(skip)]
    pub(super) key: Option<String>,
    #[serde(skip)]
    noted: bool,
    /// The servers, as they invited this one.
    pub(super) servers: Vec<Invitation>,
    pub(super) copies: Vec<Copy>,
}

#[derive(PartialEq, Eq, Serialize, Deserialize)]
struct KeptKey {
    key: String,
    noted: bool,
}

/// One time a copy was sent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sent {
    /// When it began, in seconds since 1970.
    pub started: u64,
    /// When it ended.
    pub ended: u64,
    /// How.
    pub result: Ended,
    /// What there is to say of it.
    pub message: String,
    /// The bytes that were new there.
    pub bytes: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Past {
    /// The last day whose turn was taken, or that needs none.
    pub(super) day: i64,
    /// Whether the last run was cut short, and goes on as soon as it can.
    #[serde(default)]
    pub(super) again: bool,
    /// Whether the last run ended without a version: what it sent is there, but
    /// in no list yet (see [`list_what_is_there`]).
    #[serde(default)]
    pub(super) unlisted: bool,
    /// Whether all of the share was there once. Before that it is sent in
    /// parts, and this is what the last one came to.
    #[serde(default)]
    pub(super) whole: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) upto: Option<String>,
    /// When old versions were last removed after it, in seconds since 1970.
    #[serde(default)]
    pub(super) removed: u64,
    /// The newest first.
    pub(super) runs: Vec<Sent>,
}

/// A copy, as shown.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CopyInfo {
    /// What is chosen.
    #[serde(flatten)]
    pub copy: Copy,
    /// Whether it is being sent.
    pub running: bool,
    /// Days until its next turn, 0 for today; none if it waits.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_in_days: Option<u32>,
    /// The last runs, the newest first.
    pub runs: Vec<Sent>,
}

/// A server that takes this one's copies.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerInfo {
    /// The login there, by which it is named in requests.
    pub name: String,
    /// What it is called.
    pub label: String,
    /// Where it is reached.
    pub addresses: Vec<String>,
}

/// How it is.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SendingInfo {
    /// Whether there is a key, which is asked for on its own.
    pub key: bool,
    /// Whether it was typed back.
    pub key_noted: bool,
    /// The servers, in the order they were added.
    pub servers: Vec<ServerInfo>,
    /// The copies, by share.
    pub copies: Vec<CopyInfo>,
}

/// A share as it was at one time, as it is kept there.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Version {
    /// Its name there.
    pub id: String,
    /// The share it is of.
    pub share: String,
    /// When it was made, as restic writes it.
    pub time: String,
    /// The bytes in it.
    pub bytes: u64,
    /// The files in it.
    pub files: u64,
    /// Whether it has a part of the share only, as the first copies of a
    /// large one.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub part: bool,
}

/// Answers a request about copies that are sent, or gives it back.
/// `mount_root` is where the disks are mounted, if they are.
#[cfg(target_os = "linux")]
pub fn answer(
    sending: &std::sync::Arc<Sending>,
    packages: &Packages,
    jobs: &std::sync::Arc<crate::files::FileJobs>,
    notifier: &std::sync::Arc<crate::notify::Notifier>,
    mount_root: Option<&Path>,
    req: crate::control::Request,
) -> Result<crate::control::Response, Box<crate::control::Request>> {
    use crate::control::{Request, Response};
    let done = |r: Result<String, String>| match r {
        Ok(m) => Response::Done(m),
        Err(e) => Response::Error(e),
    };
    let now = crate::plans::local_now;
    Ok(match req {
        Request::MirrorSending => Response::MirrorSending(sending.info(now())),
        Request::MirrorKey => match sending.key() {
            Ok(key) => Response::MirrorKey(key),
            Err(e) => Response::Error(e),
        },
        Request::EnterMirrorKey { key } => done(sending.enter_key(&key)),
        Request::AcceptMirror { invitation } => done(sending.accept(packages, &invitation)),
        Request::ForgetMirror { name } => done(sending.forget(&name)),
        Request::SaveMirrorCopy { copy } => {
            let root = mount_root.unwrap_or(Path::new(crate::fs::DEFAULT_MOUNT_ROOT));
            // Where they are mounted: this process has mounts of its own.
            let there = root.join(crate::shares::USER_DIR);
            if sending.holds_copies(&there.join(&copy.share)) {
                return Ok(Response::Error(copies_of_others(&copy.share)));
            }
            let shares = std::fs::read_dir(sending.programs.host(&there));
            let shares: Vec<String> = shares
                .into_iter()
                .flatten()
                .flatten()
                .filter_map(|e| e.file_name().into_string().ok())
                .collect();
            done(sending.plan(copy, &shares, now()))
        }
        Request::ForgetMirrorCopy { share, to } => done(sending.unplan(&share, &to)),
        Request::SendMirrorCopy { share, to } => done(sending.ask_for(&share, &to)),
        Request::RestoreMirror {
            to,
            version,
            path,
            into,
        } => done(match mount_root {
            Some(root) => {
                restore_in_background(sending, jobs, notifier, root, &to, version, path, &into)
            }
            None => Err("this server mounts no disks (started with --no-mount)".into()),
        }),
        Request::MirrorVersions { share, to } => match sending.versions(share.as_deref(), &to) {
            Ok(v) => Response::MirrorVersions(v),
            Err(e) => Response::Error(e),
        },
        // The other way round: see `copies_of_others`.
        Request::SetMirrorReceiving { settings }
            if settings.enabled
                && sending
                    .kept()
                    .copies
                    .iter()
                    .any(|c| c.share == settings.share.trim()) =>
        {
            Response::Error(format!(
                "share {} is sent to another server, and the copies of others would go with it: \
                 choose a share of their own for them",
                settings.share.trim()
            ))
        }
        // Its program stays while it is needed.
        Request::RemovePackage { name }
            if name == PACKAGE && !sending.kept().servers.is_empty() =>
        {
            Response::Error(
                "copies are sent to another server with it: forget that server first (paritas \
                 mirror forget)"
                    .into(),
            )
        }
        other => return Err(Box::new(other)),
    })
}

/// Gets a version back into a new folder of the share `into`, as a job.
#[cfg(target_os = "linux")]
#[allow(clippy::too_many_arguments)]
fn restore_in_background(
    sending: &std::sync::Arc<Sending>,
    jobs: &std::sync::Arc<crate::files::FileJobs>,
    notifier: &std::sync::Arc<crate::notify::Notifier>,
    root: &Path,
    to: &str,
    version: String,
    path: String,
    into: &str,
) -> Result<String, String> {
    sending.check_restore(to, &version, &path)?;
    let share = root.join(crate::shares::USER_DIR).join(into);
    if into.is_empty() || into.contains('/') || !crate::shares::is_mount_point(&share) {
        return Err(format!("there is no share {into}"));
    }
    // Never among what is there: nothing is overwritten.
    let name = format!("Restored {version}");
    let free = |n: &u32| {
        !sending
            .programs
            .host(&share.join(numbered(&name, *n)))
            .exists()
    };
    let name = numbered(
        &name,
        (1..1000).find(free).ok_or("too many restored before")?,
    );
    let target = share.join(&name);
    sending.programs.make_folder(&target)?;
    let what = format!("Mirror Backup: getting files back to {into}/{name}");
    let (id, stop) = jobs.start(crate::files::OpKind::Transfer, what);
    let (me, jobs, to) = (sending.clone(), jobs.clone(), to.to_string());
    let (notifier, place) = (notifier.clone(), format!("{into}/{name}"));
    std::thread::Builder::new()
        .name("paritas-restore".into())
        .spawn(move || {
            let (state, message, _) = me
                .restore(&to, &version, &path, &target, &jobs, id, &stop)
                .unwrap_or_else(|why| (crate::files::JobState::Failed, why, 0));
            // Nothing came: nothing is left of it.
            let _ = std::fs::remove_dir(me.programs.host(&target));
            // It may take days, and the page be closed meanwhile.
            use crate::files::JobState;
            use crate::notify::Level;
            let tell = match state {
                JobState::Done => Some((Level::Info, "Files are back")),
                JobState::Failed => Some((Level::Warning, "Files were not all got back")),
                _ => None,
            };
            if let Some((level, subject)) = tell {
                notifier.notify(level, subject, format!("{place}: {message}"));
            }
            jobs.end(id, state, message);
        })
        .map_err(|e| format!("cannot start the job: {e}"))?;
    Ok(format!(
        "the files are being put in {into}/{name} (job {id})"
    ))
}

/// `name`, or `name (2)` and so on.
#[cfg(target_os = "linux")]
fn numbered(name: &str, n: u32) -> String {
    if n < 2 {
        return name.to_string();
    }
    format!("{name} ({n})")
}

/// Sends the copies.
pub struct Sending {
    config: Option<PathBuf>,
    past_file: Option<PathBuf>,
    pub(super) programs: Box<dyn Programs>,
    /// Held while something is changed.
    change: Mutex<()>,
    pub(super) past: Mutex<BTreeMap<String, Past>>,
    pub(super) running: Mutex<Vec<String>>,
    /// The copies someone wants to be sent now.
    asked: Mutex<Vec<Copy>>,
    /// Whether a server is at an address.
    pub(super) knows: super::finding::Knows,
}

impl std::fmt::Debug for Sending {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Sending")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

impl Default for Sending {
    fn default() -> Sending {
        Sending::new(None, None)
    }
}

/// What a unit is given, in a folder that goes with this.
pub(super) struct Given {
    pub(super) dir: PathBuf,
    /// The same, as the system names it.
    pub(super) name: String,
}

impl Drop for Given {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Tells the copy of `share` to `server` from others.
pub(super) fn name_of(share: &str, server: &str) -> String {
    format!("{share} {server}")
}

/// restic's own exit code, in what it said.
fn code_in(text: &str) -> Option<i64> {
    text.lines()
        .filter_map(|l| serde_json::from_str::<Value>(l.trim()).ok())
        .find(|v| v["message_type"] == "exit_error")?["code"]
        .as_i64()
}

/// restic's exit codes for no repository there, and for a key that does not fit.
const NOTHING_THERE: i64 = 10;
const OTHER_KEY: i64 = 12;

/// What restic said, for people.
pub(super) fn plainer(text: &str) -> String {
    let last = text.lines().rev().find_map(|l| match said(l.trim()) {
        Some(Said::Error(e)) => Some(e),
        _ => None,
    });
    let all = text;
    let text = last.unwrap_or_else(|| {
        let line = text.lines().rev().find(|l| !l.trim().is_empty());
        line.unwrap_or("it ended with an error").trim().to_string()
    });
    let text = text.trim_start_matches("Fatal: ");
    let full = "the other server has no more room for the copies";
    let known = [
        (
            "(401)",
            "the other server does not know this one any more: ask for a new invitation",
        ),
        ("(413)", full),
        ("(507)", full),
        // What restic-rest-server says when its limit is reached.
        (
            "(500)",
            "the other server could not store the copies: most likely it has no more room for them",
        ),
        (
            "certificate",
            "the other server has another certificate than the one of its invitation",
        ),
        (
            "wrong password",
            "the copies there were made with another key",
        ),
    ];
    // Anywhere in it: the last it says may only be that it was ended.
    if let Some((_, words)) = known.iter().find(|(sign, _)| all.contains(sign)) {
        return (*words).into();
    }
    if text.contains("no matching ID found") {
        return "there is no such version: it may have been removed there".into();
    }
    // The name the share has in there is nothing to people.
    if let Some(path) = text
        .strip_prefix(&format!("path {}/", SHARE.trim_start_matches('/')))
        .and_then(|rest| rest.strip_suffix(": not found"))
    {
        return format!("there is nothing called {path} in that version");
    }
    text.chars().filter(|c| !c.is_control()).take(300).collect()
}

impl Copy {
    /// Checks, and tidies, what the user gave.
    fn check(&mut self) -> Result<(), String> {
        crate::cache::parse_time(&self.at)?;
        self.days.sort_unstable();
        self.days.dedup();
        if self.days.iter().any(|d| *d > 6) {
            return Err("days go from 0, Monday, to 6, Sunday".into());
        }
        if self.days.len() == 7 {
            self.days.clear();
        }
        self.keep.check()?;
        if self.limit.is_some_and(|l| l < 16) {
            return Err("at less than 16 KiB a second no copy would ever be done".into());
        }
        Ok(())
    }
}

/// `restic` for the repository of `server`, without what it is to do.
fn restic(server: &Invitation) -> Vec<String> {
    vec![
        "/usr/bin/restic".into(),
        format!(
            "--repo=rest:https://{CERTIFICATE_NAME}:{}/{}/",
            server.port, server.name
        ),
        "--json".into(),
    ]
}

/// What is asked of restic before a copy goes on that ended before its end. It
/// lists what it sent about every ten minutes, and not when it is stopped: what
/// is not listed would all be sent again (measured 2026-12-25: 334 MB of 334
/// after 13 minutes, 1 MB with this).
pub(super) fn list_what_is_there(server: &Invitation) -> Vec<String> {
    let mut args = restic(server);
    args.extend(["repair", "index"].map(String::from));
    args
}

/// What is asked of restic before that: a run that was killed, as by a power
/// cut, leaves its lock, and nothing is listed as long as that is there. One
/// copy at a time is sent to a server, so none of this host is in use.
pub(super) fn unlock(server: &Invitation) -> Vec<String> {
    let mut args = restic(server);
    args.push("unlock".into());
    args
}

/// What is asked of restic to remove the old versions of a share. It goes by
/// their age, and not by their number: someone who had this server for a
/// while could make many with a time to come, and push the true ones out.
pub(super) fn forget(server: &Invitation, copy: &Copy) -> Option<Vec<String>> {
    let k = &copy.keep;
    if !k.any() {
        return None;
    }
    let mut args = restic(server);
    args.extend(["forget", "--group-by=tags"].map(String::from));
    args.push(format!("--tag=share={}", copy.share));
    for (kind, n) in [
        ("hourly", format!("{}h", k.hourly)),
        ("daily", format!("{}d", k.daily)),
        ("weekly", format!("{}d", k.weekly * 7)),
        ("monthly", format!("{}m", k.monthly)),
    ] {
        if !n.starts_with('0') {
            args.push(format!("--keep-within-{kind}={n}"));
        }
    }
    // The last one stays, whatever its age: nothing may have come since.
    args.push("--keep-last=1".into());
    Some(args)
}

/// What is asked of restic to give back the room of what was removed.
pub(super) fn prune(server: &Invitation) -> Vec<String> {
    let mut args = restic(server);
    args.push("prune".into());
    args
}

/// Whether a copy to `server` is among those `running`.
pub(super) fn busy(running: &[String], server: &str) -> bool {
    let to = |name: &String| name.rsplit(' ').next() == Some(server);
    running.iter().any(to)
}

/// What is asked of restic to copy a share.
/// `without` is a file of names to leave out, for a part of the first copy.
pub(super) fn backup(
    server: &Invitation,
    copy: &Copy,
    host: &str,
    without: Option<&str>,
) -> Vec<String> {
    let mut args = restic(server);
    args.extend(
        [
            "backup",
            // Each snapshot of a share has its files anew: they are the same
            // if their size and time are.
            "--ignore-inode",
            // Compared with the last copy of the same share: every one of them
            // has the same path.
            "--group-by=tags",
            // Little is under way then when it is stopped.
            "--option=rest.connections=2",
        ]
        .map(String::from),
    );
    // The last copy is found by the tag: the host tells what is only a part.
    args.push(match without {
        Some(_) => format!("--host={host}{PART}"),
        None => format!("--host={host}"),
    });
    args.extend(without.map(|file| format!("--exclude-file={file}")));
    args.push(format!("--tag=share={}", copy.share));
    if let Some(l) = copy.limit {
        args.push(format!("--limit-upload={l}"));
    }
    args.push(SHARE.into());
    args
}

/// What is asked of restic to get back what is at `path` in a share.
pub(super) fn restore(server: &Invitation, version: &str, path: &str) -> Vec<String> {
    let mut args = restic(server);
    let path = path.trim_matches('/');
    // It opens folders only: of a file, the one it is in, and that file of it.
    let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
    let from = match folder {
        "" => format!("{version}:{SHARE}"),
        folder => format!("{version}:{SHARE}/{folder}"),
    };
    args.extend(
        [
            "restore",
            "--no-lock",
            "--no-cache",
            // The disk of a virtual machine takes what is in it, not its size.
            "--sparse",
            // Notes of the shares' own, which only the system may write.
            "--exclude-xattr=trusted.*",
            "--exclude-xattr=security.*",
        ]
        .map(String::from),
    );
    if !name.is_empty() {
        let mut only = String::from("--include=/");
        for c in name.chars() {
            // These stand for others in what restic takes.
            if matches!(c, '*' | '?' | '[' | ']' | '\\') {
                only.push('\\');
            }
            only.push(c);
        }
        args.push(only);
    }
    args.push(format!("--target={TARGET}"));
    args.push("--".into());
    args.push(from);
    args
}

/// Whether `path` stays in the share, and `version` is one's name.
fn restorable(version: &str, path: &str) -> Result<(), String> {
    if !(4..=64).contains(&version.len()) || !version.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err("there is no such version".into());
    }
    let odd = |p: &str| p == ".." || p == "." || p.chars().any(char::is_control);
    if path.split('/').any(odd) {
        return Err("give the file or folder as it is named in the share".into());
    }
    Ok(())
}

/// The versions in what `restic snapshots --json` says, the newest first.
fn versions_in(text: &str) -> Result<Vec<Version>, String> {
    let all: Vec<Value> =
        serde_json::from_str(text.trim()).map_err(|_| "its answer was not understood")?;
    let mut found: Vec<Version> = all
        .iter()
        .filter_map(|v| {
            let number = |k: &str| v["summary"][k].as_u64().unwrap_or(0);
            let tags = v["tags"].as_array().into_iter().flatten();
            let share = tags
                .filter_map(|t| t.as_str()?.strip_prefix("share="))
                .next()?;
            Some(Version {
                id: v["short_id"].as_str()?.to_string(),
                share: share.to_string(),
                time: v["time"].as_str()?.to_string(),
                bytes: number("total_bytes_processed"),
                files: number("total_files_processed"),
                part: v["hostname"].as_str().is_some_and(|h| h.ends_with(PART)),
            })
        })
        .collect();
    found.reverse();
    Ok(found)
}

/// Said of a share that the copies of other servers are kept in. Two servers that
/// send to each other would send each other's copies of their own copies, more
/// each time.
pub(super) fn copies_of_others(share: &str) -> String {
    format!(
        "share {share} has the copies of other servers in it, which are not sent on: they belong \
         in a share of their own"
    )
}

impl Sending {
    /// Whether the copies of other servers are kept in the share at `top`.
    pub(super) fn holds_copies(&self, top: &Path) -> bool {
        self.programs
            .host(&top.join(super::receiving::FOLDER))
            .exists()
    }

    /// With what is set kept in `config` (`None`: not managed), and how it
    /// went in `past`.
    pub fn new(config: Option<PathBuf>, past: Option<PathBuf>) -> Sending {
        Sending::with_programs(config, past, crate::docker::system_programs())
    }

    /// The same, with the system reached by `programs`.
    pub fn with_programs(
        config: Option<PathBuf>,
        past_file: Option<PathBuf>,
        programs: Box<dyn Programs>,
    ) -> Sending {
        let past = past_file.as_deref().and_then(crate::record::load);
        Sending {
            config,
            past_file,
            programs,
            change: Mutex::default(),
            past: Mutex::new(past.unwrap_or_default()),
            running: Mutex::default(),
            asked: Mutex::default(),
            knows: super::finding::is_there,
        }
    }

    /// Whether it is there at all.
    pub fn managed(&self) -> bool {
        self.config.is_some()
    }

    /// Asks for the copy of `share` to a server to be sent now.
    pub fn ask_for(&self, share: &str, to: &str) -> Result<String, String> {
        let kept = self.kept();
        let copy = kept.copies.iter().find(|c| c.share == share && c.to == to);
        let copy = copy.ok_or_else(|| format!("share {share} is not sent there"))?;
        if self.running.lock().unwrap().contains(&name_of(share, to)) {
            return Err(format!("share {share} is being sent already"));
        }
        let mut asked = self.asked.lock().unwrap();
        if !asked.contains(copy) {
            asked.push(copy.clone());
        }
        Ok(if busy(&self.running.lock().unwrap(), to) {
            format!("share {share} is sent after the one that is being sent there now")
        } else {
            format!("share {share} is being sent")
        })
    }

    /// Asks for `copy` again, whose server takes another one now.
    pub fn ask_again(&self, copy: Copy) {
        let mut asked = self.asked.lock().unwrap();
        if !asked.contains(&copy) {
            asked.push(copy);
        }
    }

    /// Those asked for, which are not any more.
    pub fn asked(&self) -> Vec<Copy> {
        std::mem::take(&mut self.asked.lock().unwrap())
    }

    pub(super) fn kept(&self) -> Kept {
        let Some(file) = &self.config else {
            return Kept::default();
        };
        let mut kept: Kept = crate::record::load(file).unwrap_or_default();
        if let Some(k) = crate::record::load::<KeptKey>(&file.with_file_name(KEY_FILE)) {
            (kept.key, kept.noted) = (Some(k.key), k.noted);
        }
        kept
    }

    fn save(&self, kept: &Kept) -> Result<(), String> {
        let file = self.config.as_deref().ok_or(NOT_MANAGED)?;
        let write = |file: &Path, text: Vec<u8>| {
            crate::record::save(file, &text).map_err(|e| format!("{}: {e}", file.display()))
        };
        if let Some(key) = &kept.key {
            let at = file.with_file_name(KEY_FILE);
            let key = KeptKey {
                key: key.clone(),
                noted: kept.noted,
            };
            if crate::record::load(&at).as_ref() != Some(&key) {
                write(&at, serde_json::to_vec_pretty(&key).expect("serialises"))?;
            }
        }
        write(file, serde_json::to_vec_pretty(kept).expect("serialises"))
    }

    /// How it is.
    pub fn info(&self, now: Local) -> SendingInfo {
        let kept = self.kept();
        let past = self.past.lock().unwrap();
        let running = self.running.lock().unwrap();
        let copies = kept.copies.into_iter().map(|copy| {
            let name = name_of(&copy.share, &copy.to);
            let known = past.get(&name).cloned().unwrap_or_default();
            let next = || crate::plans::next(&copy.days, &copy.at, known.day, now);
            CopyInfo {
                running: running.contains(&name),
                next_in_days: if copy.paused { None } else { next() },
                runs: known.runs,
                copy,
            }
        });
        let servers = kept.servers.into_iter().map(|s| ServerInfo {
            name: s.name,
            label: s.server,
            addresses: s.addresses,
        });
        SendingInfo {
            key: kept.key.is_some(),
            key_noted: kept.noted,
            servers: servers.collect(),
            copies: copies.collect(),
        }
    }

    /// The key, made if there is none, to be written down.
    pub fn key(&self) -> Result<String, String> {
        self.config.as_ref().ok_or(NOT_MANAGED)?;
        let _one = self.change.lock().unwrap();
        let mut kept = self.kept();
        if let Some(key) = kept.key {
            return Ok(key);
        }
        if !kept.servers.is_empty() {
            return Err(NO_KEY_HERE.into());
        }
        let key = Key::new().text().to_string();
        kept.key = Some(key.clone());
        self.save(&kept)?;
        Ok(key)
    }

    /// Someone typed the key: the one there is, as proof that it was written
    /// down; or, on a server that sends nothing yet, that of an earlier one,
    /// whose copies can be read then.
    pub fn enter_key(&self, typed: &str) -> Result<String, String> {
        self.config.as_ref().ok_or(NOT_MANAGED)?;
        let typed = Key::read(typed)?;
        let _one = self.change.lock().unwrap();
        let mut kept = self.kept();
        let same = kept.key.as_deref() == Some(typed.text());
        // Without one here (settings that came back from another computer), the
        // servers will say whether it is the right one.
        if !same && kept.key.is_some() && !kept.servers.is_empty() {
            return Err(
                "this is not the key of this server's copies: compare it with what you wrote \
                 down"
                    .into(),
            );
        }
        kept.key = Some(typed.text().to_string());
        kept.noted = true;
        self.save(&kept)?;
        Ok(if same {
            "that is the key: keep it where a fire here does not reach it".into()
        } else {
            "this server uses that key now, and can read the copies made with it".into()
        })
    }

    /// The address the other server is really at, as a number.
    pub(super) fn reach(&self, server: &Invitation) -> Result<std::net::IpAddr, String> {
        super::finding::find(server, self.knows)
    }

    /// Puts what a unit needs for `server` in a folder of its own.
    pub(super) fn give(
        &self,
        server: &Invitation,
        at: std::net::IpAddr,
        key: &str,
    ) -> Result<Given, String> {
        let name = format!("{RUN}/mirror-{}", super::hex(&super::random::<6>()));
        let given = Given {
            dir: self.programs.host(Path::new(&name)),
            name,
        };
        let certificate = server
            .certificate_pem()
            .ok_or("the certificate kept of it is damaged: ask for a new invitation")?;
        // Not on a command line, nor in the unit's settings, which everyone
        // here may read.
        let login = format!(
            "RESTIC_REST_USERNAME={}\nRESTIC_REST_PASSWORD={}\n",
            server.name, server.password
        );
        let hosts = format!("127.0.0.1 localhost\n{at} {CERTIFICATE_NAME}\n");
        for (file, text) in [
            ("hosts", hosts),
            ("certificate.pem", certificate),
            ("key", format!("{key}\n")),
            ("login", login),
        ] {
            let path = given.dir.join(file);
            crate::record::save(&path, text.as_bytes())
                .map_err(|e| format!("{}/{file}: {e}", given.name))?;
            let _ = std::fs::remove_file(crate::record::tmp_of(&path));
        }
        Ok(given)
    }

    /// What `systemd-run` is told of a unit, but for the command in it.
    pub(super) fn unit(given: &Given, powers: &str, more: &[String]) -> Vec<String> {
        let mut args: Vec<String> = ["--pipe", "--wait", "--collect", "--quiet"]
            .map(String::from)
            .to_vec();
        args.extend(SANDBOX.iter().map(|p| format!("--property={p}")));
        args.push(format!("--property=CapabilityBoundingSet={powers}"));
        // What is got back is as it was, also a program that runs as its owner.
        if powers != WRITES {
            args.push("--property=RestrictSUIDSGID=yes".into());
        }
        let dir = &given.name;
        args.push(format!("--property=EnvironmentFile={dir}/login"));
        args.push(format!(
            "--property=BindReadOnlyPaths={dir} {dir}/hosts:/etc/hosts"
        ));
        args.push(format!("--setenv=RESTIC_PASSWORD_FILE={dir}/key"));
        args.push(format!("--setenv=RESTIC_CACERT={dir}/certificate.pem"));
        args.extend_from_slice(more);
        args.push("--".into());
        args
    }

    /// Asks restic something short, without anything of the array.
    fn ask(&self, given: &Given, server: &Invitation, what: &[&str]) -> Result<String, String> {
        // It tries for a quarter of an hour what cannot work, such as another
        // certificate.
        let mut args = Sending::unit(given, "", &["--property=RuntimeMaxSec=90".into()]);
        args.extend(restic(server));
        args.push("--no-cache".into());
        args.extend(what.iter().map(|w| w.to_string()));
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        self.programs.run("systemd-run", &args)
    }

    fn need_restic(&self, packages: &Packages) -> Result<(), String> {
        let there = packages.info().packages;
        if !there.iter().any(|p| p.package.name == PACKAGE && p.active) {
            packages.install(PACKAGE)?;
        }
        Ok(())
    }

    /// Accepts another server's invitation: it is reached, and made ready to
    /// take copies in.
    pub fn accept(&self, packages: &Packages, text: &str) -> Result<String, String> {
        self.config.as_ref().ok_or(NOT_MANAGED)?;
        let server = Invitation::read(text)?;
        let had_one = self.kept().key.is_some();
        let key = self.key()?;
        self.need_restic(packages)?;
        let done = self.make_ready(server, &key);
        if done.is_err() && !had_one {
            self.forget_new_key();
        }
        done
    }

    /// The key that was made for a server that did not take it: nobody has
    /// seen it, and that of an earlier server may be entered instead.
    fn forget_new_key(&self) {
        let _one = self.change.lock().unwrap();
        let kept = self.kept();
        if let Some(file) = &self.config
            && kept.servers.is_empty()
            && !kept.noted
        {
            let key = file.with_file_name(KEY_FILE);
            let _ = std::fs::remove_file(crate::record::tmp_of(&key));
            let _ = std::fs::remove_file(key);
        }
    }

    fn make_ready(&self, server: Invitation, key: &str) -> Result<String, String> {
        let _one = self.change.lock().unwrap();
        let mut kept = self.kept();
        let label = server.server.clone();
        // One made again for the same place has a new password: what is sent
        // there stays planned.
        let known = kept.servers.iter().position(|s| s.name == server.name);
        if known.is_some_and(|n| kept.servers[n].password == server.password) {
            return Err(format!("this invitation of {label} was accepted already"));
        }
        if known.is_none() && kept.servers.len() >= MOST {
            return Err(format!("at most {MOST} servers can take copies"));
        }
        let given = self.give(&server, self.reach(&server)?, key)?;
        let done = match self.ask(&given, &server, &["cat", "config"]) {
            Ok(_) => "it has copies made with this key already",
            Err(e) if code_in(&e) == Some(NOTHING_THERE) => {
                self.ask(&given, &server, &["init"])
                    .map_err(|e| format!("{label}: {}", plainer(&e)))?;
                "it is ready to take copies in"
            }
            Err(e) if code_in(&e) == Some(OTHER_KEY) => {
                return Err(format!(
                    "{label} has copies made with another key: enter that key first"
                ));
            }
            Err(e) => return Err(format!("{label}: {}", plainer(&e))),
        };
        match known {
            Some(n) => kept.servers[n] = server,
            None => kept.servers.push(server),
        }
        self.save(&kept)?;
        Ok(format!("{label}: {done}"))
    }

    /// Forgets a server, and what is sent to it. What is there stays there.
    pub fn forget(&self, name: &str) -> Result<String, String> {
        self.config.as_ref().ok_or(NOT_MANAGED)?;
        let _one = self.change.lock().unwrap();
        let mut kept = self.kept();
        let at = kept.servers.iter().position(|s| s.name == name);
        let server = kept.servers.remove(at.ok_or("there is no such server")?);
        kept.copies.retain(|c| c.to != name);
        self.save(&kept)?;
        Ok(format!(
            "nothing is sent to {} any more: the copies there stay until they are deleted there",
            server.server
        ))
    }

    /// Keeps `copy`, in place of the one of this share to this server.
    pub fn plan(&self, mut copy: Copy, shares: &[String], now: Local) -> Result<String, String> {
        self.config.as_ref().ok_or(NOT_MANAGED)?;
        copy.check()?;
        let _one = self.change.lock().unwrap();
        let mut kept = self.kept();
        if !kept.noted {
            return Err(
                "write the key down and type it in first: without it nobody can read the \
                 copies, not even you"
                    .into(),
            );
        }
        if !shares.contains(&copy.share) {
            return Err(format!("there is no share {}", copy.share));
        }
        let server = kept.servers.iter().find(|s| s.name == copy.to);
        let label = server.ok_or("there is no such server")?.server.clone();
        kept.copies
            .retain(|c| (&c.share, &c.to) != (&copy.share, &copy.to));
        if kept.copies.len() >= MOST {
            return Err(format!("at most {MOST} copies are sent"));
        }
        {
            // The first turn is the next one to come, also after it changed.
            let mut past = self.past.lock().unwrap();
            let at = crate::cache::parse_time(&copy.at)?;
            let known = past.entry(name_of(&copy.share, &copy.to)).or_default();
            known.day = if now.time >= at { now.day } else { now.day - 1 };
            // Nothing there is a month old before then: a look at the other
            // server's second door would take a minute each time.
            if known.removed == 0 {
                known.removed = crate::record::now();
            }
            self.keep_past(&past);
        }
        let words = format!("share {} is sent to {label} at {}", copy.share, copy.at);
        kept.copies.push(copy);
        kept.copies.sort_by_key(|c| c.share.to_lowercase());
        self.save(&kept)?;
        Ok(words)
    }

    /// Sends a share to a server no more.
    pub fn unplan(&self, share: &str, to: &str) -> Result<String, String> {
        self.config.as_ref().ok_or(NOT_MANAGED)?;
        let _one = self.change.lock().unwrap();
        let mut kept = self.kept();
        let before = kept.copies.len();
        kept.copies
            .retain(|c| (c.share.as_str(), c.to.as_str()) != (share, to));
        if kept.copies.len() == before {
            return Err(format!("share {share} is not sent there"));
        }
        self.save(&kept)?;
        Ok(format!(
            "share {share} is not sent any more: the copies there stay"
        ))
    }

    pub(super) fn keep_past(&self, past: &BTreeMap<String, Past>) {
        if let Some(file) = &self.past_file {
            let text = serde_json::to_vec_pretty(past).expect("serialises");
            if let Err(e) = crate::record::save(file, &text) {
                eprintln!("paritasd: {}: {e}", file.display());
            }
        }
    }

    /// Checks what is to be got back, before a job is made of it.
    pub fn check_restore(&self, to: &str, version: &str, path: &str) -> Result<(), String> {
        self.config.as_ref().ok_or(NOT_MANAGED)?;
        if !self.kept().servers.iter().any(|s| s.name == to) {
            return Err("there is no such server".into());
        }
        restorable(version, path)
    }

    /// The versions a server has, of `share` or of every one, the newest first.
    pub fn versions(&self, share: Option<&str>, to: &str) -> Result<Vec<Version>, String> {
        let kept = self.kept();
        let server = kept.servers.iter().find(|s| s.name == to);
        let server = server.ok_or("there is no such server")?;
        let key = kept.key.as_deref().ok_or("there is no key")?;
        let given = self.give(server, self.reach(server)?, key)?;
        let text = self.ask(&given, server, &["snapshots", "--no-lock"]);
        let mut all = versions_in(&text.map_err(|e| plainer(&e))?)?;
        all.retain(|v| share.is_none_or(|s| v.share == s));
        Ok(all)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[derive(Default)]
    struct Seen {
        ran: Vec<String>,
        /// What a unit was given, the last time.
        given: BTreeMap<String, String>,
        /// The repository's key, once it was made.
        repository: Option<String>,
    }

    /// A system in a folder, with a restic that knows one repository.
    struct Fake {
        root: PathBuf,
        seen: Arc<Mutex<Seen>>,
    }

    impl Programs for Fake {
        fn run(&self, program: &str, args: &[&str]) -> Result<String, String> {
            let seen = &mut *self.seen.lock().unwrap();
            let line = format!("{program} {}", args.join(" "));
            let key = args
                .iter()
                .find_map(|a| a.strip_prefix("--setenv=RESTIC_PASSWORD_FILE="));
            if let Some(key) = key {
                let dir = self.host(Path::new(key)).parent().unwrap().to_path_buf();
                let files = std::fs::read_dir(dir).unwrap().flatten();
                seen.given = files
                    .map(|e| {
                        let text = std::fs::read_to_string(e.path()).unwrap();
                        (e.file_name().to_string_lossy().into_owned(), text)
                    })
                    .collect();
            }
            seen.ran.push(line.clone());
            let exit = |code: i64, m: &str| {
                Err(format!(
                    r#"{{"message_type":"exit_error","code":{code},"message":"Fatal: {m}"}}"#
                ))
            };
            let key = seen.given.get("key").cloned().unwrap_or_default();
            if line.ends_with("cat config") {
                return match &seen.repository {
                    None => exit(10, "repository does not exist"),
                    Some(k) if *k != key => exit(12, "wrong password or no key found"),
                    Some(_) => Ok("{}".into()),
                };
            }
            if line.ends_with(" init") {
                seen.repository = Some(key);
            }
            Ok(String::new())
        }
        fn write(&self, _: &Path, _: &str) -> Result<(), String> {
            unreachable!()
        }
        fn host(&self, path: &Path) -> PathBuf {
            self.root.join(path.strip_prefix("/").unwrap_or(path))
        }
        fn mounted(&self, _: &Path) -> bool {
            true
        }
        fn free(&self, _: &Path) -> Option<u64> {
            None
        }
    }

    struct Rig {
        s: Sending,
        seen: Arc<Mutex<Seen>>,
        root: PathBuf,
        /// Stands for the other server: something answers on its port.
        answers: std::net::TcpListener,
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    fn rig(name: &str) -> Rig {
        let name = format!("paritas-sending-{name}-{}", std::process::id());
        let root = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&root);
        let seen = Arc::<Mutex<Seen>>::default();
        let fake = Fake {
            root: root.clone(),
            seen: seen.clone(),
        };
        let (config, past) = (root.join("stick/sending.json"), root.join("past.json"));
        let mut s = Sending::with_programs(Some(config), Some(past), Box::new(fake));
        // What answers there is no server with a certificate.
        s.knows = |_, at| {
            let there = std::net::TcpStream::connect(at);
            there.map(drop).map_err(|e| e.to_string())
        };
        Rig {
            s,
            seen,
            root,
            answers: std::net::TcpListener::bind("127.0.0.1:0").unwrap(),
        }
    }

    impl Rig {
        fn invitation(&self) -> Invitation {
            Invitation {
                addresses: vec!["127.0.0.1".into()],
                port: self.answers.local_addr().unwrap().port(),
                ..super::super::tests::invitation()
            }
        }
    }

    const NOW: Local = Local {
        day: 20_812,
        time: (12, 0),
    };

    #[test]
    fn a_server_is_made_ready_once() {
        let rig = rig("ready");
        let i = rig.invitation();
        let key = rig.s.key().unwrap();
        assert_eq!(rig.s.key().unwrap(), key, "the same each time");
        let done = rig.s.make_ready(i.clone(), &key).unwrap();
        assert_eq!(done, "attic: it is ready to take copies in");
        let again = rig.s.make_ready(i.clone(), &key).unwrap_err();
        assert!(again.contains("already"));
        {
            let seen = rig.seen.lock().unwrap();
            let line = seen.ran.iter().find(|l| l.ends_with(" init")).unwrap();
            // Who looks at the programs that run learns neither key nor login.
            for secret in [&key, &i.password, &i.certificate] {
                assert!(!line.contains(secret.as_str()));
            }
            let at = format!("https://mirror.paritas.internal:{}/{}/", i.port, i.name);
            assert!(line.contains(&at));
            assert_eq!(seen.given["key"].trim(), key);
            assert!(seen.given["login"].contains(&format!("PASSWORD={}\n", i.password)));
            assert!(seen.given["hosts"].contains("127.0.0.1 mirror.paritas.internal\n"));
            assert_eq!(seen.given["certificate.pem"], i.certificate_pem().unwrap());
            assert_eq!(seen.given.len(), 4);
        }
        // Nothing of it is left lying about.
        let left = std::fs::read_dir(rig.root.join("run/paritas")).unwrap();
        assert_eq!(left.count(), 0);
        // The same repository with another key.
        rig.s.forget(&i.name).unwrap();
        rig.s.enter_key(Key::new().text()).unwrap();
        let other = rig.s.key().unwrap();
        let why = rig.s.make_ready(i, &other).unwrap_err();
        assert!(why.contains("another key"), "{why}");
    }

    #[test]
    fn a_server_that_is_not_there_is_said_to_be_that() {
        let rig = rig("away");
        let mut i = rig.invitation();
        // A port that nothing listens on.
        i.port = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap().port()
        };
        let why = rig.s.make_ready(i, "k").unwrap_err();
        assert!(why.starts_with("attic is not reached"), "{why}");
        let ran = &rig.seen.lock().unwrap().ran;
        assert!(ran.is_empty(), "restic would try for long");
        assert!(rig.s.info(NOW).servers.is_empty());
    }

    #[test]
    fn nothing_is_sent_before_the_key_is_noted() {
        let rig = rig("noted");
        let i = rig.invitation();
        let key = rig.s.key().unwrap();
        rig.s.make_ready(i.clone(), &key).unwrap();
        let shares = ["media".to_string()];
        let copy = |share: &str, at: &str| Copy {
            share: share.into(),
            to: i.name.clone(),
            at: at.into(),
            ..Copy::default()
        };
        let why = rig.s.plan(copy("media", "02:30"), &shares, NOW);
        assert!(why.unwrap_err().contains("write the key down"));
        // Another key is not taken for it, now that copies are made with this.
        let why = rig.s.enter_key(Key::new().text()).unwrap_err();
        assert!(why.contains("not the key"), "{why}");
        assert!(!rig.s.info(NOW).key_noted);
        rig.s.enter_key(&key.to_lowercase()).unwrap();
        rig.s.plan(copy("media", "02:30"), &shares, NOW).unwrap();
        assert!(rig.s.plan(copy("none", "02:30"), &shares, NOW).is_err());
        assert!(rig.s.plan(copy("media", "25:00"), &shares, NOW).is_err());
        let info = rig.s.info(NOW);
        // Half past two is over for today.
        assert_eq!(info.copies.len(), 1);
        assert_eq!(info.copies[0].next_in_days, Some(1));
        // The key is in the file that is left out of settings sent elsewhere,
        // and in no other.
        let read = |name: &str| std::fs::read_to_string(rig.root.join("stick").join(name)).unwrap();
        assert!(read(KEY_FILE).contains(&key) && !read("sending.json").contains(&key));
        // What is shown has none of the secrets.
        let shown = serde_json::to_string(&info).unwrap();
        assert!(!shown.contains(&key) && !shown.contains(&i.password));
        assert!(rig.s.unplan("media", "other").is_err());
        rig.s.unplan("media", &i.name).unwrap();
        assert!(rig.s.info(NOW).copies.is_empty());
    }

    #[test]
    fn what_is_asked_of_restic() {
        let i = super::super::tests::invitation();
        let copy = Copy {
            share: "my films".into(),
            to: i.name.clone(),
            at: "02:30".into(),
            limit: Some(500),
            ..Copy::default()
        };
        let part = backup(&i, &copy, "tower", Some("/run/x/without"));
        assert!(part.contains(&"--host=tower, part".into()));
        assert!(part.contains(&"--exclude-file=/run/x/without".into()));
        let args = backup(&i, &copy, "tower", None);
        assert_eq!(args[0], "/usr/bin/restic");
        let rest = [
            "--json",
            "backup",
            "--ignore-inode",
            "--group-by=tags",
            "--option=rest.connections=2",
            "--host=tower",
            "--tag=share=my films",
            "--limit-upload=500",
            "/share",
        ];
        assert_eq!(args[2..], rest);
    }

    /// The shares are looked for in the system's `/mnt/user`: the server's own
    /// is empty.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_share_is_found_where_the_system_has_it() {
        use crate::control::{Request, Response};
        let mut rig = rig("where");
        let i = rig.invitation();
        let key = rig.s.key().unwrap();
        rig.s.make_ready(i.clone(), &key).unwrap();
        rig.s.enter_key(&key).unwrap();
        std::fs::create_dir_all(rig.root.join("mnt/user/my films")).unwrap();
        let s = std::mem::take(&mut rig.s);
        let s = Arc::new(s);
        let notifier =
            crate::notify::Notifier::new(rig.root.join("n.json"), rig.root.join("h.json"));
        let plan = |share: &str| {
            let copy = Copy {
                share: share.into(),
                to: i.name.clone(),
                at: "02:00".into(),
                ..Copy::default()
            };
            let (jobs, req) = (Default::default(), Request::SaveMirrorCopy { copy });
            let there = Some(Path::new("/mnt"));
            answer(&s, &Packages::default(), &jobs, &notifier, there, req).unwrap()
        };
        assert!(matches!(plan("my films"), Response::Done(_)));
        assert!(matches!(plan("music"), Response::Error(e) if e == "there is no share music"));
        // The one with the copies of others is not sent on, and what is sent
        // takes none in.
        std::fs::create_dir_all(s.programs.host(Path::new("/mnt/user/kept/Mirror Backups")))
            .unwrap();
        assert!(matches!(plan("kept"), Response::Error(e) if e.contains("of their own")));
        let take_in = |share: &str| {
            let settings = super::super::receiving::ReceivingSettings {
                enabled: true,
                share: share.into(),
                room: None,
            };
            let req = Request::SetMirrorReceiving { settings };
            answer(
                &s,
                &Packages::default(),
                &Default::default(),
                &notifier,
                None,
                req,
            )
        };
        assert!(matches!(take_in("my films"), Ok(Response::Error(e)) if e.contains("their own")));
        // Another share is not this one's to answer.
        assert!(take_in("kept").is_err());
    }

    /// Settings that were sent to another computer come back without the key.
    #[test]
    fn a_key_that_is_missing_is_entered_and_not_made_anew() {
        let rig = rig("missing");
        let i = rig.invitation();
        let key = rig.s.key().unwrap();
        rig.s.make_ready(i, &key).unwrap();
        rig.s.enter_key(&key).unwrap();
        std::fs::remove_file(rig.root.join("stick").join(KEY_FILE)).unwrap();
        assert!(rig.s.key().unwrap_err().contains("not here"));
        assert!(!rig.s.info(NOW).key);
        rig.s.enter_key(&key).unwrap();
        assert_eq!(rig.s.key().unwrap(), key);
        assert!(rig.s.info(NOW).key_noted);
        // One nobody has seen goes, with no server that knows it.
        let new = super::tests::rig("unseen");
        new.s.key().unwrap();
        new.s.forget_new_key();
        assert!(!new.s.info(NOW).key);
        rig.s.forget_new_key();
        assert!(rig.s.info(NOW).key);
    }

    /// The login ended there, and was made again.
    #[test]
    fn a_new_invitation_for_the_same_place_keeps_what_is_planned() {
        let rig = rig("again");
        let i = rig.invitation();
        let key = rig.s.key().unwrap();
        rig.s.make_ready(i.clone(), &key).unwrap();
        rig.s.enter_key(&key).unwrap();
        let copy = Copy {
            share: "media".into(),
            to: i.name.clone(),
            at: "02:00".into(),
            ..Copy::default()
        };
        rig.s.plan(copy, &["media".into()], NOW).unwrap();
        // The first weeks nothing is to be removed there, and it does not wait
        // for that after each copy.
        let past = rig.s.past.lock().unwrap().values().next().cloned();
        assert!(past.unwrap().removed > 0);
        let why = rig.s.make_ready(i.clone(), &key).unwrap_err();
        assert!(why.contains("accepted already"), "{why}");
        let new = Invitation {
            password: "another".into(),
            ..i
        };
        rig.s.make_ready(new.clone(), &key).unwrap();
        assert_eq!(rig.s.kept().servers, [new]);
        assert_eq!(rig.s.info(NOW).copies.len(), 1);
    }

    #[test]
    fn one_at_a_time_to_a_server() {
        let running = [name_of("my films", "m1"), name_of("m2", "m3")];
        assert!(busy(&running, "m1") && busy(&running, "m3"));
        // A share may be called as a server's login is.
        assert!(!busy(&running, "m2") && !busy(&[], "m1"));
    }

    #[test]
    fn old_versions_go_by_their_age() {
        let i = super::super::tests::invitation();
        let mut copy = Copy {
            share: "my films".into(),
            ..Copy::default()
        };
        assert_eq!(forget(&i, &copy), None, "all stay if nothing is said");
        copy.keep = Keep {
            daily: 30,
            weekly: 12,
            monthly: 24,
            ..Keep::default()
        };
        let args = forget(&i, &copy).unwrap();
        let rest = [
            "forget",
            "--group-by=tags",
            "--tag=share=my films",
            "--keep-within-daily=30d",
            "--keep-within-weekly=84d",
            "--keep-within-monthly=24m",
            "--keep-last=1",
        ];
        assert_eq!(args[3..], rest);
    }

    #[test]
    fn what_is_got_back() {
        let i = super::super::tests::invitation();
        let args = restore(&i, "5e6f2d59", "/my films/old/[one] *: \"two\"/");
        let end = [
            "--include=/\\[one\\] \\*: \"two\"",
            "--target=/target",
            "--",
            "5e6f2d59:/share/my films/old",
        ];
        assert_eq!(args[args.len() - 4..], end);
        let args = restore(&i, "5e6f2d59", "note.txt");
        assert_eq!(args.last().unwrap(), "5e6f2d59:/share");
        assert!(args.contains(&"--include=/note.txt".into()));
        let args = restore(&i, "5e6f2d59", "");
        assert_eq!(args.last().unwrap(), "5e6f2d59:/share");
        assert!(!args.iter().any(|a| a.starts_with("--include")));
        assert!(restorable("5e6f2d59", "a/b c/ü").is_ok());
        for (version, path) in [
            ("latest", ""),
            ("--help", ""),
            ("", ""),
            ("5e6f2d59", "../other"),
            ("5e6f2d59", "a/../../b"),
            ("5e6f2d59", "a\nb"),
        ] {
            assert!(restorable(version, path).is_err(), "{version} {path}");
        }
    }

    #[test]
    fn what_it_answers() {
        let text = r#"[
            {"time":"2026-12-25T09:50:03-06:00","short_id":"5e6f2d59","tags":["share=media"],"hostname":"tower, part",
             "summary":{"total_bytes_processed":10,"total_files_processed":2}},
            {"time":"2026-12-26T09:50:03-06:00","short_id":"7c5f0e5f","tags":["share=my=films"]},
            {"time":"2026-12-26T09:50:03-06:00","short_id":"00000000"}]"#;
        let v = versions_in(text).unwrap();
        assert_eq!((v[0].id.as_str(), v[1].files), ("7c5f0e5f", 2));
        // One that someone made with restic by hand is not of a share.
        assert_eq!((v.len(), v[0].share.as_str()), (2, "my=films"));
        assert_eq!((v[0].part, v[1].part), (false, true));
        assert!(versions_in("nothing").is_err());
        let told = |m: &str| {
            plainer(&format!(
                r#"{{"message_type":"exit_error","code":1,"message":"Fatal: {m}"}}"#
            ))
        };
        let why = told("unexpected HTTP response (401): 401 Unauthorized");
        assert!(why.contains("new invitation"), "{why}");
        let why = told("x509: certificate signed by unknown authority");
        assert!(why.contains("another certificate"), "{why}");
        let why = told("unexpected HTTP response (500): 500 Internal Server Error");
        assert!(why.contains("no more room"), "{why}");
        assert_eq!(told("something else"), "something else");
        // As restic 0.18 said them.
        let why = told("failed to find snapshot: no matching ID found for prefix \\\"00000000\\\"");
        assert!(why.contains("no such version"), "{why}");
        let why = told("path share/my films/no: not found");
        assert_eq!(why, "there is nothing called my films/no in that version");
        let ended = "Save(<data/1>) returned error, retrying after 1s: (507): 507 Insufficient \
                     Storage\n{\"message_type\":\"exit_error\",\"code\":130,\"message\":\"context canceled\"}";
        assert!(plainer(ended).contains("no more room"));
        assert_eq!(plainer("one\nFailed to start\n"), "Failed to start");
    }
}

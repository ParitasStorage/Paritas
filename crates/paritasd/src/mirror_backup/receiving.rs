//! Taking in the copies of other servers.
//!
//! `restic-rest-server` runs in a unit of its own that sees one folder of one
//! share, and its own certificate and logins. It only ever adds: a server that
//! was broken into cannot remove the copies it sent before. Each sending server
//! has a login that opens its own folder there and no other.
//!
//! A login is made with the invitation that carries it ([`Invitation`]). One
//! that nobody used within [`WAITS`] is forgotten.

mod removing;

use super::{Invitation, PACKAGE, PORT};
use crate::docker::Programs;
use crate::packages::Packages;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub use removing::REMOVING_PORT;

/// Where what is set is kept by default.
pub const DEFAULT_CONFIG: &str = "/etc/paritas/mirror-receiving.json";
/// The unit it runs in.
const UNIT: &str = "paritas-mirror-receiving.service";
/// What the unit is given: the certificate, its key and the logins.
const GIVEN: &str = "/run/paritas/mirror-receiving";
/// The folder in the share.
pub const FOLDER: &str = "Mirror Backups";
/// The name in the certificate, whatever address the server has: the sending
/// server knows it by this one.
pub const CERTIFICATE_NAME: &str = "mirror.paritas.internal";
/// How long an invitation is good for, in seconds.
pub const WAITS: u64 = 24 * 3600;
/// The most servers that send here.
const MOST: usize = 32;

/// Said where it is not managed.
pub const NOT_MANAGED: &str = "Mirror Backup is there on the Paritas OS only";

/// What the unit may do: little. It is root without any of its powers, as the
/// copies are root's.
const SANDBOX: [&str; 22] = [
    "NoNewPrivileges=yes",
    "CapabilityBoundingSet=",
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
    "RestrictSUIDSGID=yes",
    "RestrictNamespaces=yes",
    "RestrictAddressFamilies=AF_INET AF_INET6",
    "LockPersonality=yes",
    "UMask=0077",
    "InaccessiblePaths=-/etc/paritas -/boot -/var/lib/paritas -/etc/shadow",
    "TemporaryFileSystem=/mnt /run/paritas",
    "Nice=10",
    "Restart=on-failure",
    "RestartSec=5",
];

/// What is chosen.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ReceivingSettings {
    /// Whether copies are taken in.
    pub enabled: bool,
    /// The share they are kept in.
    pub share: String,
    /// The room for all of them together, in GiB, if it is limited.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub room: Option<u64>,
}

/// A server that sends here.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Sender {
    /// The login, and its folder's name.
    name: String,
    /// What it is called here.
    label: String,
    /// Its line in the list of logins.
    login: String,
    /// When it was invited.
    invited: u64,
    /// Whether its old copies may be removed.
    #[serde(default)]
    removes: bool,
    /// The last time that was done.
    #[serde(default)]
    door: removing::Door,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Kept {
    #[serde(flatten)]
    settings: ReceivingSettings,
    /// As PEM; made the first time.
    certificate: String,
    key: String,
    senders: Vec<Sender>,
}

/// A server that sends here, as shown.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SenderInfo {
    /// Its login, by which it is named in requests.
    pub name: String,
    /// What it is called.
    pub label: String,
    /// When it was invited, in seconds since 1970.
    pub invited: u64,
    /// Whether it has begun to send; an invitation still, if not.
    pub used: bool,
    /// When its last copy came, in seconds since 1970.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last: Option<u64>,
    /// Whether its old copies may be removed, once a month.
    #[serde(default)]
    pub removes: bool,
    /// Whether much was removed the last time, and the owner has to say if
    /// that was right.
    #[serde(default)]
    pub alarm: bool,
}

/// How it is.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReceivingInfo {
    /// What is chosen.
    pub settings: ReceivingSettings,
    /// Whether it takes copies in now.
    pub running: bool,
    /// Why not, if it should.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Who sends here, in the order they were invited.
    pub senders: Vec<SenderInfo>,
    /// The folders of copies whose server sends no more, by its login.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub left: Vec<String>,
}

/// Takes the copies in.
pub struct Receiving {
    config: Option<PathBuf>,
    programs: Box<dyn Programs>,
    /// What went wrong last; held while something is changed.
    error: Mutex<Option<String>>,
    /// When it was last tidied.
    tidied: std::sync::atomic::AtomicU64,
    /// Held during what takes long with the copies; before `error`, if both.
    work: Mutex<()>,
    /// Whether the shares are to be unmounted, or are.
    stopped: std::sync::atomic::AtomicBool,
    /// How many wait for that work to end.
    hurry: std::sync::atomic::AtomicUsize,
}

impl std::fmt::Debug for Receiving {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Receiving")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

impl Default for Receiving {
    fn default() -> Receiving {
        Receiving::new(None)
    }
}

/// A certificate for [`CERTIFICATE_NAME`] and its key, as PEM.
pub(super) fn make_certificate() -> Result<(String, String), String> {
    let key = rcgen::KeyPair::generate().map_err(|e| e.to_string())?;
    let mut params = rcgen::CertificateParams::new(vec![CERTIFICATE_NAME.to_string()])
        .map_err(|e| e.to_string())?;
    params
        .distinguished_name
        .push(rcgen::DnType::CommonName, "Paritas Mirror Backup");
    let cert = params.self_signed(&key).map_err(|e| e.to_string())?;
    Ok((cert.pem(), key.serialize_pem()))
}

/// A certificate's bytes, of its PEM.
pub(super) fn der(pem: &str) -> Result<Vec<u8>, String> {
    let (_, block) = x509_parser::pem::parse_x509_pem(pem.as_bytes())
        .map_err(|_| "the certificate kept for Mirror Backup is damaged".to_string())?;
    Ok(block.contents)
}

fn label_ok(label: &str) -> Result<String, String> {
    let label = label.trim();
    if label.is_empty() || label.chars().count() > 64 || label.chars().any(char::is_control) {
        return Err("give the other server a name of up to 64 characters".into());
    }
    Ok(label.to_string())
}

/// Where another server may reach this one: the addresses of its network cards,
/// and those it has in a Tailscale network.
fn addresses(ip_json: &str, tailscale: Vec<String>) -> Vec<String> {
    let cards = crate::system::interfaces_in(ip_json);
    let mut out: Vec<String> = cards.into_iter().flat_map(|i| i.addresses).collect();
    out.extend(tailscale);
    for a in &mut out {
        a.truncate(a.find('/').unwrap_or(a.len()));
    }
    // Good on their own cable only, or (fec0) given up long ago.
    let here = |a: &str| {
        ["fe80:", "fec0:", "169.254."]
            .iter()
            .any(|p| a.starts_with(p))
    };
    out.retain(|a| !here(a));
    // Short ones first: IPv4, which more routers get right.
    out.sort_by_key(|a| a.contains(':'));
    let mut seen = std::collections::BTreeSet::new();
    out.retain(|a| seen.insert(a.clone()));
    out.truncate(16);
    out
}

/// Answers a request about copies that are taken in, or gives it back.
/// `mount_root` is where the disks are mounted, if they are.
pub fn answer(
    receiving: &Receiving,
    packages: &Packages,
    tailscale: &crate::tailscale::Tailscale,
    mount_root: Option<&Path>,
    req: crate::control::Request,
) -> Result<crate::control::Response, Box<crate::control::Request>> {
    use crate::control::{Request, Response};
    let shares = mount_root
        .unwrap_or(Path::new(crate::fs::DEFAULT_MOUNT_ROOT))
        .join(crate::shares::USER_DIR);
    let done = |r: Result<String, String>| match r {
        Ok(m) => Response::Done(m),
        Err(e) => Response::Error(e),
    };
    Ok(match req {
        Request::MirrorReceiving => Response::MirrorReceiving(receiving.info(&shares)),
        Request::SetMirrorReceiving { settings } => {
            done(receiving.set(packages, settings, &shares))
        }
        Request::InviteMirror {
            label,
            again,
            removes,
        } => {
            let again = again.as_deref().map(|name| (name, shares.as_path()));
            let args = ["-d", "-j", "address", "show"];
            let found = receiving.programs.run("ip", &args).unwrap_or_default();
            let at = addresses(&found, tailscale.info().addresses);
            let name = std::fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default();
            match receiving.invite(
                &label,
                again,
                removes,
                name.trim(),
                at,
                crate::record::now(),
            ) {
                Ok(text) => Response::MirrorInvitation(text),
                Err(e) => Response::Error(e),
            }
        }
        Request::EndMirror { name, delete } => done(receiving.end(&name, delete, &shares)),
        Request::LetMirrorRemove { name, removes } => done(receiving.let_remove(&name, removes)),
        Request::SettleMirror { name, bring_back } => {
            done(receiving.settle(&name, bring_back, &receiving.tops(mount_root)))
        }
        // Its program stays while it is on.
        Request::RemovePackage { name } if name == PACKAGE && receiving.kept().settings.enabled => {
            Response::Error(
                "copies of other servers are taken in: turn that off first (paritas mirror \
                 receive off)"
                    .into(),
            )
        }
        other => return Err(Box::new(other)),
    })
}

impl Receiving {
    /// With what is set kept in `config` (`None`: not managed).
    pub fn new(config: Option<PathBuf>) -> Receiving {
        Receiving::with_programs(config, crate::docker::system_programs())
    }

    /// The same, with the system reached by `programs`.
    pub fn with_programs(config: Option<PathBuf>, programs: Box<dyn Programs>) -> Receiving {
        Receiving {
            config,
            programs,
            error: Mutex::new(None),
            tidied: Default::default(),
            work: Default::default(),
            stopped: Default::default(),
            hurry: Default::default(),
        }
    }

    fn kept(&self) -> Kept {
        self.config
            .as_deref()
            .and_then(crate::record::load)
            .unwrap_or_default()
    }

    fn save(&self, kept: &Kept) -> Result<(), String> {
        let file = self.config.as_deref().ok_or(NOT_MANAGED)?;
        let text = serde_json::to_vec_pretty(kept).expect("serialises");
        crate::record::save(file, &text).map_err(|e| format!("{}: {e}", file.display()))
    }

    fn active(&self) -> bool {
        self.programs
            .run("systemctl", &["is-active", "--quiet", UNIT])
            .is_ok()
    }

    /// The folder of the copies in its share, of those mounted in `shares`.
    fn folder(settings: &ReceivingSettings, shares: &Path) -> PathBuf {
        shares.join(&settings.share).join(FOLDER)
    }

    /// Whether this one has begun: its repository is there.
    fn used(&self, kept: &Kept, sender: &Sender, shares: &Path) -> bool {
        let folder = Receiving::folder(&kept.settings, shares).join(&sender.name);
        self.programs.host(&folder.join("config")).exists()
    }

    /// When the last copy came: each is a file there.
    fn last(&self, kept: &Kept, sender: &Sender, shares: &Path) -> Option<u64> {
        let folder = Receiving::folder(&kept.settings, shares).join(&sender.name);
        let there = std::fs::read_dir(self.programs.host(&folder.join("snapshots"))).ok()?;
        let times = there.flatten().filter_map(|e| {
            let at = e.metadata().ok()?.modified().ok()?;
            let since = at.duration_since(std::time::UNIX_EPOCH).ok()?;
            Some(since.as_secs())
        });
        times.max()
    }

    /// The folders of copies that no server sends to any more.
    fn left(&self, kept: &Kept, shares: &Path) -> Vec<String> {
        if kept.settings.share.is_empty() {
            return Vec::new();
        }
        let folder = self
            .programs
            .host(&Receiving::folder(&kept.settings, shares));
        let there = std::fs::read_dir(folder).into_iter().flatten().flatten();
        let mut left: Vec<String> = there
            .filter(|e| e.path().join("config").is_file())
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|n| !kept.senders.iter().any(|s| s.name == *n))
            .collect();
        left.sort();
        left
    }

    /// How it is. `shares` is where the shares are mounted.
    pub fn info(&self, shares: &Path) -> ReceivingInfo {
        let kept = self.kept();
        ReceivingInfo {
            left: self.left(&kept, shares),
            running: kept.settings.enabled && self.active(),
            error: self.error.lock().unwrap().clone(),
            senders: kept
                .senders
                .iter()
                .map(|s| SenderInfo {
                    name: s.name.clone(),
                    label: s.label.clone(),
                    invited: s.invited,
                    used: self.used(&kept, s, shares),
                    last: self.last(&kept, s, shares),
                    removes: s.removes,
                    alarm: s.door.alarm,
                })
                .collect(),
            settings: kept.settings,
        }
    }

    /// Writes the logins where the program reads them, and has it do so: by
    /// itself it looks every half minute, in which one that has ended would
    /// still be good.
    fn give_logins(&self, kept: &Kept) -> Result<(), String> {
        let list: String = kept.senders.iter().map(|s| s.login.as_str()).collect();
        self.give("logins", list.as_bytes())?;
        if self.active() {
            let hup = ["kill", "--signal=HUP", UNIT];
            self.programs.run("systemctl", &hup)?;
        }
        Ok(())
    }

    fn give(&self, name: &str, bytes: &[u8]) -> Result<(), String> {
        let file = self.programs.host(&Path::new(GIVEN).join(name));
        crate::record::save(&file, bytes).map_err(|e| format!("{name}: {e}"))
    }

    /// What `systemd-run` is told of a unit that sees the copies in `folder`.
    fn unit(name: &str, folder: &Path) -> Vec<String> {
        let mut args: Vec<String> = vec![
            format!("--unit={name}"),
            "--collect".into(),
            "--quiet".into(),
            "--description=Paritas: Mirror Backup, copies of other servers".into(),
        ];
        args.extend(SANDBOX.iter().map(|p| format!("--property={p}")));
        // A folder with a space: quoted, for systemd.
        args.push(format!("--property=BindPaths=\"{}\"", folder.display()));
        args.push(format!("--property=BindReadOnlyPaths={GIVEN}"));
        args
    }

    /// The program in it, with the logins in the file `logins`.
    fn program(folder: &Path, port: u16, logins: &str) -> Vec<String> {
        vec![
            "/usr/bin/restic-rest-server".into(),
            "--private-repos".into(),
            "--tls".into(),
            format!("--listen=:{port}"),
            format!("--tls-cert={GIVEN}/certificate.pem"),
            format!("--tls-key={GIVEN}/key.pem"),
            format!("--htpasswd-file={GIVEN}/{logins}"),
            format!("--path={}", folder.display()),
        ]
    }

    fn run(&self, kept: &Kept, shares: &Path) -> Result<(), String> {
        let share = shares.join(&kept.settings.share);
        if !self.programs.mounted(&share) {
            return Err(format!(
                "the share {} is not there: copies are taken in once it is",
                kept.settings.share
            ));
        }
        let folder = Receiving::folder(&kept.settings, shares);
        // Root's alone: who may use the share has no business in there.
        self.programs.make_owned(&folder, 0, 0)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let private = std::fs::Permissions::from_mode(0o700);
            std::fs::set_permissions(self.programs.host(&folder), private)
                .map_err(|e| format!("{}: {e}", folder.display()))?;
        }
        self.give("certificate.pem", kept.certificate.as_bytes())?;
        self.give("key.pem", kept.key.as_bytes())?;
        self.give_logins(kept)?;
        let _ = self.programs.run("systemctl", &["stop", UNIT]);
        let _ = self.programs.run("systemctl", &["reset-failed", UNIT]);
        let mut args = Receiving::unit(UNIT, &folder);
        args.push("--".into());
        args.extend(Receiving::program(&folder, PORT, "logins"));
        args.push("--append-only".into());
        if let Some(room) = kept.settings.room {
            args.push(format!("--max-size={}", room << 30));
        }
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        self.programs.run("systemd-run", &args).map(drop)
    }

    /// Once the shares are mounted: takes copies in, if that is chosen.
    /// Returns what to tell the user, if it does not work.
    pub fn start(&self, shares: &Path) -> Option<String> {
        self.config.as_ref()?;
        self.stopped
            .store(false, std::sync::atomic::Ordering::SeqCst);
        let mut error = self.error.lock().unwrap();
        let kept = self.kept();
        if !kept.settings.enabled {
            return None;
        }
        *error = self.run(&kept, shares).err();
        error.clone()
    }

    /// Before the shares are unmounted.
    pub fn stop(&self) {
        self.stopped
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let _work = self.work.lock().unwrap();
        let _held = self.error.lock().unwrap();
        if self.config.is_none() {
            return;
        }
        if self.active() {
            let _ = self.programs.run("systemctl", &["stop", UNIT]);
        }
        self.shut();
    }

    /// Changes what is chosen, and turns it on or off.
    pub fn set(
        &self,
        packages: &Packages,
        mut settings: ReceivingSettings,
        shares: &Path,
    ) -> Result<String, String> {
        self.config.as_ref().ok_or(NOT_MANAGED)?;
        settings.share = settings.share.trim().to_string();
        if settings.room.is_some_and(|r| !(1..=1 << 30).contains(&r)) {
            return Err("give the room in GiB, 1 or more".into());
        }
        let mut error = self.error.lock().unwrap();
        let mut kept = self.kept();
        let moved = kept.settings.share != settings.share;
        let used = kept.senders.iter().any(|s| self.used(&kept, s, shares));
        if moved && (used || !self.left(&kept, shares).is_empty()) {
            return Err(format!(
                "there are copies in the share {} already: they are not moved. End those first, or \
                 keep the share",
                kept.settings.share
            ));
        }
        if !settings.enabled {
            kept.settings = settings;
            self.save(&kept)?;
            *error = None;
            self.shut();
            if self.active() {
                self.programs.run("systemctl", &["stop", UNIT])?;
            }
            return Ok("no copies are taken in any more: those that are there stay".into());
        }
        if settings.share.is_empty() || settings.share.contains(['/', '"', '\\']) {
            return Err("choose the share the copies are kept in".into());
        }
        let there = packages.info().packages;
        if !there.iter().any(|p| p.package.name == PACKAGE && p.active) {
            packages.install(PACKAGE)?;
        }
        if kept.certificate.is_empty() {
            (kept.certificate, kept.key) = make_certificate()?;
        }
        kept.settings = settings;
        self.run(&kept, shares)?;
        self.save(&kept)?;
        *error = None;
        Ok(format!(
            "copies are taken in, in the share {}",
            kept.settings.share
        ))
    }

    /// Invites a server, called `label` here: the text to carry to it.
    /// `server` is what this one is called, and `addresses` where it is reached.
    ///
    /// With `again`, the login of one that sent here before, it is that one's
    /// place: a new server there, after the old one was lost, can read what it
    /// sent, with its key. The old login ends with it.
    pub fn invite(
        &self,
        label: &str,
        again: Option<(&str, &Path)>,
        removes: bool,
        server: &str,
        addresses: Vec<String>,
        now: u64,
    ) -> Result<String, String> {
        self.config.as_ref().ok_or(NOT_MANAGED)?;
        let label = label_ok(label)?;
        let _held = self.error.lock().unwrap();
        let mut kept = self.kept();
        if !kept.settings.enabled {
            return Err("take copies in first".into());
        }
        let mut made = Invitation::new(server, addresses, PORT, &der(&kept.certificate)?);
        let mut door = removing::Door::default();
        if let Some((name, shares)) = again {
            let known = kept.senders.iter().any(|s| s.name == name);
            if !known && !self.left(&kept, shares).iter().any(|l| l == name) {
                return Err("there are no copies of such a server".into());
            }
            made.name = name.to_string();
            let old = kept.senders.iter().position(|s| s.name == name);
            // What there is to be said of its copies stays with them.
            door = old.map(|n| kept.senders.remove(n).door).unwrap_or_default();
            if door.open {
                self.shut();
            }
        }
        if kept.senders.len() >= MOST {
            return Err(format!("at most {MOST} servers can send here"));
        }
        made.check()?;
        kept.senders.push(Sender {
            name: made.name.clone(),
            label,
            login: made.login(),
            invited: now,
            removes,
            door,
        });
        self.save(&kept)?;
        self.give_logins(&kept)?;
        Ok(made.text())
    }

    /// Lets a server send no more. What it sent stays, unless `delete`.
    pub fn end(&self, name: &str, delete: bool, shares: &Path) -> Result<String, String> {
        self.config.as_ref().ok_or(NOT_MANAGED)?;
        let held = self.error.lock().unwrap();
        let mut kept = self.kept();
        let label = match kept.senders.iter().position(|s| s.name == name) {
            Some(at) => {
                let sender = kept.senders.remove(at);
                self.save(&kept)?;
                if sender.door.open {
                    self.shut();
                }
                self.give_logins(&kept)?;
                sender.label
            }
            // The copies of one that ended before.
            None if delete && self.left(&kept, shares).iter().any(|l| l == name) => name.into(),
            None => return Err("there is no such server".into()),
        };
        // It sends no more from here on; what takes long is waited for only now.
        drop(held);
        if delete {
            let _work = self.hold_off();
            let folder = Receiving::folder(&kept.settings, shares);
            for folder in [folder.join(name), folder.join(".before").join(name)] {
                match std::fs::remove_dir_all(self.programs.host(&folder)) {
                    Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                        return Err(format!("{}: {e}", folder.display()));
                    }
                    _ => {}
                }
            }
        }
        Ok(format!(
            "{label} sends no more{}",
            if delete {
                ", and its copies are deleted"
            } else {
                ""
            }
        ))
    }

    /// Now and then: forgets the invitations nobody used in time. Not while
    /// the share is away, as who has begun cannot be told then.
    pub fn tidy(&self, shares: &Path, now: u64) {
        use std::sync::atomic::Ordering::Relaxed;
        // It is asked every few seconds, and the settings are on the stick.
        let last = self.tidied.load(Relaxed);
        if self.config.is_none() || (last..last.saturating_add(600)).contains(&now) {
            return;
        }
        self.tidied.store(now, Relaxed);
        let _held = self.error.lock().unwrap();
        let mut kept = self.kept();
        if kept.senders.is_empty() || !self.programs.mounted(&shares.join(&kept.settings.share)) {
            return;
        }
        let stays: Vec<Sender> = kept
            .senders
            .iter()
            // One whose old copies were removed was used, even if all of it is
            // gone now: then it is needed to bring that back.
            .filter(|s| {
                let new = now < s.invited.saturating_add(WAITS);
                new || s.door.opened > 0 || self.used(&kept, s, shares)
            })
            .cloned()
            .collect();
        if stays.len() < kept.senders.len() {
            kept.senders = stays;
            if self.save(&kept).is_ok() {
                let _ = self.give_logins(&kept);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    /// A system in a folder: the share `safe` is mounted.
    struct Fake {
        root: PathBuf,
        ran: Arc<Mutex<Vec<String>>>,
    }

    impl Programs for Fake {
        fn run(&self, program: &str, args: &[&str]) -> Result<String, String> {
            let line = format!("{program} {}", args.join(" "));
            let ran = &mut *self.ran.lock().unwrap();
            let last = |w: &str| ran.iter().rposition(|l| l.contains(w));
            if line.contains("is-active") {
                let unit = args[args.len() - 1];
                let on = last(&format!("--unit={unit}")) > last(&format!("stop {unit}"));
                return on.then(String::new).ok_or_else(|| "inactive".into());
            }
            ran.push(line);
            Ok(String::new())
        }
        fn write(&self, _: &Path, _: &str) -> Result<(), String> {
            unreachable!()
        }
        fn host(&self, path: &Path) -> PathBuf {
            self.root.join(path.strip_prefix("/").unwrap_or(path))
        }
        fn make_owned(&self, path: &Path, _: u32, _: u32) -> Result<(), String> {
            std::fs::create_dir_all(self.host(path)).map_err(|e| e.to_string())
        }
        fn mounted(&self, point: &Path) -> bool {
            point.ends_with("safe") && self.host(point).exists()
        }
        fn free(&self, _: &Path) -> Option<u64> {
            None
        }
    }

    struct Rig {
        r: Receiving,
        root: PathBuf,
        ran: Arc<Mutex<Vec<String>>>,
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    const SHARES: &str = "/mnt/user";

    fn rig(name: &str) -> Rig {
        let name = format!("paritas-receiving-{name}-{}", std::process::id());
        let root = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("mnt/user/safe")).unwrap();
        let ran = Arc::<Mutex<Vec<String>>>::default();
        let fake = Fake {
            root: root.clone(),
            ran: ran.clone(),
        };
        let r = Receiving::with_programs(Some(root.join("stick/receiving.json")), Box::new(fake));
        // As `set` leaves it, which needs the package.
        let (certificate, key) = make_certificate().unwrap();
        let settings = ReceivingSettings {
            enabled: true,
            share: "safe".into(),
            room: Some(500),
        };
        let kept = Kept {
            settings,
            certificate,
            key,
            senders: Vec::new(),
        };
        r.save(&kept).unwrap();
        Rig { r, root, ran }
    }

    impl Rig {
        fn logins(&self) -> String {
            std::fs::read_to_string(self.root.join("run/paritas/mirror-receiving/logins")).unwrap()
        }
        fn invite(&self, label: &str, now: u64) -> Invitation {
            let at = vec!["192.0.2.7".to_string()];
            Invitation::read(&self.r.invite(label, None, true, "attic", at, now).unwrap()).unwrap()
        }
        /// As restic does with its first copy.
        fn begins(&self, i: &Invitation) -> PathBuf {
            let at = self.root.join("mnt/user/safe").join(FOLDER).join(&i.name);
            std::fs::create_dir_all(&at).unwrap();
            std::fs::write(at.join("config"), "x").unwrap();
            at
        }
    }

    #[test]
    fn where_it_is_reached() {
        let ip = r#"[
            {"ifname":"enp1s0","link_type":"ether","address":"x","operstate":"UP","addr_info":[
                {"family":"inet6","local":"2001:db8::7","prefixlen":64,"scope":"global"},
                {"family":"inet6","local":"fe80::1","prefixlen":64,"scope":"link"},
                {"family":"inet6","local":"fec0::7","prefixlen":64,"scope":"site"},
                {"family":"inet","local":"192.0.2.7","prefixlen":24,"scope":"global"}]},
            {"ifname":"docker0","link_type":"ether","linkinfo":{"info_kind":"bridge"},"addr_info":[
                {"family":"inet","local":"172.17.0.1","prefixlen":16,"scope":"global"}]}]"#;
        let at = addresses(ip, vec!["100.64.0.5".into(), "192.0.2.7".into()]);
        assert_eq!(at, ["192.0.2.7", "100.64.0.5", "2001:db8::7"]);
    }

    #[test]
    fn it_runs_with_little_in_sight() {
        let rig = rig("runs");
        let shares = Path::new(SHARES);
        assert!(!rig.r.info(shares).running);
        assert_eq!(rig.r.start(shares), None);
        assert!(rig.r.info(shares).running);
        let ran = rig.ran.lock().unwrap().clone();
        let line = ran.iter().find(|l| l.starts_with("systemd-run")).unwrap();
        for has in [
            "--append-only",
            "--private-repos",
            "--tls ",
            "--max-size=536870912000",
            "--property=CapabilityBoundingSet= ",
            "--property=BindPaths=\"/mnt/user/safe/Mirror Backups\"",
            "--path=/mnt/user/safe/Mirror Backups",
        ] {
            assert!(line.contains(has), "{has}: {line}");
        }
        rig.r.stop();
        assert!(!rig.r.info(shares).running);
        // Without its share it says why, and writes nothing into the place
        // where it belongs.
        std::fs::remove_dir_all(rig.root.join("mnt/user/safe")).unwrap();
        assert!(
            rig.r
                .start(shares)
                .unwrap()
                .contains("share safe is not there")
        );
        assert!(!rig.root.join("mnt/user/safe").exists());
        assert!(rig.r.info(shares).error.is_some());
    }

    #[test]
    fn who_is_invited_can_log_in_until_it_ends() {
        let rig = rig("invites");
        let shares = Path::new(SHARES);
        rig.r.start(shares);
        let (a, b) = (rig.invite("Ann's", 1000), rig.invite("Attic", 1000));
        assert_eq!(rig.logins(), a.login() + &b.login());
        // Neither the file kept nor the list has the passwords.
        let kept = std::fs::read_to_string(rig.root.join("stick/receiving.json")).unwrap();
        assert!(!kept.contains(&a.password) && !rig.logins().contains(&a.password));
        // It is the certificate the unit answers with.
        let given = rig
            .root
            .join("run/paritas/mirror-receiving/certificate.pem");
        let given = der(&std::fs::read_to_string(given).unwrap());
        assert_eq!(der(&a.certificate_pem().unwrap()), given);

        let at = rig.begins(&a);
        let info = rig.r.info(shares);
        let used: Vec<_> = info
            .senders
            .iter()
            .map(|s| (s.label.as_str(), s.used))
            .collect();
        assert_eq!(used, [("Ann's", true), ("Attic", false)]);

        // One nobody used is forgotten, but only when that can be told.
        rig.r.tidy(shares, 1000 + WAITS - 1);
        assert_eq!(rig.r.info(shares).senders.len(), 2);
        let (here, away) = (
            rig.root.join("mnt/user/safe"),
            rig.root.join("mnt/user/away"),
        );
        std::fs::rename(&here, &away).unwrap();
        rig.r.tidy(shares, 1000 + WAITS + 600);
        assert_eq!(rig.r.info(shares).senders.len(), 2);
        std::fs::rename(&away, &here).unwrap();
        // Not looked at again at once.
        rig.r.tidy(shares, 1000 + WAITS + 601);
        assert_eq!(rig.r.info(shares).senders.len(), 2);
        rig.r.tidy(shares, 1000 + WAITS + 1200);
        assert_eq!(rig.logins(), a.login());

        // Its copies stay when it ends, unless that is asked for.
        assert!(rig.r.end("mffff", false, shares).is_err());
        rig.r.end(&a.name, false, shares).unwrap();
        assert!(rig.logins().is_empty() && at.exists());
        let c = rig.invite("Again", 5000);
        let at = rig.begins(&c);
        rig.r.end(&c.name, true, shares).unwrap();
        assert!(!at.exists());
    }

    /// A fire took the server that sent: a new one gets its place, and the old
    /// login ends.
    #[test]
    fn a_new_server_in_the_place_of_a_lost_one() {
        let rig = rig("again");
        let shares = Path::new(SHARES);
        let lost = rig.invite("Ann's", 1000);
        rig.begins(&lost);
        let at = || vec!["192.0.2.7".to_string()];
        let again = |name: &str| {
            let text = rig
                .r
                .invite("Ann's new", Some((name, shares)), true, "attic", at(), 2000);
            text.map(|t| Invitation::read(&t).unwrap())
        };
        assert!(again("mffff").is_err());
        assert!(again("../media").is_err());
        let new = again(&lost.name).unwrap();
        assert_eq!(new.name, lost.name);
        assert_ne!(new.password, lost.password);
        assert_eq!(rig.logins(), new.login());
        // Also after it was ended, as long as the copies are there.
        rig.r.end(&lost.name, false, shares).unwrap();
        assert_eq!(rig.r.info(shares).left, std::slice::from_ref(&lost.name));
        // They hold the share, as those of one that sends do.
        let packages = Packages::default();
        let other = ReceivingSettings {
            enabled: true,
            share: "other".into(),
            room: None,
        };
        let why = rig.r.set(&packages, other, shares).unwrap_err();
        assert!(why.contains("not moved"), "{why}");
        assert!(rig.r.end("media", true, shares).is_err());
        assert!(rig.r.end(&lost.name, false, shares).is_err());
        let back = again(&lost.name).unwrap();
        assert_eq!(rig.logins(), back.login());
        assert!(rig.r.info(shares).left.is_empty());
        assert!(rig.r.info(shares).senders[0].used);
        assert_eq!(rig.r.info(shares).senders[0].last, None);
        let there = rig.root.join("mnt/user/safe").join(FOLDER).join(&lost.name);
        std::fs::create_dir(there.join("snapshots")).unwrap();
        std::fs::write(there.join("snapshots/1"), "x").unwrap();
        assert!(rig.r.info(shares).senders[0].last.is_some());
        // And what is left is deleted when that is asked for.
        rig.r.end(&lost.name, false, shares).unwrap();
        rig.r.end(&lost.name, true, shares).unwrap();
        assert!(!there.exists() && rig.r.info(shares).left.is_empty());
    }

    /// A month later its old copies are removed, by its own server; and what a
    /// thief there removes is brought back.
    #[test]
    fn old_copies_are_removed_and_a_theft_is_seen() {
        const MONTH: u64 = 31 * 24 * 3600;
        let rig = rig("room");
        let shares = Path::new(SHARES);
        // The share is on one disk here, which is the share itself.
        let disk = rig.root.join("mnt/disk1");
        std::fs::create_dir_all(&disk).unwrap();
        std::fs::rename(rig.root.join("mnt/user/safe"), disk.join("safe")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(disk.join("safe"), rig.root.join("mnt/user/safe")).unwrap();
        let tops = [disk.clone()];
        rig.r.start(shares);
        let now = crate::record::now();
        let i = rig.invite("Ann's", now - MONTH - 60);
        let at = rig.begins(&i);
        for d in ["snapshots", "locks", "keys", "data/00"] {
            std::fs::create_dir_all(at.join(d)).unwrap();
        }
        std::fs::write(at.join("keys/k"), "key").unwrap();
        for n in 0..4 {
            std::fs::write(at.join(format!("snapshots/{n}")), "x").unwrap();
            std::fs::write(at.join(format!("data/00/{n}")), vec![0; 1000]).unwrap();
        }
        let door = |rig: &Rig| {
            rig.ran
                .lock()
                .unwrap()
                .iter()
                .filter(|l| l.contains("--unit=paritas-mirror-removing"))
                .cloned()
                .collect::<Vec<_>>()
        };
        // Only if the owner allows it, and only while its sender is there.
        rig.r.let_remove(&i.name, false).unwrap();
        assert_eq!(rig.r.make_room(shares, &tops, now), None);
        rig.r.let_remove(&i.name, true).unwrap();
        assert_eq!(rig.r.make_room(shares, &tops, now + 3600), None);
        let lock = "0f".repeat(32);
        let cut_short = format!("locks/{lock}.rest-server-temp5642054818913649105");
        let lock = at.join("locks").join(lock);
        std::fs::write(&lock, "x").unwrap();
        assert_eq!(rig.r.make_room(shares, &tops, now), None);
        assert!(door(&rig).is_empty());
        std::fs::remove_file(&lock).unwrap();
        // One that was never finished holds nothing up.
        std::fs::write(at.join(cut_short), "").unwrap();
        assert_eq!(rig.r.make_room(shares, &tops, now), None);
        let line = door(&rig).pop().unwrap();
        assert!(!line.contains("--append-only") && line.contains("--listen=:8481"));
        assert!(line.contains("--private-repos") && line.contains("RuntimeMaxSec=3600"));
        let given = rig.root.join("run/paritas/mirror-receiving/removing-login");
        assert_eq!(std::fs::read_to_string(given).unwrap(), i.login());

        // One version goes: right, and closed once it is quiet.
        std::fs::remove_file(at.join("snapshots/0")).unwrap();
        assert_eq!(rig.r.make_room(shares, &tops, now + 10), None);
        assert!(rig.r.kept().senders[0].door.open);
        assert_eq!(rig.r.make_room(shares, &tops, now + 300), None);
        assert!(!rig.r.kept().senders[0].door.open);
        // Not again before a month is over.
        assert_eq!(rig.r.make_room(shares, &tops, now + 310), None);
        // Opened for nobody first, as long as the state was not kept.
        assert_eq!(door(&rig).len(), 2);

        // The next time someone else has its login, and removes nearly all.
        let mut kept = rig.r.kept();
        kept.senders[0].door.opened = now - MONTH;
        rig.r.save(&kept).unwrap();
        assert_eq!(rig.r.make_room(shares, &tops, now), None);
        for n in 1..4 {
            let _ = std::fs::remove_file(at.join(format!("snapshots/{n}")));
            let _ = std::fs::remove_file(at.join(format!("data/00/{n}")));
        }
        std::fs::remove_file(at.join("keys/k")).unwrap();
        // As restic's server does it: never in place, or both names would have
        // the new content.
        std::fs::remove_file(at.join("config")).unwrap();
        std::fs::write(at.join("config"), "another").unwrap();
        // What came to be there meanwhile is not lost by bringing back.
        std::fs::write(at.join("snapshots/new"), "x").unwrap();
        let (subject, text) = rig.r.make_room(shares, &tops, now + 3600).unwrap();
        assert!(
            subject.starts_with("Copies of Ann's were removed"),
            "{subject}"
        );
        assert!(text.contains("cannot be opened without"), "{text}");
        assert!(rig.r.info(shares).senders[0].alarm);
        // A thief who took everything does not have the sender forgotten.
        std::fs::remove_file(at.join("config")).unwrap();
        rig.r.tidy(shares, now + 3600);
        assert!(rig.r.info(shares).senders[0].alarm);
        rig.r.settle(&i.name, true, &tops).unwrap();
        let names = |d: &str| {
            let mut all: Vec<String> = std::fs::read_dir(at.join(d))
                .unwrap()
                .map(|e| e.unwrap().file_name().into_string().unwrap())
                .collect();
            all.sort();
            all
        };
        assert_eq!(names("snapshots"), ["1", "2", "3", "new"]);
        assert_eq!((names("data/00").len(), names("keys").len()), (4, 1));
        assert_eq!(std::fs::read_to_string(at.join("config")).unwrap(), "x");
        let s = &rig.r.info(shares).senders[0];
        assert!(!s.alarm && !s.removes);
        // Its folder is none of a server that sends no more.
        assert!(rig.r.info(shares).left.is_empty());

        // What was kept goes after its month, though nothing is removed.
        let state = disk.join("safe").join(FOLDER).join(".before").join(&i.name);
        assert!(state.join("config").is_file());
        assert_eq!(rig.r.make_room(shares, &tops, now + 3600), None);
        assert!(state.is_dir());
        assert_eq!(rig.r.make_room(shares, &tops, now + MONTH), None);
        assert!(!state.exists() && at.join("config").is_file());
    }

    /// It is closed at once when its sender is ended, may not any more, or the
    /// shares go; and what was done there is still looked at.
    #[test]
    fn the_door_is_closed_with_the_rest() {
        const MONTH: u64 = 31 * 24 * 3600;
        let rig = rig("door");
        let shares = Path::new(SHARES);
        rig.r.start(shares);
        let now = crate::record::now();
        let i = rig.invite("Ann's", now - MONTH - 60);
        let at = rig.begins(&i);
        std::fs::create_dir_all(at.join("snapshots")).unwrap();
        std::fs::write(at.join("snapshots/1"), "x").unwrap();
        let open = || {
            let mut kept = rig.r.kept();
            kept.senders[0].door.opened = 0;
            kept.senders[0].door.open = false;
            kept.senders[0].removes = true;
            rig.r.save(&kept).unwrap();
            assert_eq!(rig.r.make_room(shares, &[], now), None);
            assert!(rig.r.kept().senders[0].door.open);
        };
        let closed = || {
            let ran = rig.ran.lock().unwrap();
            let last = |words: &str| ran.iter().rposition(|l| l.contains(words));
            last("stop paritas-mirror-removing") > last("--unit=paritas-mirror-removing")
        };
        open();
        assert!(!closed());
        rig.r.let_remove(&i.name, false).unwrap();
        assert!(closed());
        open();
        rig.r.stop();
        assert!(closed());
        // Nothing is begun without the shares, and it goes on after them.
        std::fs::remove_file(at.join("snapshots/1")).unwrap();
        assert_eq!(rig.r.make_room(shares, &[], now + 3600), None);
        assert!(rig.r.kept().senders[0].door.open);
        rig.r.start(shares);
        let told = rig.r.make_room(shares, &[], now + 3600).unwrap();
        assert!(told.1.contains("all of its versions are gone"), "{told:?}");
        std::fs::write(at.join("snapshots/1"), "x").unwrap();
        rig.r.settle(&i.name, false, &[]).unwrap();
        open();
        rig.r.end(&i.name, true, shares).unwrap();
        assert!(closed() && !at.exists());
        assert_eq!(rig.r.make_room(shares, &[], now + MONTH), None);
    }

    /// For tools/vm-tests/mirror-test.sh: what the real programs are given.
    #[test]
    #[ignore = "writes files for a test with the real programs"]
    fn files_for_the_real_programs() {
        let to = PathBuf::from(std::env::var_os("MIRROR_TEST_DIR").expect("MIRROR_TEST_DIR"));
        let (certificate, key) = make_certificate().unwrap();
        let at = vec!["127.0.0.1".to_string()];
        let one = Invitation::new("attic", at.clone(), PORT, &der(&certificate).unwrap());
        let two = Invitation::new("attic", at, PORT, &der(&certificate).unwrap());
        for (name, text) in [
            ("certificate.pem", certificate),
            ("key.pem", key),
            ("logins", one.login()),
            ("logins-of-two", one.login() + &two.login()),
            ("one", format!("{}:{}", one.name, one.password)),
            ("two", format!("{}:{}", two.name, two.password)),
            ("secret", super::super::Key::new().text().to_string()),
        ] {
            std::fs::write(to.join(name), text).unwrap();
        }
    }

    #[test]
    fn what_is_refused() {
        let rig = rig("refused");
        let (shares, packages) = (Path::new(SHARES), Packages::default());
        let at = || vec!["192.0.2.7".to_string()];
        assert!(rig.r.invite(" ", None, true, "attic", at(), 0).is_err());
        assert!(rig.r.invite("a\nb", None, true, "attic", at(), 0).is_err());
        assert!(
            rig.r
                .invite("Ann", None, true, "attic", Vec::new(), 0)
                .is_err()
        );
        assert!(rig.r.info(shares).senders.is_empty());
        // The copies do not move to another share by themselves.
        let i = rig.invite("Ann", 0);
        rig.begins(&i);
        let other = ReceivingSettings {
            enabled: true,
            share: "other".into(),
            room: None,
        };
        let why = rig.r.set(&packages, other, shares).unwrap_err();
        assert!(why.contains("not moved"), "{why}");
        // Off: nobody is invited, and who was stays known.
        let off = ReceivingSettings {
            share: "safe".into(),
            ..ReceivingSettings::default()
        };
        rig.r.set(&packages, off, shares).unwrap();
        assert!(rig.r.invite("Bob", None, true, "attic", at(), 0).is_err());
        assert_eq!(rig.r.info(shares).senders.len(), 1);
        // Elsewhere than on the Paritas OS.
        let none = Receiving::default();
        assert_eq!(
            none.invite("Ann", None, true, "a", at(), 0),
            Err(NOT_MANAGED.into())
        );
        assert_eq!(none.start(shares), None);
    }
}

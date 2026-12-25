//! Sharing the user shares over the network: SMB (Samba) and NFS.
//!
//! While the shares are mounted, `paritas serve` writes the Samba share
//! definitions to [`DEFAULT_SMB_CONF`] (which `/etc/samba/smb.conf`
//! includes) and the NFS exports to [`DEFAULT_EXPORTS`], and asks Samba and
//! the NFS server to reload them. Before unmounting, it writes them empty
//! again, so that no client keeps a share busy.
//!
//! Access follows Unraid's model. Over SMB, a share is public (anyone,
//! guests included, reads and writes), secure (guests read, listed users
//! write) or private (only listed users, reading or writing). Files are
//! made in the `users` group and writable by it, so that users can change
//! each other's files in a share they may write to. Over NFS, a share is
//! exported to the hosts given, every client mapped to `nobody:users`.

use crate::shares::ShareConfig;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Where the Samba share definitions are written.
pub const DEFAULT_SMB_CONF: &str = "/etc/samba/paritas-shares.conf";

/// Where the shares for Time Machine are announced, for Macs to find them.
pub const TIME_MACHINE_SERVICE: &str = "/etc/avahi/services/paritas-time-machine.service";

/// Where the NFS exports are written.
pub const DEFAULT_EXPORTS: &str = "/etc/exports.d/paritas.exports";

/// The Samba configuration file that must include [`DEFAULT_SMB_CONF`].
pub const SMB_MAIN_CONF: &str = "/etc/samba/smb.conf";

/// Who may use a share over SMB.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SmbSecurity {
    /// Not shared over SMB.
    #[default]
    Off,
    /// Anyone, guests included, reads and writes.
    Public,
    /// Anyone reads; the write list writes.
    Secure,
    /// Only the read and write lists.
    Private,
}

impl SmbSecurity {
    /// Every setting, by name.
    pub const NAMES: [&str; 4] = ["off", "public", "secure", "private"];

    /// The setting named `name`.
    pub fn parse(name: &str) -> Result<SmbSecurity, String> {
        match name {
            "off" => Ok(SmbSecurity::Off),
            "public" => Ok(SmbSecurity::Public),
            "secure" => Ok(SmbSecurity::Secure),
            "private" => Ok(SmbSecurity::Private),
            _ => Err(format!(
                "unknown SMB setting {name:?}: use off, public, secure or private"
            )),
        }
    }

    /// Its name.
    pub fn name(self) -> &'static str {
        match self {
            SmbSecurity::Off => "off",
            SmbSecurity::Public => "public",
            SmbSecurity::Secure => "secure",
            SmbSecurity::Private => "private",
        }
    }
}

/// A share's SMB settings.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmbExport {
    /// Who may use it.
    #[serde(default)]
    pub security: SmbSecurity,
    /// Left out of the list of shares clients browse (still reachable by
    /// name).
    #[serde(default)]
    pub hidden: bool,
    /// Users who may read it (private shares).
    #[serde(default)]
    pub read: Vec<String>,
    /// Users who may write to it (secure and private shares).
    #[serde(default)]
    pub write: Vec<String>,
    /// How many days what is deleted over SMB is kept in the share's recycle
    /// bin ([`BIN`]); 0: it is deleted at once.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub recycle_days: u32,
    /// Whether Macs may keep their Time Machine backups in it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub time_machine: bool,
    /// The most room the share says it has for them, in GiB; 0: all there is.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub time_machine_gib: u32,
}

/// The folder at the top of a share that has what was deleted over SMB, in the
/// folders it was in.
pub const BIN: &str = ".recycle";

/// The most days [`SmbExport::recycle_days`] may be.
pub const MAX_RECYCLE_DAYS: u32 = 365;

fn is_zero(n: &u32) -> bool {
    *n == 0
}

impl SmbExport {
    /// Whether what is deleted over SMB goes to the recycle bin.
    pub fn recycles(&self) -> bool {
        self.recycle_days > 0 && self.security != SmbSecurity::Off
    }

    /// Whether it is offered to Macs for Time Machine.
    pub fn takes_time_machine(&self) -> bool {
        self.time_machine && matches!(self.security, SmbSecurity::Secure | SmbSecurity::Private)
    }
}

/// A share's NFS settings.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NfsExport {
    /// The clients it is exported to, as `/etc/exports` takes them, space
    /// separated: `192.168.1.0/24`, `nas-client.lan`, `*`. Not exported if
    /// empty.
    #[serde(default)]
    pub hosts: String,
    /// Clients only read.
    #[serde(default)]
    pub read_only: bool,
}

/// Checks a user name: a lower-case letter or `_`, then up to 31 lower-case
/// letters, digits, `_` or `-`.
pub fn check_user_name(name: &str) -> Result<(), String> {
    let mut chars = name.chars();
    let first_ok = chars
        .next()
        .is_some_and(|c| c.is_ascii_lowercase() || c == '_');
    if !first_ok
        || name.len() > 32
        || !chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
    {
        return Err(format!(
            "{name:?} cannot be a user name: use a lower-case letter, then up to 31 \
             lower-case letters, digits, '_' or '-'"
        ));
    }
    Ok(())
}

/// Checks a share's network settings: user names, and NFS hosts that
/// cannot break the exports file.
pub fn check(config: &ShareConfig) -> Result<(), String> {
    config.snapshots.check()?;
    for user in config.smb.read.iter().chain(&config.smb.write) {
        check_user_name(user)?;
    }
    if config.smb.recycle_days > MAX_RECYCLE_DAYS {
        return Err(format!(
            "what is deleted is kept for at most {MAX_RECYCLE_DAYS} days"
        ));
    }
    if config.smb.time_machine && config.smb.security != SmbSecurity::Off {
        if config.smb.write.is_empty() || !config.smb.takes_time_machine() {
            return Err(
                "Time Machine needs a secure or private share, with a user who may write".into(),
            );
        }
        if config.smb.recycle_days > 0 {
            return Err(
                "Time Machine deletes old backups to make room, which a recycle bin would keep: \
                 turn one of the two off"
                    .into(),
            );
        }
    }
    if config.smb.security == SmbSecurity::Private
        && config.smb.read.is_empty()
        && config.smb.write.is_empty()
    {
        return Err("a private SMB share needs users who may read or write it".into());
    }
    for host in config.nfs.hosts.split_whitespace() {
        let ok = host.chars().all(|c| {
            c.is_ascii_alphanumeric()
                || matches!(c, '.' | '-' | '_' | '/' | ':' | '*' | '?' | '[' | ']')
        });
        if !ok {
            return Err(format!(
                "{host:?} is not a host, network or pattern NFS takes"
            ));
        }
    }
    Ok(())
}

/// Where Samba finds how the share mounted at `point` was at earlier times:
/// *Previous Versions* in Windows. `/mnt/user/<share>` is the share,
/// `/mnt/snapshots/<share>` its snapshots.
fn previous_versions(share: &str, point: &Path) -> String {
    let of = point.parent().and_then(Path::parent).unwrap_or(point);
    format!(
        "  shadow:snapdir = {}\n  shadow:mountpoint = {}\n  shadow:sort = desc\n  \
         shadow:format = @GMT-%Y.%m.%d-%H.%M.%S\n  shadow:localtime = no\n",
        of.join("snapshots").join(share).display(),
        point.display()
    )
}

/// The Samba share definitions for `shares` (each with its mount point),
/// and for each user in `own` their own share: their name, and their
/// folder. The shares in `old` have snapshots.
pub fn smb_conf(
    shares: &[(ShareConfig, PathBuf)],
    own: &[(String, PathBuf)],
    old: &std::collections::BTreeSet<String>,
) -> String {
    let mut out = String::from(
        "# Written by paritas serve while the shares are mounted; do not edit.\n\
         # Share settings: paritas share set <name> --smb …\n",
    );
    for (config, point) in shares {
        let smb = &config.smb;
        if smb.security == SmbSecurity::Off {
            continue;
        }
        let list = |users: &[String]| users.join(" ");
        out.push_str(&format!("\n[{}]\n", config.name));
        out.push_str(&format!("  path = {}\n", point.display()));
        out.push_str(&format!(
            "  browseable = {}\n",
            if smb.hidden { "no" } else { "yes" }
        ));
        match smb.security {
            SmbSecurity::Public => {
                out.push_str("  guest ok = yes\n  read only = no\n");
            }
            SmbSecurity::Secure => {
                out.push_str("  guest ok = yes\n  read only = yes\n");
                if !smb.write.is_empty() {
                    out.push_str(&format!("  write list = {}\n", list(&smb.write)));
                }
            }
            SmbSecurity::Private => {
                let mut valid: Vec<String> = smb.read.iter().chain(&smb.write).cloned().collect();
                valid.sort();
                valid.dedup();
                out.push_str("  guest ok = no\n  read only = yes\n");
                out.push_str(&format!("  valid users = {}\n", list(&valid)));
                if !smb.write.is_empty() {
                    out.push_str(&format!("  write list = {}\n", list(&smb.write)));
                }
            }
            SmbSecurity::Off => unreachable!(),
        }
        out.push_str(
            "  force group = users\n  create mask = 0664\n  force create mode = 0664\n  \
             directory mask = 2775\n  force directory mode = 2775\n  veto files = /.mergerfs/\n",
        );
        let snapshots = old.contains(&config.name) && !smb.takes_time_machine();
        if snapshots {
            out.push_str(&previous_versions(&config.name, point));
            if !smb.recycles() {
                out.push_str("  vfs objects = shadow_copy2\n");
            }
        }
        if smb.recycles() {
            // The time of deletion is kept as the time of last access, which
            // nothing else changes here (the disks are mounted noatime).
            out.push_str(&format!(
                "  vfs objects = {}recycle\n  recycle:repository = {BIN}\n  \
                 recycle:keeptree = yes\n  recycle:versions = yes\n  recycle:touch = yes\n  \
                 recycle:directory_mode = 2775\n  recycle:subdir_mode = 2775\n  \
                 recycle:exclude = *.tmp|~$*|.~lock.*|.DS_Store|Thumbs.db\n",
                if snapshots { "shadow_copy2 " } else { "" }
            ));
        }
        if smb.takes_time_machine() {
            // What macOS asks of a disk for its backups. What a Mac keeps
            // beside a file goes to the file's extended attributes.
            out.push_str(
                "  vfs objects = catia fruit streams_xattr\n  fruit:metadata = stream\n  \
                 fruit:posix_rename = yes\n  fruit:nfs_aces = no\n  fruit:time machine = yes\n",
            );
            if smb.time_machine_gib > 0 {
                out.push_str(&format!(
                    "  fruit:time machine max size = {}G\n",
                    smb.time_machine_gib
                ));
            }
        }
    }
    // Each user's own share: listed only to them, theirs only.
    for (user, folder) in own {
        out.push_str(&format!(
            "\n[{user}]\n  path = {}\n  comment = {user}'s own folder\n  browseable = yes\n  \
             access based share enum = yes\n  guest ok = no\n  valid users = {user}\n  \
             read only = no\n  create mask = 0600\n  directory mask = 0700\n  \
             veto files = /.mergerfs/\n",
            folder.display()
        ));
        let share = folder.parent();
        let name = share.and_then(Path::file_name).map(|n| n.to_string_lossy());
        if let (Some(share), Some(name)) = (share, name.filter(|n| old.contains(&**n))) {
            out.push_str(&previous_versions(&name, share));
            out.push_str("  vfs objects = shadow_copy2\n");
        }
    }
    out
}

/// The announcement of the shares for Time Machine, as avahi reads it: `None`
/// if there are none. Samba announces the server, but these only as they are
/// when it starts.
pub fn time_machine_service(shares: &[(ShareConfig, PathBuf)]) -> Option<String> {
    let escaped = |s: &str| {
        s.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    };
    let disks: Vec<String> = shares
        .iter()
        .filter(|(c, _)| c.smb.takes_time_machine())
        .enumerate()
        .map(|(i, (c, _))| {
            format!(
                "    <txt-record>dk{i}=adVN={},adVF=0x82</txt-record>\n",
                escaped(&c.name)
            )
        })
        .collect();
    (!disks.is_empty()).then(|| {
        format!(
            "<?xml version=\"1.0\" standalone='no'?>\n<!DOCTYPE service-group SYSTEM \
             \"avahi-service.dtd\">\n<!-- Written by paritas serve; do not edit. -->\n\
             <service-group>\n  <name replace-wildcards=\"yes\">%h</name>\n  <service>\n    \
             <type>_adisk._tcp</type>\n    <port>9</port>\n    \
             <txt-record>sys=waMa=0,adVF=0x100</txt-record>\n{}  </service>\n</service-group>\n",
            disks.concat()
        )
    })
}

/// A stable NFS filesystem id for share `name` (FUSE filesystems need one).
pub fn fsid(name: &str) -> u32 {
    // FNV-1a, kept clear of small ids an administrator might use.
    let hash = name.bytes().fold(0x811c_9dc5_u32, |h, b| {
        (h ^ b as u32).wrapping_mul(0x0100_0193)
    });
    hash % 1_000_000_000 + 1_000_000
}

/// Escapes a path for `/etc/exports`: spaces and other blanks as `\040`.
fn exports_path(path: &Path) -> String {
    path.display()
        .to_string()
        .chars()
        .map(|c| match c {
            ' ' | '\t' | '\\' | '#' | '"' => format!("\\{:03o}", c as u32),
            c => c.to_string(),
        })
        .collect()
}

/// The NFS exports for `shares` (each with its mount point). Clients are
/// mapped to `nobody` (`anon_uid`) and the `users` group (`anon_gid`).
pub fn exports(shares: &[(ShareConfig, PathBuf)], anon_uid: u32, anon_gid: u32) -> String {
    let mut out =
        String::from("# Written by paritas serve while the shares are mounted; do not edit.\n");
    let mut used = std::collections::BTreeSet::new();
    for (config, point) in shares {
        let hosts: Vec<&str> = config.nfs.hosts.split_whitespace().collect();
        if hosts.is_empty() {
            continue;
        }
        let mut id = fsid(&config.name);
        while !used.insert(id) {
            id += 1;
        }
        let options = format!(
            "{},sync,no_subtree_check,fsid={id},all_squash,anonuid={anon_uid},anongid={anon_gid}",
            if config.nfs.read_only { "ro" } else { "rw" }
        );
        let clients: Vec<String> = hosts.iter().map(|h| format!("{h}({options})")).collect();
        out.push_str(&format!("{} {}\n", exports_path(point), clients.join(" ")));
    }
    out
}

/// Whether Samba's main configuration includes `ours`.
pub fn smb_included(main_conf: &str, ours: &Path) -> bool {
    main_conf.lines().any(|line| {
        let line = line.trim();
        !line.starts_with(['#', ';'])
            && line.split_once('=').is_some_and(|(k, v)| {
                k.trim().eq_ignore_ascii_case("include") && Path::new(v.trim()) == ours
            })
    })
}

#[cfg(target_os = "linux")]
pub use sys::*;

#[cfg(target_os = "linux")]
mod sys {
    use super::*;

    /// Writes `text` to `path` (readable by everyone, as Samba and the NFS
    /// tools need), replacing the file whole. Does nothing if it already
    /// holds `text`.
    pub fn write_if_changed(path: &Path, text: &str) -> Result<bool, String> {
        let fail = |e: std::io::Error| format!("{}: {e}", path.display());
        let host = crate::shares::host_path(path);
        if std::fs::read_to_string(&host).is_ok_and(|old| old == text) {
            return Ok(false);
        }
        if let Some(dir) = host.parent() {
            std::fs::create_dir_all(dir).map_err(fail)?;
        }
        let tmp = host.with_extension("new");
        std::fs::write(&tmp, text).map_err(fail)?;
        std::fs::rename(&tmp, &host).map_err(fail)?;
        Ok(true)
    }

    /// Runs `program` in the host's mount namespace (where the shares are
    /// mounted, and Samba and the NFS server look).
    fn quiet(program: &str, args: &[&str]) -> Result<(), String> {
        let args: Vec<&std::ffi::OsStr> = args.iter().map(std::ffi::OsStr::new).collect();
        crate::fs::host_run(program, &args)
    }

    /// Whether `program` can be found.
    pub fn installed(program: &str) -> bool {
        std::env::var_os("PATH").is_some_and(|paths| {
            std::env::split_paths(&paths)
                .chain(["/usr/sbin".into(), "/sbin".into()])
                .any(|dir| dir.join(program).is_file())
        })
    }

    /// Has avahi announce the shares for Time Machine, or no more: it watches
    /// the folder. Nothing is done where there is no avahi.
    pub fn announce_time_machine(shares: &[(ShareConfig, PathBuf)]) -> Result<(), String> {
        let path = Path::new(TIME_MACHINE_SERVICE);
        let host = crate::shares::host_path(path);
        match time_machine_service(shares) {
            Some(text) if host.parent().is_some_and(Path::is_dir) => {
                write_if_changed(path, &text).map(drop)
            }
            Some(_) => Ok(()),
            None => match std::fs::remove_file(&host) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    Err(format!("{}: {e}", path.display()))
                }
                _ => Ok(()),
            },
        }
    }

    /// Asks a running Samba to reload its configuration, and to close the
    /// shares in `closed` (which it no longer has).
    pub fn reload_smb(closed: &[String]) -> Result<(), String> {
        if !installed("smbcontrol") {
            return Ok(());
        }
        // Nothing to reload if Samba is not running.
        if quiet("smbcontrol", &["smbd", "ping"]).is_err() {
            return Ok(());
        }
        quiet("smbcontrol", &["smbd", "reload-config"])?;
        for share in closed {
            let _ = quiet("smbcontrol", &["smbd", "close-share", share]);
        }
        Ok(())
    }

    /// Asks the NFS server to apply the exports files again.
    pub fn reload_nfs() -> Result<(), String> {
        if !installed("exportfs") {
            return Ok(());
        }
        quiet("exportfs", &["-ra"])
    }

    /// The uid of `nobody` and the gid of `users`, as NFS clients are
    /// mapped to.
    pub fn anon_ids() -> (u32, u32) {
        (
            lookup_id("/etc/passwd", "nobody").unwrap_or(65534),
            lookup_id("/etc/group", "users").unwrap_or(100),
        )
    }

    /// The numeric id of `name` in a passwd- or group-format file.
    pub fn lookup_id(file: &str, name: &str) -> Option<u32> {
        std::fs::read_to_string(file)
            .ok()?
            .lines()
            .find_map(|line| {
                let mut fields = line.split(':');
                (fields.next()? == name).then(|| fields.nth(1)?.parse().ok())?
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn share(name: &str, smb: SmbExport, nfs: NfsExport) -> (ShareConfig, PathBuf) {
        (
            ShareConfig {
                name: name.into(),
                smb,
                nfs,
                ..ShareConfig::default()
            },
            format!("/mnt/user/{name}").into(),
        )
    }

    #[test]
    fn samba() {
        let users = |u: &[&str]| u.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let shares = [
            share("off", SmbExport::default(), NfsExport::default()),
            share(
                "media",
                SmbExport {
                    security: SmbSecurity::Public,
                    ..SmbExport::default()
                },
                NfsExport::default(),
            ),
            share(
                "photos",
                SmbExport {
                    security: SmbSecurity::Secure,
                    write: users(&["alice"]),
                    ..SmbExport::default()
                },
                NfsExport::default(),
            ),
            share(
                "My Docs",
                SmbExport {
                    security: SmbSecurity::Private,
                    hidden: true,
                    read: users(&["bob", "alice"]),
                    write: users(&["alice"]),
                    recycle_days: 30,
                    ..SmbExport::default()
                },
                NfsExport::default(),
            ),
        ];
        let conf = smb_conf(&shares, &[], &Default::default());
        assert!(!conf.contains("fruit") && time_machine_service(&shares).is_none());
        // Only the share that asks for it has a recycle bin.
        assert_eq!(conf.matches("vfs objects = recycle").count(), 1);
        let docs = &conf[conf.find("[My Docs]").unwrap()..];
        assert!(docs.contains("recycle:repository = .recycle"), "{docs}");
        assert!(!conf.contains("[off]"));
        assert!(
            !conf.contains("[homes]"),
            "no share for each user unless asked"
        );
        assert!(conf.contains("[media]\n  path = /mnt/user/media\n  browseable = yes\n  guest ok = yes\n  read only = no\n"));
        assert!(conf.contains("[photos]\n  path = /mnt/user/photos\n  browseable = yes\n  guest ok = yes\n  read only = yes\n  write list = alice\n"));
        assert!(conf.contains("[My Docs]\n  path = /mnt/user/My Docs\n  browseable = no\n  guest ok = no\n  read only = yes\n  valid users = alice bob\n  write list = alice\n"));
        assert_eq!(conf.matches("force group = users").count(), 3);
        let conf = smb_conf(
            &shares,
            &[("alice".into(), "/mnt/user/home/alice".into())],
            &Default::default(),
        );
        assert!(
            conf.contains("[alice]\n  path = /mnt/user/home/alice\n"),
            "{conf}"
        );
        assert!(
            conf.contains("  valid users = alice\n  read only = no\n"),
            "{conf}"
        );
        assert!(conf.contains("access based share enum = yes"), "{conf}");
        // Previous Versions for the shares that have snapshots, and for the
        // users' own folders if the share they are in has.
        assert!(!conf.contains("shadow"), "{conf}");
        let old = ["media", "home"].map(String::from).into();
        let own = [("alice".to_string(), "/mnt/user/home/alice".into())];
        let conf = smb_conf(&shares, &own, &old);
        let of = |name: &str| {
            let of_it = conf.split("\n[").find(|s| s.starts_with(name)).unwrap();
            let line = |key: &str| of_it.lines().find_map(|l| l.trim().strip_prefix(key));
            (
                line("shadow:snapdir = "),
                line("shadow:mountpoint = "),
                line("vfs objects = "),
            )
        };
        assert_eq!(of("photos").0, None);
        assert_eq!(
            of("media"),
            (
                Some("/mnt/snapshots/media"),
                Some("/mnt/user/media"),
                Some("shadow_copy2")
            )
        );
        assert_eq!(
            of("alice"),
            (
                Some("/mnt/snapshots/home"),
                Some("/mnt/user/home"),
                Some("shadow_copy2")
            )
        );
        let mut bin = shares.clone();
        bin[1].0.smb.recycle_days = 7;
        assert_eq!(bin[1].0.name, "media");
        assert!(smb_conf(&bin, &[], &old).contains("vfs objects = shadow_copy2 recycle\n"));
    }

    #[test]
    fn nfs() {
        let nfs = |hosts: &str, read_only| NfsExport {
            hosts: hosts.into(),
            read_only,
        };
        let shares = [
            share("off", SmbExport::default(), nfs("", false)),
            share(
                "media",
                SmbExport::default(),
                nfs("192.168.1.0/24 pc.lan", false),
            ),
            share("My Docs", SmbExport::default(), nfs("*", true)),
        ];
        let out = exports(&shares, 65534, 100);
        let id = fsid("media");
        assert!(out.contains(&format!(
            "/mnt/user/media 192.168.1.0/24(rw,sync,no_subtree_check,fsid={id},all_squash,anonuid=65534,anongid=100) pc.lan(rw,"
        )), "{out}");
        assert!(out.contains("/mnt/user/My\\040Docs *(ro,"), "{out}");
        assert!(!out.contains("/mnt/user/off"));
        assert_eq!(fsid("media"), id, "stable");
        assert_ne!(fsid("media"), fsid("photos"));
    }

    #[test]
    fn checks() {
        for ok in ["alice", "_svc", "bob-2", "a_b"] {
            assert!(check_user_name(ok).is_ok(), "{ok}");
        }
        for bad in ["", "Alice", "1bob", "a b", "a;b", &"a".repeat(33)] {
            assert!(check_user_name(bad).is_err(), "{bad:?}");
        }
        let mut c = ShareConfig {
            name: "x".into(),
            ..ShareConfig::default()
        };
        c.smb.security = SmbSecurity::Private;
        assert!(check(&c).is_err(), "private without users");
        c.smb.read = vec!["bob".into()];
        assert!(check(&c).is_ok());
        c.smb.write = vec!["bad user".into()];
        assert!(check(&c).is_err());
        c.smb.write.clear();
        c.nfs.hosts = "10.0.0.0/8 *.lan".into();
        assert!(check(&c).is_ok());
        c.nfs.hosts = "10.0.0.1(rw,no_root_squash)".into();
        assert!(check(&c).is_err(), "options cannot be smuggled in");
    }

    #[test]
    fn time_machine() {
        let mac = SmbExport {
            security: SmbSecurity::Private,
            write: vec!["zoe".into()],
            time_machine: true,
            time_machine_gib: 750,
            ..SmbExport::default()
        };
        let off = SmbExport {
            security: SmbSecurity::Off,
            ..mac.clone()
        };
        let shares = [
            share("off", off, NfsExport::default()),
            share("Macs & co", mac.clone(), NfsExport::default()),
        ];
        assert!(shares.iter().all(|(c, _)| check(c).is_ok()));
        let conf = smb_conf(&shares, &[], &Default::default());
        assert_eq!(conf.matches("fruit:time machine = yes").count(), 1);
        assert!(
            conf.contains("fruit:time machine max size = 750G\n"),
            "{conf}"
        );
        let service = time_machine_service(&shares).unwrap();
        assert!(
            service.contains("dk0=adVN=Macs &amp; co,adVF=0x82"),
            "{service}"
        );
        for bad in [
            SmbExport {
                security: SmbSecurity::Public,
                ..mac.clone()
            },
            SmbExport {
                write: vec![],
                read: vec!["zoe".into()],
                ..mac.clone()
            },
            SmbExport {
                recycle_days: 7,
                ..mac
            },
        ] {
            let (c, _) = share("x", bad, NfsExport::default());
            assert!(check(&c).unwrap_err().contains("Time Machine"));
        }
    }

    #[test]
    fn include() {
        let ours = Path::new(DEFAULT_SMB_CONF);
        assert!(smb_included(
            "[global]\n   include = /etc/samba/paritas-shares.conf\n",
            ours
        ));
        assert!(!smb_included(
            "[global]\n#  include = /etc/samba/paritas-shares.conf\n",
            ours
        ));
        assert!(!smb_included("[global]\n   workgroup = WORKGROUP\n", ours));
    }
}

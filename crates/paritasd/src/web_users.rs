//! Who may use the web page besides its administrator: Paritas users
//! ([`crate::users`]) given a login of their own, each with a [`Role`].
//!
//! The administrator's own login, the one web password, is not here: it has
//! no name and may do everything. These are kept beside its file, with
//! passwords as argon2id hashes only. Such a password is the web page's: the
//! one for SMB is another, though a person may choose the same.
//!
//! What a role may ask the server for is decided here ([`may`]), and what is
//! not named is refused: a request added later is the administrator's alone
//! until someone decides otherwise.

use crate::exports::{SmbExport, SmbSecurity};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Where they are kept unless said otherwise.
pub const DEFAULT_FILE: &str = "/etc/paritas/web-users.json";

/// The most there can be.
pub const MAX: usize = 200;

/// What someone may do on the web page.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    /// Everything, as with the web password.
    Administrator,
    /// Sees how the server is, and changes nothing. Nothing with passwords or
    /// keys in it is shown, no logs, and no files.
    Viewer,
    /// The files of the shares they may use over SMB, and nothing else.
    User,
}

impl Role {
    /// Its name.
    pub fn name(self) -> &'static str {
        match self {
            Role::Administrator => "administrator",
            Role::Viewer => "viewer",
            Role::User => "user",
        }
    }

    /// The one with this name.
    pub fn parse(name: &str) -> Result<Role, String> {
        [Role::Administrator, Role::Viewer, Role::User]
            .into_iter()
            .find(|r| r.name() == name)
            .ok_or_else(|| format!("{name:?} is no role: administrator, viewer or user"))
    }
}

/// Someone with a login of their own.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebUser {
    /// Their name, that of a Paritas user.
    pub name: String,
    /// What they may do.
    pub role: Role,
    /// Their password's argon2id hash.
    pub hash: String,
    /// The secret of their authenticator app, if they turned two-step login
    /// on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret: Option<String>,
    /// The SHA-256 of each of their recovery codes not used yet.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recovery: Vec<String>,
}

/// Someone with a login, without what is secret.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebUserInfo {
    /// Their name.
    pub name: String,
    /// What they may do.
    pub role: Role,
    /// Whether they turned two-step login on.
    pub two_step: bool,
}

/// All of them.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebUsers {
    /// By name.
    #[serde(default)]
    pub users: Vec<WebUser>,
}

/// Where they are kept: beside the web password's file.
pub fn file_beside(password_file: &Path) -> PathBuf {
    password_file.with_file_name("web-users.json")
}

impl WebUsers {
    /// Those in `path`: none if it is not there, and an error if it cannot be
    /// read, which must let nobody in.
    pub fn load(path: &Path) -> Result<WebUsers, String> {
        match std::fs::read(path) {
            Ok(bytes) => {
                serde_json::from_slice(&bytes).map_err(|e| format!("{}: {e}", path.display()))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(WebUsers::default()),
            Err(e) => Err(format!("{}: {e}", path.display())),
        }
    }

    /// The one named `name`.
    pub fn get(&self, name: &str) -> Option<&WebUser> {
        self.users.iter().find(|u| u.name == name)
    }

    /// The one named `name`, to change.
    pub fn get_mut(&mut self, name: &str) -> Option<&mut WebUser> {
        self.users.iter_mut().find(|u| u.name == name)
    }

    /// Without what is secret.
    pub fn infos(&self) -> Vec<WebUserInfo> {
        self.users
            .iter()
            .map(|u| WebUserInfo {
                name: u.name.clone(),
                role: u.role,
                two_step: u.secret.is_some(),
            })
            .collect()
    }

    /// Gives `name` the `role`, and the password with this `hash`; without
    /// one, they keep the one they have. A new password ends two-step login
    /// too: it is how someone who lost their phone gets back in.
    pub fn put(&mut self, name: &str, role: Role, hash: Option<String>) -> Result<(), String> {
        crate::exports::check_user_name(name)?;
        if let Some(user) = self.get_mut(name) {
            user.role = role;
            if let Some(hash) = hash {
                user.hash = hash;
                user.secret = None;
                user.recovery.clear();
            }
            return Ok(());
        }
        let hash = hash.ok_or_else(|| format!("{name} has no web password yet: give one"))?;
        if self.users.len() >= MAX {
            return Err(format!("at most {MAX} people can have a login"));
        }
        self.users.push(WebUser {
            name: name.into(),
            role,
            hash,
            secret: None,
            recovery: Vec::new(),
        });
        self.users.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(())
    }
}

impl WebUsers {
    /// Takes `name`'s login away: whether they had one.
    pub fn remove(&mut self, name: &str) -> bool {
        let before = self.users.len();
        self.users.retain(|u| u.name != name);
        self.users.len() < before
    }
}

/// Changes those kept in `path`: read, given to `change`, and written whole,
/// with no other process of ours doing the same in between. Nothing is
/// written if `change` fails, or changes nothing.
pub fn change<T>(
    path: &Path,
    change: impl FnOnce(&mut WebUsers) -> Result<T, String>,
) -> Result<T, String> {
    let _alone = lock(path)?;
    let mut all = WebUsers::load(path)?;
    let before = all.clone();
    let result = change(&mut all)?;
    if all != before {
        // Not over settings a newer version wrote (see its module).
        crate::settings_format::check(Path::new(crate::system::STICK))?;
        let mut bytes = serde_json::to_vec_pretty(&all).map_err(|e| e.to_string())?;
        bytes.push(b'\n');
        crate::record::save(path, &bytes).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    Ok(result)
}

/// Held while they are changed: the folder they are in, locked.
#[cfg(target_os = "linux")]
fn lock(path: &Path) -> Result<std::fs::File, String> {
    let dir = path.parent().unwrap_or(Path::new("/"));
    std::fs::create_dir_all(dir)
        .and_then(|()| std::fs::File::open(dir))
        .and_then(|f| {
            use std::os::fd::AsRawFd;
            // SAFETY: an open descriptor.
            match unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX) } {
                0 => Ok(f),
                _ => Err(std::io::Error::last_os_error()),
            }
        })
        .map_err(|e| format!("{}: {e}", dir.display()))
}

#[cfg(not(target_os = "linux"))]
fn lock(_: &Path) -> Result<(), String> {
    Ok(())
}

/// Takes `name`'s login away: whether they had one.
pub fn forget(path: &Path, name: &str) -> Result<bool, String> {
    if WebUsers::load(path)?.get(name).is_none() {
        return Ok(false);
    }
    change(path, |all| Ok(all.remove(name)))
}

/// Requests about oneself: logging out, one's own password and codes.
const OWN: [&str; 5] = [
    "/api/logout",
    "/api/password",
    "/api/two-step/new",
    "/api/two-step/on",
    "/api/two-step/off",
];

/// What a viewer may read. Left out on purpose: what has passwords, keys or
/// addresses of other services in it (a container's settings, notifications'
/// channels, remote shares, transfers, Mirror Backup, the stick), logs, the
/// names of files (but for those found damaged), and who else has a login.
const SEEN: [&str; 24] = [
    "/api/status",
    "/api/arrays",
    "/api/disks",
    "/api/drives",
    "/api/shares",
    "/api/share/snapshots",
    "/api/hardware",
    "/api/history",
    "/api/usage",
    "/api/checksums",
    "/api/sas",
    "/api/ups",
    "/api/spinup",
    "/api/docker",
    "/api/docker/objects",
    "/api/docker/images",
    "/api/vms",
    "/api/vms/images",
    "/api/packages",
    "/api/notifications",
    "/api/prefs",
    "/api/system",
    "/api/update",
    "/api/update/releases",
];

/// What a user may read of the files. Each request is checked again for the
/// share it names (see [`share_access`]).
const FILES_READ: [&str; 6] = [
    "/api/files/roots",
    "/api/files/list",
    "/api/files/jobs",
    "/api/files/download",
    "/api/files/zip",
    "/api/files/upload",
];

/// What they may do with them. Not among them: a download by the server from
/// an address given, which would reach what only the server can, and writing
/// to a disk.
const FILES_CHANGE: [&str; 7] = [
    "/api/files/folder",
    "/api/files/rename",
    "/api/files/op",
    "/api/files/cancel",
    "/api/files/undo",
    "/api/files/upload",
    "/api/files/upload/abort",
];

/// Whether someone with `role` may send a request: `change` for one that is
/// not a mere reading (a POST). What is not named here, they may not.
pub fn may(role: Role, change: bool, path: &str) -> bool {
    match (role, change) {
        (Role::Administrator, _) => true,
        (_, true) if OWN.contains(&path) => true,
        (_, false) if path == "/api/session" => true,
        (Role::Viewer, false) => {
            SEEN.contains(&path)
                || path.strip_prefix("/api/disk/").is_some_and(|member| {
                    !member.contains('/') && !["self-test", "acknowledge"].contains(&member)
                })
        }
        (Role::Viewer, true) => false,
        (Role::User, false) => FILES_READ.contains(&path) || path == "/api/prefs",
        (Role::User, true) => FILES_CHANGE.contains(&path),
    }
}

/// The requests someone with `role` may send, for the page to leave out what
/// it would be refused; `None` for all of them. A viewer may ask for each disk
/// too (`/api/disk/<member>`).
pub fn allowed(role: Role, change: bool) -> Option<Vec<&'static str>> {
    let mut paths = match (role, change) {
        (Role::Administrator, _) => return None,
        (Role::Viewer, false) => SEEN.to_vec(),
        (Role::Viewer, true) => Vec::new(),
        (Role::User, false) => [&FILES_READ[..], &["/api/prefs"]].concat(),
        (Role::User, true) => FILES_CHANGE.to_vec(),
    };
    if change {
        paths.extend(OWN);
    }
    Some(paths)
}

/// What someone may do in a share.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Access {
    /// Nothing: it is as if it were not there.
    None,
    /// Read.
    Read,
    /// Read and change.
    Write,
}

/// What the Paritas user `name` may do in a share with these SMB settings:
/// the same as over SMB.
pub fn share_access(smb: &SmbExport, name: &str) -> Access {
    let is_in = |list: &[String]| list.iter().any(|u| u == name);
    match smb.security {
        SmbSecurity::Off => Access::None,
        SmbSecurity::Public => Access::Write,
        SmbSecurity::Secure | SmbSecurity::Private if is_in(&smb.write) => Access::Write,
        SmbSecurity::Secure => Access::Read,
        SmbSecurity::Private if is_in(&smb.read) => Access::Read,
        SmbSecurity::Private => Access::None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_not_named_is_refused() {
        for role in [Role::Viewer, Role::User] {
            for change in [false, true] {
                for path in [
                    "/api/something/new",
                    "/api/console",
                    "/api/console/open",
                    "/api/users",
                    "/api/user/add",
                    "/api/user/web",
                    "/api/stick/archive",
                    "/api/logs/current",
                    "/api/diagnostics",
                    "/api/docker/env",
                    "/api/docker/container",
                    "/api/notify",
                    "/api/remotes",
                    "/api/logout/all",
                    "/api/files/fetch",
                    "/api/files/write",
                    "/api/system/off",
                    "/api/disk/mount/x",
                    "",
                    "/api/status/",
                ] {
                    assert!(!may(role, change, path), "{role:?} {change} {path}");
                    assert!(may(Role::Administrator, change, path));
                }
            }
            assert!(may(role, true, "/api/password"));
            for change in [false, true] {
                let allowed = allowed(role, change).unwrap();
                assert!(allowed.iter().all(|p| may(role, change, p)), "{role:?}");
            }
            assert!(may(role, false, "/api/session"));
        }
        // Read, not changed, though the address is the same.
        for path in SEEN {
            assert!(may(Role::Viewer, false, path));
            assert!(!may(Role::Viewer, true, path), "{path}");
        }
        assert!(may(Role::Viewer, false, "/api/disk/data1"));
        assert!(!may(Role::Viewer, true, "/api/disk/mount"));
        assert!(!may(Role::Viewer, false, "/api/files/list"));
        assert!(!may(Role::User, false, "/api/status"));
        assert!(may(Role::User, true, "/api/files/op"));
    }

    #[test]
    fn a_share_is_as_over_smb() {
        let smb = |security, read: &[&str], write: &[&str]| SmbExport {
            security,
            read: read.iter().map(|s| s.to_string()).collect(),
            write: write.iter().map(|s| s.to_string()).collect(),
            ..Default::default()
        };
        use SmbSecurity::*;
        let of = |s: &SmbExport| share_access(s, "anna");
        assert_eq!(of(&smb(Off, &["anna"], &["anna"])), Access::None);
        assert_eq!(of(&smb(Public, &[], &[])), Access::Write);
        assert_eq!(of(&smb(Secure, &[], &["bert"])), Access::Read);
        assert_eq!(of(&smb(Secure, &[], &["anna"])), Access::Write);
        assert_eq!(of(&smb(Private, &["bert"], &["carl"])), Access::None);
        assert_eq!(of(&smb(Private, &["anna"], &[])), Access::Read);
        assert_eq!(of(&smb(Private, &["anna"], &["anna"])), Access::Write);
    }

    #[test]
    fn kept_and_taken_away() {
        let dir = std::env::temp_dir().join(format!("paritas-web-users-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = file_beside(&dir.join("web-password"));
        assert_eq!(WebUsers::load(&file), Ok(WebUsers::default()));
        assert_eq!(forget(&file, "anna"), Ok(false));
        assert!(!file.exists());

        let put = |name: &str, role, hash: Option<&str>| {
            change(&file, |all| all.put(name, role, hash.map(String::from)))
        };
        assert!(put("anna", Role::Viewer, None).is_err(), "no password");
        assert!(put("An na", Role::Viewer, Some("h")).is_err());
        assert!(!file.exists());
        put("bert", Role::User, Some("b")).unwrap();
        put("anna", Role::Viewer, Some("a")).unwrap();
        change(&file, |all| {
            let anna = all.get_mut("anna").unwrap();
            anna.secret = Some("S".into());
            anna.recovery = vec!["r".into()];
            Ok(())
        })
        .unwrap();
        // Another role leaves the password and the codes; a new password
        // ends the codes.
        put("anna", Role::User, None).unwrap();
        let anna = WebUsers::load(&file).unwrap().get("anna").cloned().unwrap();
        assert_eq!((anna.role, anna.hash.as_str()), (Role::User, "a"));
        assert_eq!(anna.secret.as_deref(), Some("S"));
        put("anna", Role::User, Some("a2")).unwrap();
        let all = WebUsers::load(&file).unwrap();
        assert_eq!(all.get("anna").unwrap().secret, None);
        assert!(all.get("anna").unwrap().recovery.is_empty());
        let infos = serde_json::to_string(&all.infos()).unwrap();
        assert!(!infos.contains("a2") && !infos.contains("hash"), "{infos}");

        assert_eq!(forget(&file, "anna"), Ok(true));
        assert_eq!(WebUsers::load(&file).unwrap().users.len(), 1);
        // Damaged: an error, not "nobody", or their removal would be forgotten.
        std::fs::write(&file, "{").unwrap();
        assert!(WebUsers::load(&file).is_err());
        assert!(put("carl", Role::User, Some("c")).is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "{");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

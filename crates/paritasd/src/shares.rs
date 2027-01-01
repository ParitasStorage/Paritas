//! User shares: folders that span the data disks, as on Unraid.
//!
//! A share named `media` is the folder `media` at the top of each data
//! disk's filesystem (`/mnt/disk1/media`, `/mnt/disk2/media`, …), seen as
//! one at `/mnt/user/media`. Each share is its own mergerfs mount over the
//! share's folder on each disk it may use; mergerfs decides which disk a
//! new file goes to (the share's allocation method) and finds a file on
//! whichever disk holds it. Every file lives whole on one disk, so a disk
//! that is lost takes only its own files, and parity rebuilds them.
//!
//! Shares are the folders found at the top of the disks, plus those set in
//! the shares file ([`DEFAULT_CONFIG`]), which also holds each share's
//! settings. `/mnt/user` itself is a small tmpfs holding the mount points,
//! so that nothing written there by mistake lands on the system disk.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Where share settings are kept by default.
pub const DEFAULT_CONFIG: &str = "/etc/paritas/shares.json";

/// The folder, under the mount root, where shares are mounted.
pub const USER_DIR: &str = "user";

/// How a share picks the disk for a new file or folder.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Allocation {
    /// The disk with the most free space.
    #[default]
    MostFree,
    /// The first disk, in disk order, with more than the share's minimum
    /// free space: fills one disk before the next.
    FillUp,
    /// Any disk, the likelier the more free space it has: disks fill
    /// evenly, in proportion to their sizes.
    LeastUsed,
}

impl Allocation {
    /// Every method, by name.
    pub const NAMES: [&str; 3] = ["most-free", "fill-up", "least-used"];

    /// The method named `name` (one of [`Allocation::NAMES`]).
    pub fn parse(name: &str) -> Result<Allocation, String> {
        match name {
            "most-free" => Ok(Allocation::MostFree),
            "fill-up" => Ok(Allocation::FillUp),
            "least-used" => Ok(Allocation::LeastUsed),
            _ => Err(format!(
                "unknown allocation method {name:?}: use most-free, fill-up or least-used"
            )),
        }
    }

    /// Its name.
    pub fn name(self) -> &'static str {
        match self {
            Allocation::MostFree => "most-free",
            Allocation::FillUp => "fill-up",
            Allocation::LeastUsed => "least-used",
        }
    }

    /// The mergerfs create policy. Keeping folders together restricts the
    /// choice to disks where the new item's folder already exists.
    pub fn policy(self, keep_together: bool) -> &'static str {
        match (self, keep_together) {
            (Allocation::MostFree, false) => "mfs",
            (Allocation::MostFree, true) => "epmfs",
            (Allocation::FillUp, false) => "ff",
            (Allocation::FillUp, true) => "epff",
            (Allocation::LeastUsed, false) => "pfrd",
            (Allocation::LeastUsed, true) => "eppfrd",
        }
    }
}

/// A share's settings.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShareConfig {
    /// Its name: the folder's name on each disk.
    pub name: String,
    /// How new files and folders are placed.
    #[serde(default)]
    pub allocation: Allocation,
    /// Put a new file or folder only on a disk where its folder already
    /// is, so that a folder's contents stay on one disk (once the folder is
    /// made, everything in it follows).
    #[serde(default)]
    pub keep_together: bool,
    /// Bytes to leave free on each disk: a disk with less is not chosen for
    /// new files.
    #[serde(default)]
    pub min_free: u64,
    /// The array it belongs to, by UUID: new files go to that one's disks
    /// only. The first one if `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub array: Option<String>,
    /// The pool it belongs to instead, by UUID (see [`crate::pools`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pool: Option<String>,
    /// The data disks it may use, by number (1 for disk 1); all of its array
    /// if `None`.
    #[serde(default)]
    pub disks: Option<Vec<usize>>,
    /// What it does with the cache, if there is one.
    #[serde(default, skip_serializing_if = "is_no_cache")]
    pub cache: crate::cache::CacheMode,
    /// How many snapshots of it are kept (see [`crate::snapshots`]).
    #[serde(default, skip_serializing_if = "takes_no_snapshots")]
    pub snapshots: crate::snapshots::Keep,
    /// Sharing over SMB.
    #[serde(default)]
    pub smb: crate::exports::SmbExport,
    /// Sharing over NFS.
    #[serde(default)]
    pub nfs: crate::exports::NfsExport,
}

fn is_no_cache(mode: &crate::cache::CacheMode) -> bool {
    *mode == crate::cache::CacheMode::No
}

fn takes_no_snapshots(keep: &crate::snapshots::Keep) -> bool {
    !keep.any()
}

/// The shares file.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharesFile {
    /// Every share with settings.
    #[serde(default)]
    pub shares: Vec<ShareConfig>,
    /// The share in which each user gets a folder of their own, shared
    /// over SMB under their name to them only; `None` (the default): users
    /// get no share of their own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_shares: Option<String>,
    /// The cache, if there is one (see [`crate::cache`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache: Option<crate::cache::CacheConfig>,
}

/// A share's folder on one disk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Branch {
    /// The folder, such as `/mnt/disk2/media`.
    pub path: PathBuf,
    /// Whether new files may go there; if not, its files are still seen.
    pub create: bool,
    /// Bytes to leave free there, if not the share's minimum.
    pub min_free: Option<u64>,
}

/// The mergerfs branch list of folders that are only read.
pub fn read_only_list(folders: &[PathBuf]) -> Result<String, String> {
    let branches: Vec<Branch> = folders
        .iter()
        .map(|path| Branch {
            path: path.clone(),
            create: false,
            min_free: None,
        })
        .collect();
    Ok(branch_list(&branches)?.replace("=NC", "=RO"))
}

/// The mergerfs branch list for `branches`.
pub fn branch_list(branches: &[Branch]) -> Result<String, String> {
    let list: Vec<String> = branches
        .iter()
        .map(|b| {
            let path = b
                .path
                .to_str()
                .ok_or_else(|| format!("{}: not UTF-8", b.path.display()))?;
            if path.contains([':', ',', '=']) {
                return Err(format!(
                    "{path}: ':', ',' and '=' cannot be in a share's path"
                ));
            }
            let mode = if b.create { "RW" } else { "NC" };
            Ok(match b.min_free {
                Some(bytes) => format!("{path}={mode},{bytes}"),
                None => format!("{path}={mode}"),
            })
        })
        .collect::<Result<_, _>>()?;
    Ok(list.join(":"))
}

/// A share's state, as status reports it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShareStatus {
    /// Its settings (defaults if it has none).
    pub config: ShareConfig,
    /// Whether its settings are in the shares file (otherwise it was found
    /// as a folder on a disk).
    pub configured: bool,
    /// The disks holding its folder, such as `disk 2`.
    pub on_disks: Vec<String>,
    /// Where it is mounted, if it is.
    pub mount_point: Option<PathBuf>,
    /// Space on the disks it may use, if mounted.
    pub space: Option<crate::fs::Space>,
    /// Why it is not mounted, if mounting failed.
    pub error: Option<String>,
    /// Why its network sharing may not work (Samba missing, or not
    /// including the share definitions, …).
    #[serde(default)]
    pub warnings: Vec<String>,
    /// What it held when last counted (see [`crate::sizes`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<crate::sizes::Size>,
    /// Whether that is being counted now.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub counting: bool,
}

/// Checks a share name: letters, digits, spaces, `.`, `-` and `_`, at most
/// 64 characters, not starting with `.` or a space, and not a name the
/// system uses.
pub fn check_name(name: &str) -> Result<(), String> {
    let bad = |why: &str| Err(format!("{name:?} cannot be a share name: {why}"));
    if name.is_empty() || name.len() > 64 {
        return bad("it must have 1 to 64 characters");
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, ' ' | '.' | '-' | '_'))
    {
        return bad("use letters, digits, spaces, '.', '-' and '_'");
    }
    if name.starts_with(['.', ' ']) || name.ends_with(' ') {
        return bad("it cannot start with '.' or a space, or end with a space");
    }
    if is_reserved(name) {
        return bad("the system uses that name");
    }
    Ok(())
}

/// Folders at the top of a disk that are not shares.
fn is_reserved(name: &str) -> bool {
    name == "lost+found"
        || ["user", "global", "homes", "printers"]
            .iter()
            .any(|r| name.eq_ignore_ascii_case(r))
}

/// Whether a folder found at the top of a disk is a share.
pub fn is_share_folder(name: &str) -> bool {
    check_name(name).is_ok()
}

impl SharesFile {
    /// Reads the shares file at `path`; an empty one if it does not exist.
    pub fn load(path: &Path) -> Result<SharesFile, String> {
        match std::fs::read_to_string(path) {
            // Broken by a power cut: its copy, or nobody would find a share.
            Ok(text) => serde_json::from_str(&text).or_else(|e| {
                crate::record::load(path).ok_or_else(|| format!("{}: {e}", path.display()))
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(SharesFile::default()),
            Err(e) => Err(format!("{}: {e}", path.display())),
        }
    }

    /// Writes it to `path`, with a copy beside it (see [`crate::record`]).
    pub fn save(&self, path: &Path) -> Result<(), String> {
        let mut text = serde_json::to_string_pretty(self).expect("serialises");
        text.push('\n');
        crate::record::save(path, text.as_bytes()).map_err(|e| format!("{}: {e}", path.display()))
    }

    /// The settings of share `name`, if it has any.
    pub fn get(&self, name: &str) -> Option<&ShareConfig> {
        self.shares.iter().find(|s| s.name == name)
    }

    /// Sets a share's settings, adding it if new.
    pub fn put(&mut self, config: ShareConfig) {
        match self.shares.iter_mut().find(|s| s.name == config.name) {
            Some(s) => *s = config,
            None => self.shares.push(config),
        }
        self.shares.sort_by(|a, b| a.name.cmp(&b.name));
    }

    /// Forgets share `name`'s settings.
    pub fn remove(&mut self, name: &str) {
        self.shares.retain(|s| s.name != name);
    }
}

/// A path as seen from the system's mount namespace, for a process in
/// another (as `paritas serve` is).
pub fn host_path(path: &Path) -> PathBuf {
    Path::new("/proc/1/root").join(path.strip_prefix("/").unwrap_or(path))
}

/// The mergerfs create policy for a share: its allocation method, or,
/// when its new files go to the cache (the first branch), the first branch
/// with room: the cache while it has its minimum free space, then the data
/// disks in order (the mover places files on the array by the allocation
/// method).
pub fn create_policy(config: &ShareConfig, cache_first: bool) -> &'static str {
    if cache_first {
        "ff"
    } else {
        config.allocation.policy(config.keep_together)
    }
}

/// Whether a file renamed into another folder stays on its disk even if folders
/// are kept together and the other one is on another disk. Samba needs it
/// for a recycle bin: a file it cannot move there it deletes for good.
fn renames_stay(config: &ShareConfig) -> bool {
    config.smb.recycles()
}

/// The mergerfs mount options for a share.
pub fn mount_options(config: &ShareConfig, cache_first: bool) -> String {
    format!(
        "category.create={},minfreespace={},moveonenospc=true,cache.files=off,\
         dropcacheonclose=true,noforget,inodecalc=path-hash,ignorepponrename={},fsname=share:{}",
        create_policy(config, cache_first),
        config.min_free,
        renames_stay(config),
        config.name.replace([' ', ','], "_"),
    )
}

#[cfg(target_os = "linux")]
pub use sys::*;

#[cfg(target_os = "linux")]
mod sys {
    use super::*;

    /// Whether the share's new files go to the cache, its first branch.
    fn cache_first(config: &ShareConfig, branches: &[Branch]) -> bool {
        config.cache.writes_to_cache()
            && branches
                .first()
                .is_some_and(|b| b.create && b.min_free.is_some())
    }

    fn control_file(point: &Path) -> PathBuf {
        host_path(&point.join(".mergerfs"))
    }

    fn get(point: &Path, key: &str) -> Option<String> {
        use std::os::unix::ffi::OsStrExt;
        let file = control_file(point);
        let c_path = std::ffi::CString::new(file.as_os_str().as_bytes()).ok()?;
        let c_key = std::ffi::CString::new(format!("user.mergerfs.{key}")).ok()?;
        let mut buf = vec![0_u8; 64 << 10];
        let (to, most) = (buf.as_mut_ptr().cast(), buf.len());
        // SAFETY: valid C strings and a buffer of the given length.
        let n = unsafe { libc::getxattr(c_path.as_ptr(), c_key.as_ptr(), to, most) };
        buf.truncate(usize::try_from(n).ok()?);
        String::from_utf8(buf).ok()
    }

    fn set(point: &Path, key: &str, value: &str) -> Result<(), String> {
        use std::os::unix::ffi::OsStrExt;
        let file = control_file(point);
        let c_path =
            std::ffi::CString::new(file.as_os_str().as_bytes()).map_err(|e| e.to_string())?;
        let c_key = std::ffi::CString::new(format!("user.mergerfs.{key}")).expect("no NUL");
        // SAFETY: valid C strings and a buffer of the given length.
        let r = unsafe {
            libc::setxattr(
                c_path.as_ptr(),
                c_key.as_ptr(),
                value.as_ptr().cast(),
                value.len(),
                0,
            )
        };
        if r != 0 {
            return Err(format!(
                "{}: cannot set {key}: {}",
                point.display(),
                std::io::Error::last_os_error()
            ));
        }
        Ok(())
    }

    /// Whether something is mounted on exactly `point` in the system's
    /// mount namespace.
    pub fn is_mount_point(point: &Path) -> bool {
        std::fs::read_to_string("/proc/1/mountinfo").is_ok_and(|info| {
            info.lines().any(|line| {
                line.split(' ')
                    .nth(4)
                    .is_some_and(|p| Path::new(&crate::fs::unescape(p)) == point)
            })
        })
    }

    /// Makes sure `/mnt/user` (`user_root`) is a small tmpfs.
    pub fn mount_user_root(user_root: &Path) -> Result<(), String> {
        if is_mount_point(user_root) {
            return Ok(());
        }
        crate::fs::host_run(
            "mount",
            &[
                "--mkdir=0755".as_ref(),
                "-t".as_ref(),
                "tmpfs".as_ref(),
                "-o".as_ref(),
                "mode=0755,size=1m,nosuid,nodev,noexec".as_ref(),
                "paritas-user".as_ref(),
                user_root.as_os_str(),
            ],
        )
    }

    /// Makes `dir` (a path in the system's mount namespace) if missing.
    pub fn make_dir(dir: &Path) -> Result<(), String> {
        use std::os::unix::fs::DirBuilderExt;
        match std::fs::DirBuilder::new()
            .mode(0o755)
            .create(host_path(dir))
        {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
            Err(e) => Err(format!("{}: {e}", dir.display())),
        }
    }

    /// Makes a user's own folder (in the system's mount namespace) if
    /// missing: theirs only.
    pub fn make_user_dir(dir: &Path, user: &str) -> Result<(), String> {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        let path = host_path(dir);
        let fail = |e: std::io::Error| format!("{}: {e}", dir.display());
        match std::fs::DirBuilder::new().mode(0o700).create(&path) {
            Ok(()) => {
                let uid = crate::exports::lookup_id("/etc/passwd", user)
                    .ok_or_else(|| format!("there is no user {user}"))?;
                let gid = crate::exports::lookup_id("/etc/group", "users").unwrap_or(100);
                std::os::unix::fs::chown(&path, Some(uid), Some(gid)).map_err(fail)?;
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700))
                    .map_err(fail)
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
            Err(e) => Err(fail(e)),
        }
    }

    /// Makes a share's folder on a disk if missing: owned by root and the
    /// `users` group, which may write to it, and whose group new files and
    /// folders inside take (setgid).
    pub fn make_share_dir(dir: &Path) -> Result<(), String> {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        let path = host_path(dir);
        let fail = |e: std::io::Error| format!("{}: {e}", dir.display());
        // In a pool each is a volume of its own, for snapshots of it alone.
        let made = match dir.parent().is_some_and(in_pool) && !path.exists() {
            true => crate::mirror::btrfs(&["subvolume", "create", &dir.to_string_lossy()])
                .map(drop)
                .map_err(std::io::Error::other),
            false => std::fs::DirBuilder::new().mode(0o755).create(&path),
        };
        match made {
            Ok(()) => {
                let gid = crate::exports::lookup_id("/etc/group", "users").unwrap_or(100);
                std::os::unix::fs::chown(&path, Some(0), Some(gid)).map_err(fail)?;
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o2775))
                    .map_err(fail)
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
            Err(e) => Err(fail(e)),
        }
    }

    /// Whether `place` is where a pool is mounted.
    fn in_pool(place: &Path) -> bool {
        let above = place.parent().and_then(Path::file_name);
        above == Some(std::ffi::OsStr::new(crate::pools::POOLS_DIR))
    }

    /// The share folders at the top of the filesystem mounted on `disk`.
    pub fn folders_on(disk: &Path) -> Vec<String> {
        let Ok(entries) = std::fs::read_dir(host_path(disk)) else {
            return Vec::new();
        };
        let mut names: Vec<String> = entries
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|n| is_share_folder(n))
            .collect();
        names.sort();
        names
    }

    /// Mounts share `config` on `point` over `branches` (its folder on each
    /// disk it may use, which must exist).
    pub fn mount(config: &ShareConfig, branches: &[Branch], point: &Path) -> Result<(), String> {
        if !branches.iter().any(|b| b.create) {
            return Err("no disk it may use is mounted".into());
        }
        let list = branch_list(branches)?;
        let options = mount_options(config, cache_first(config, branches));
        start_mergerfs(&options, &list, point)
    }

    /// The folder, beside the shares, that one shows whose disks are all away.
    const NOTHING: &str = ".nothing";

    /// Has the share mounted on `point` show an empty folder, where nothing can
    /// be written, before its disks go away. Without any folder there it could
    /// not be given others later, and would have to be mounted anew, which a
    /// container that uses it does not see.
    pub fn show_nothing(point: &Path) -> Result<(), String> {
        let nothing = point.parent().unwrap_or(point).join(NOTHING);
        make_dir(&nothing)?;
        set(point, "branches", &read_only_list(&[nothing])?)
    }

    /// Shows the folders `there` as one, read-only, on `point`: a share's
    /// snapshots on each disk. What is mounted there already is brought up to
    /// date.
    pub fn show_read_only(name: &str, there: &[PathBuf], point: &Path) -> Result<(), String> {
        // Each read-only, which refuses new files and deletions. Writing to a
        // file that is there it does not: that the whole mount refuses. It
        // would refuse a change of the branches as well, which seldom is.
        let list = read_only_list(there)?;
        let whole = |how: &str| {
            let options = format!("remount,bind,{how}");
            let options = ["-o".as_ref(), options.as_ref(), point.as_os_str()];
            crate::fs::host_run("mount", &options)
        };
        if is_mount_point(point) {
            if is_read_only(point) {
                if get(point, "branches").as_deref() == Some(&list) {
                    return Ok(());
                }
                whole("rw")?;
            }
            let done = set(point, "branches", &list);
            return whole("ro").and(done);
        }
        if let Some(above) = point.parent() {
            make_dir(above)?;
        }
        make_dir(point)?;
        let name = name.replace([' ', ','], "_");
        let options = format!(
            "cache.files=off,noforget,inodecalc=path-hash,fsname=share:snapshots-of-{name}"
        );
        start_mergerfs(&options, &list, point)?;
        whole("ro").inspect_err(|_| drop(crate::fs::unmount(point)))
    }

    /// Whether what is mounted on `point` is read-only as a whole.
    fn is_read_only(point: &Path) -> bool {
        let info = std::fs::read_to_string("/proc/1/mountinfo").unwrap_or_default();
        let line = info.lines().find(|l| {
            let at = l.split(' ').nth(4).map(crate::fs::unescape);
            at.is_some_and(|at| Path::new(&at) == point)
        });
        let options = line.and_then(|l| l.split(' ').nth(5));
        options.is_some_and(|o| o.split(',').any(|o| o == "ro"))
    }

    /// How systemd is asked to start a share. At a shutdown it does not end it:
    /// the server does, which unmounts it. An order between the two
    /// (`Before=paritas.service`) would do that too, but systemd starts nothing
    /// that has one with a unit it is stopping. A server that is asked to stop
    /// while it starts its shares would wait for a share, and the share for it.
    const SCOPE: [&str; 7] = [
        "--scope",
        "--quiet",
        "--collect",
        "--property=DefaultDependencies=no",
        "--description=Paritas: a share",
        "--",
        "mergerfs",
    ];

    fn start_mergerfs(options: &str, list: &str, point: &Path) -> Result<(), String> {
        let own: [&std::ffi::OsStr; 4] = [
            "-o".as_ref(),
            options.as_ref(),
            list.as_ref(),
            point.as_os_str(),
        ];
        // Out of the server's own unit, with which systemd ends all that is in
        // it: the share outlives a server that dies.
        if std::env::var_os("INVOCATION_ID").is_some() {
            let mut args: Vec<&std::ffi::OsStr> = SCOPE.iter().map(|a| a.as_ref()).collect();
            args.extend(own);
            match crate::fs::host_run("systemd-run", &args) {
                Ok(()) => return Ok(()),
                Err(_) if !is_mount_point(point) => {}
                Err(e) => return Err(e),
            }
        }
        crate::fs::host_run("mergerfs", &own)
    }

    /// Changes a mounted share's disks and allocation in place.
    pub fn update(config: &ShareConfig, branches: &[Branch], point: &Path) -> Result<(), String> {
        if !branches.iter().any(|b| b.create) {
            return Err("no disk it may use is mounted".into());
        }
        set(point, "branches", &branch_list(branches)?)?;
        set(
            point,
            "category.create",
            create_policy(config, cache_first(config, branches)),
        )?;
        set(point, "minfreespace", &config.min_free.to_string())?;
        set(
            point,
            "ignorepponrename",
            if renames_stay(config) {
                "true"
            } else {
                "false"
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        for ok in ["media", "Photos 2024", "a.b-c_d", "x"] {
            assert!(check_name(ok).is_ok(), "{ok}");
        }
        for bad in [
            "",
            ".hidden",
            " lead",
            "trail ",
            "a/b",
            "..",
            "lost+found",
            "user",
            "Global",
            "homes",
            "tab\tname",
            "é",
            &"x".repeat(65),
        ] {
            assert!(check_name(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn branches() {
        let b = |p: &str, create| Branch {
            path: p.into(),
            create,
            min_free: None,
        };
        assert_eq!(
            branch_list(&[b("/mnt/disk1/media", true), b("/mnt/disk3/media", false)]).unwrap(),
            "/mnt/disk1/media=RW:/mnt/disk3/media=NC"
        );
        let cache = Branch {
            min_free: Some(1 << 30),
            ..b("/mnt/cache/media", true)
        };
        assert_eq!(
            branch_list(&[cache, b("/mnt/disk1/media", true)]).unwrap(),
            "/mnt/cache/media=RW,1073741824:/mnt/disk1/media=RW"
        );
        assert!(branch_list(&[b("/mnt/a:b/media", true)]).is_err());
    }

    #[test]
    fn policies() {
        assert_eq!(Allocation::MostFree.policy(false), "mfs");
        assert_eq!(Allocation::FillUp.policy(true), "epff");
        for name in Allocation::NAMES {
            assert_eq!(Allocation::parse(name).unwrap().name(), name);
        }
        assert!(Allocation::parse("high-water").is_err());
        let config = ShareConfig {
            name: "My, Films".into(),
            allocation: Allocation::LeastUsed,
            keep_together: true,
            min_free: 1 << 30,
            ..ShareConfig::default()
        };
        assert_eq!(create_policy(&config, true), "ff", "the cache first");
        let options = mount_options(&config, false);
        assert_eq!(
            options,
            "category.create=eppfrd,minfreespace=1073741824,moveonenospc=true,cache.files=off,\
             dropcacheonclose=true,noforget,inodecalc=path-hash,ignorepponrename=false,\
             fsname=share:My__Films"
        );
    }

    #[test]
    fn shares_file() {
        let path = std::env::temp_dir().join(format!("paritas-shares-{}.json", std::process::id()));
        let _ = crate::record::remove(&path);
        let mut file = SharesFile::load(&path).unwrap();
        assert!(file.shares.is_empty());
        file.put(ShareConfig {
            name: "media".into(),
            ..ShareConfig::default()
        });
        file.put(ShareConfig {
            name: "backup".into(),
            allocation: Allocation::FillUp,
            disks: Some(vec![2, 3]),
            ..ShareConfig::default()
        });
        file.save(&path).unwrap();
        let again = SharesFile::load(&path).unwrap();
        assert_eq!(again, file);
        assert_eq!(again.shares[0].name, "backup", "sorted");
        assert!(
            std::fs::read_to_string(&path)
                .unwrap()
                .contains("\"fill-up\"")
        );
        // Emptied, as the repair after a power cut leaves it: its copy is read.
        std::fs::write(&path, "").unwrap();
        assert_eq!(SharesFile::load(&path).unwrap(), file);
        std::fs::write(crate::record::tmp_of(&path), "{").unwrap();
        assert!(SharesFile::load(&path).is_err(), "not taken for none");
        // Missing fields take their defaults.
        std::fs::write(&path, r#"{"shares":[{"name":"x"}]}"#).unwrap();
        assert_eq!(
            SharesFile::load(&path)
                .unwrap()
                .get("x")
                .unwrap()
                .allocation,
            Allocation::MostFree
        );
        crate::record::remove(&path).unwrap();
    }
}

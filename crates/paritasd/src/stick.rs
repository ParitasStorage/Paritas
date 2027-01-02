//! The USB stick the Paritas OS boots from: watched, and its settings
//! backed up.
//!
//! The stick holds every setting (`config/`, see [`crate::system`]): if it
//! dies, they are gone. So they are copied, as a tar archive, to the array
//! (`.paritas/stick-backups/` at the root of every data disk mounted, so
//! that losing a disk with the stick does not lose them), once a day when
//! anything changed, keeping the last [`KEEP`] on each; and the web page
//! offers one to download. A backup is restored onto the stick
//! ([`restore`]): a new stick, written without settings, finds the backups
//! on the array's disks ([`StickStatus::unconfigured`]) and offers the
//! newest.
//!
//! It is also watched: a stick that the kernel made read-only after an
//! error, that had I/O errors, is gone, or is nearly full is told about.

use serde::{Deserialize, Serialize};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// Where backups go, under a data disk's mount point.
pub const BACKUP_DIR: &str = ".paritas/stick-backups";

/// In the settings' folder of a recovery drive: the newest backup on the
/// array is restored onto it at its first start, without asking.
pub const RECOVER: &str = "recover";

/// What a stick's [`RECOVER`] file asks for, at a start with the array's
/// disks mounted.
#[derive(Debug, PartialEq, Eq)]
pub enum Recovery {
    /// It has none, or its settings were made since: nothing.
    None,
    /// Its settings are restored from this backup: restart to use them.
    Restored(PathBuf),
    /// It could not be done; why. It is not tried again.
    Failed(String),
}

/// Restores the newest of the backups in `dirs` onto the stick whose
/// settings are in `config`, if it is a recovery drive that has not yet.
/// The file asking for it goes first, and must: were it to stay, the
/// system would restore and restart for ever.
pub fn recover(config: &Path, dirs: &[PathBuf]) -> Recovery {
    let asked = config.join(RECOVER);
    if !asked.is_file() {
        return Recovery::None;
    }
    let has_settings = configured(config);
    if let Err(e) = fs::remove_file(&asked) {
        return Recovery::Failed(format!("{}: {e}", asked.display()));
    }
    if has_settings {
        return Recovery::None;
    }
    let mut why = "no backup of the settings was found on the array's disks".to_string();
    // An older one, if the newest is damaged.
    for b in backups_in(dirs) {
        for path in std::iter::once(&b.path).chain(&b.copies) {
            match fs::read(path)
                .map_err(|e| e.to_string())
                .and_then(|tar| restore(&tar, config))
            {
                Ok(_) => return Recovery::Restored(path.clone()),
                Err(e) => why = format!("{}: {e}", path.display()),
            }
        }
    }
    Recovery::Failed(why)
}

/// Whether the setting `name` is never empty: it is JSON, or the hash of the
/// web page's password.
fn never_empty(name: &str) -> bool {
    let own = name.strip_prefix("config/paritas/");
    own.is_some_and(|n| n == "web-password" || (n.ends_with(".json") && !n.contains('/')))
}

/// Fills the settings in `config` that are empty and never should be from the
/// newest backup in `dirs` that has them. A power cut just after a change could
/// empty one up to 0.9.9, which kept no copy beside it; since then its copy is
/// taken before this looks. Returns the names of those filled, and the backups
/// they are from.
pub fn refill(config: &Path, dirs: &[PathBuf]) -> Vec<(String, PathBuf)> {
    let mut found = Vec::new();
    let _ = walk(config, Path::new("config"), &mut found);
    let mut empty: Vec<(String, PathBuf)> = found
        .into_iter()
        .map(|(name, path, dir)| (name.replace('\\', "/"), path, dir))
        .filter(|(name, path, dir)| {
            !dir && never_empty(name) && fs::metadata(path).is_ok_and(|m| m.len() == 0)
        })
        .map(|(name, path, _)| (name, path))
        .collect();
    // The start takes the copy beside one, but only after a repair of the
    // stick: another computer may have done that already.
    empty.retain(|(_, path)| match fs::read(crate::record::tmp_of(path)) {
        Ok(copy) if !copy.is_empty() => crate::record::save(path, &copy).is_err(),
        _ => true,
    });
    let mut filled = Vec::new();
    if empty.is_empty() {
        return filled;
    }
    for b in backups_in(dirs) {
        for from in std::iter::once(&b.path).chain(&b.copies) {
            let Ok(tar) = fs::read(from) else { continue };
            let Ok(entries) = read_backup(&tar) else {
                continue;
            };
            empty.retain(|(name, path)| {
                let then = entries.iter().find(|e| !e.dir && e.name == *name);
                let Some(then) = then.filter(|e| !e.data.is_empty()) else {
                    return true;
                };
                let done = crate::record::save(path, then.data).is_ok();
                if done {
                    filled.push((name.clone(), from.clone()));
                }
                !done
            });
        }
    }
    filled
}

/// How many backups are kept.
pub const KEEP: usize = 10;

/// The largest file put in an archive; bigger ones are left out (the
/// stick's settings are small: a file this large is not one).
const MAX_FILE: u64 = 64 << 20;

/// One backup on the array.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Backup {
    /// Its file.
    pub path: PathBuf,
    /// When it was made, in seconds since 1970.
    pub time: u64,
    /// Its size in bytes.
    pub bytes: u64,
    /// The same backup on other disks.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub copies: Vec<PathBuf>,
}

/// The stick, as last looked at.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StickStatus {
    /// Whether this is the Paritas OS, booted from a stick (otherwise there
    /// is nothing to watch, and the rest is empty).
    pub present: bool,
    /// Its partition, such as `/dev/sdb1`.
    pub device: Option<String>,
    /// The whole disk, such as `/dev/sdb`.
    #[serde(default)]
    pub disk: Option<String>,
    /// The disk's size, in bytes.
    #[serde(default)]
    pub disk_bytes: u64,
    /// Its model, as it tells.
    #[serde(default)]
    pub model: Option<String>,
    /// Its serial number, as it tells.
    #[serde(default)]
    pub serial: Option<String>,
    /// How it is connected: `usb`, `sata`, `nvme`, `mmc`, …
    #[serde(default)]
    pub transport: Option<String>,
    /// On USB, the link's speed in Mbit/s (480 on USB 2).
    #[serde(default)]
    pub link_mbps: Option<u32>,
    /// Whether it is mounted read-only (the kernel does that after an
    /// error): settings can no longer be saved.
    pub read_only: bool,
    /// Its size and free space, in bytes.
    pub bytes: u64,
    /// Free space, in bytes.
    pub free: u64,
    /// I/O errors the kernel counted on it since the first look at it this
    /// boot (as the system starts), if it tells.
    pub io_errors: Option<u64>,
    /// Bytes written to it since boot, if the kernel tells.
    pub written: Option<u64>,
    /// The backups on the array, newest first.
    #[serde(default)]
    pub backups: Vec<Backup>,
    /// Whether the stick holds no settings of its own yet (a new stick):
    /// one of [`backups`](Self::backups) may be restored (see
    /// [`configured`]).
    #[serde(default)]
    pub unconfigured: bool,
    /// The copy to a new stick that is made, or was made last.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copy: Option<crate::stick_copy::CopyStatus>,
}

impl StickStatus {
    /// The same stick as it should be: mounted, writable and with room.
    /// Compared with what is found at a server's start, so that a stick
    /// already in trouble is told (its I/O errors counted so far are not).
    pub fn as_if_well(&self) -> StickStatus {
        StickStatus {
            device: Some(self.device.clone().unwrap_or_default()),
            read_only: false,
            free: self.bytes,
            ..self.clone()
        }
    }
}

/// A tar archive (ustar) of the folder `root`, its files named under
/// `name/`, in a fixed order with each file's modification time, so that
/// the same files make the same archive.
pub fn archive(root: &Path, name: &str) -> io::Result<Vec<u8>> {
    archive_without(root, name, &[])
}

/// [`archive`], without the files called one of `without`, wherever they are.
pub fn archive_without(root: &Path, name: &str, without: &[&str]) -> io::Result<Vec<u8>> {
    let mut entries = Vec::new();
    walk(root, Path::new(name), &mut entries)?;
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    let mut out = Vec::new();
    // A file the system replaces as it runs (written to a temporary name,
    // then renamed over) can be gone by the time it is read: left out.
    let gone = |e: &io::Error| e.kind() == io::ErrorKind::NotFound;
    for (name, path, dir) in entries {
        // Half-written: the file it becomes is in the archive. And the key that
        // opens encrypted disks at a start stays on the stick.
        if !dir && (name.ends_with(".tmp") || name.ends_with("encryption/start.key")) {
            continue;
        }
        if name
            .rsplit('/')
            .next()
            .is_some_and(|n| without.contains(&n))
        {
            continue;
        }
        let meta = match fs::metadata(&path) {
            Err(e) if gone(&e) => continue,
            m => m?,
        };
        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs());
        if dir {
            header(&mut out, &format!("{name}/"), 0, mtime, b'5', 0o700)?;
            continue;
        }
        let data = match fs::read(&path) {
            Err(e) if gone(&e) => continue,
            d => d?,
        };
        header(&mut out, &name, data.len() as u64, mtime, b'0', 0o600)?;
        out.extend_from_slice(&data);
        out.resize(out.len().next_multiple_of(512), 0);
    }
    out.resize(out.len() + 1024, 0); // Two zero blocks end it.
    Ok(out)
}

/// The files and folders under `dir`, named under `prefix`.
fn walk(dir: &Path, prefix: &Path, out: &mut Vec<(String, PathBuf, bool)>) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let name = prefix.join(entry.file_name());
        let Some(text) = name.to_str().map(|s| s.replace('\\', "/")) else {
            continue; // Not UTF-8: not a name Paritas writes.
        };
        if kind.is_dir() {
            out.push((text, entry.path(), true));
            walk(&entry.path(), &name, out)?;
        } else if kind.is_file() && entry.metadata()?.len() <= MAX_FILE {
            out.push((text, entry.path(), false));
        }
    }
    Ok(())
}

/// Appends a ustar header.
fn header(
    out: &mut Vec<u8>,
    name: &str,
    size: u64,
    mtime: u64,
    kind: u8,
    mode: u32,
) -> io::Result<()> {
    let mut h = [0u8; 512];
    // Names over 100 bytes are split into prefix (up to 155) and name.
    let (prefix, base) = if name.len() <= 100 {
        ("", name)
    } else {
        let cut = name[..name.len().min(156)]
            .rfind('/')
            .filter(|&i| name.len() - i - 1 <= 100 && i > 0)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("name too long: {name}"),
                )
            })?;
        (&name[..cut], &name[cut + 1..])
    };
    h[..base.len()].copy_from_slice(base.as_bytes());
    let octal = |field: &mut [u8], v: u64| {
        let s = format!("{v:0width$o}", width = field.len() - 1);
        field[..s.len()].copy_from_slice(s.as_bytes());
    };
    octal(&mut h[100..108], mode as u64);
    octal(&mut h[108..116], 0);
    octal(&mut h[116..124], 0);
    octal(&mut h[124..136], size);
    octal(&mut h[136..148], mtime);
    h[156] = kind;
    h[257..263].copy_from_slice(b"ustar\0");
    h[263..265].copy_from_slice(b"00");
    h[345..345 + prefix.len()].copy_from_slice(prefix.as_bytes());
    h[148..156].fill(b' ');
    let sum: u32 = h.iter().map(|&b| b as u32).sum();
    let s = format!("{sum:06o}\0 ");
    h[148..156].copy_from_slice(s.as_bytes());
    out.extend_from_slice(&h);
    Ok(())
}

/// The backups in `dir`, newest first.
pub fn backups(dir: &Path) -> Vec<Backup> {
    let mut list: Vec<Backup> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            let time = name
                .strip_prefix("stick-")?
                .strip_suffix(".tar")?
                .parse()
                .ok()?;
            Some(Backup {
                path: e.path(),
                time,
                bytes: e.metadata().ok()?.len(),
                copies: Vec::new(),
            })
        })
        .collect();
    list.sort_by_key(|b| std::cmp::Reverse(b.time));
    list
}

/// The backups in several folders (one on each disk), newest first, the
/// same backup on several disks (made at the same time, of the same size)
/// listed once, with its other [`copies`](Backup::copies).
pub fn backups_in(dirs: &[PathBuf]) -> Vec<Backup> {
    let mut list: Vec<Backup> = Vec::new();
    for b in dirs.iter().flat_map(|d| backups(d)) {
        match list
            .iter_mut()
            .find(|o| o.time == b.time && o.bytes == b.bytes)
        {
            Some(o) => o.copies.push(b.path),
            None => list.push(b),
        }
    }
    list.sort_by_key(|b| std::cmp::Reverse(b.time));
    list
}

/// Backs up the folder `config` into `dir` (made if need be), as
/// `stick-<time>.tar`, unless the newest backup there is the same. Keeps
/// the newest [`KEEP`]. Returns the new backup, if one was made.
pub fn back_up(config: &Path, dir: &Path, now: u64) -> io::Result<Option<Backup>> {
    keep(&archive(config, "config")?, dir, now)
}

/// [`back_up`] of an archive made before: for several disks, so that they
/// have the same one, also when a setting or a record changes meanwhile.
pub fn keep(data: &[u8], dir: &Path, now: u64) -> io::Result<Option<Backup>> {
    let existing = backups(dir);
    if let Some(newest) = existing.first() {
        if fs::read(&newest.path).is_ok_and(|old| settings(&old) == settings(data)) {
            return Ok(None);
        }
    }
    fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // The settings hold password hashes and keys: root's only.
        if let Some(top) = dir.parent() {
            fs::set_permissions(top, fs::Permissions::from_mode(0o700))?;
        }
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    // A later time than the newest, so that the order holds even when the
    // clock went back.
    let time = existing.first().map_or(now, |b| now.max(b.time + 1));
    let path = dir.join(format!("stick-{time}.tar"));
    let tmp = dir.join(format!(".stick-{time}.tar.part"));
    {
        use io::Write;
        let mut f = fs::File::create(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
    }
    fs::rename(&tmp, &path)?;
    for old in backups(dir).iter().skip(KEEP) {
        let _ = fs::remove_file(&old.path);
    }
    Ok(Some(Backup {
        path,
        time,
        bytes: data.len() as u64,
        copies: Vec::new(),
    }))
}

/// Files of the stick that the system rewrites by itself as it runs (the
/// notification history and the state last told of, health readings,
/// parity check records, what was last heard of new releases and images, what
/// is under way, the clock stamp, the logs kept): backed up with the rest,
/// but no reason for a new backup.
fn is_record(name: &str) -> bool {
    if name.starts_with("config/logs/") {
        return true;
    }
    let Some(state) = name.strip_prefix("config/state/") else {
        return false;
    };
    state.starts_with("health/")
        || state.ends_with(".tmp")
        || state.starts_with("parity-checks-")
        || [
            "notifications.json",
            "notified-state.json",
            "parity-checks.json",
            "releases.json",
            "docker-updates.json",
            "filesystems.json",
            "suspect.json",
            "emptying.json",
            "disk-change.json",
            "certificate-told.json",
            "clock",
            "machine-id",
            "no-driver-told.json",
            "cache-trim.json",
            "transfer-runs.json",
        ]
        .contains(&state)
}

/// The files in a tar archive made by [`archive`] that are settings (not
/// [`is_record`]): names and contents, without times or folders.
fn settings(tar: &[u8]) -> Vec<(String, &[u8])> {
    read_backup(tar)
        .unwrap_or_default()
        .into_iter()
        .filter(|e| !e.dir && !is_record(&e.name))
        .map(|e| (e.name, e.data))
        .collect()
}

/// A part of the settings, which can be restored without the others.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Part {
    /// The shares and their settings; not the cache, which is a disk.
    Shares,
    /// The users of the shares, with their passwords.
    Users,
    /// Where notifications are sent, and when.
    Notifications,
    /// Docker's settings and projects, virtual machines and packages.
    Apps,
    /// The web page's password and preferences.
    Web,
    /// The host's name, time, network, SSH keys and root's password.
    System,
}

impl Part {
    /// Every part.
    pub const ALL: [Part; 6] = [
        Part::Shares,
        Part::Users,
        Part::Notifications,
        Part::Apps,
        Part::Web,
        Part::System,
    ];

    /// Its name, as given to `--only`.
    pub fn name(self) -> &'static str {
        match self {
            Part::Shares => "shares",
            Part::Users => "users",
            Part::Notifications => "notifications",
            Part::Apps => "apps",
            Part::Web => "web",
            Part::System => "system",
        }
    }

    /// The part named `name`.
    pub fn parse(name: &str) -> Result<Part, String> {
        Part::ALL
            .into_iter()
            .find(|p| p.name() == name)
            .ok_or_else(|| {
                format!(
                    "{name:?} is not a part of the settings: use {}",
                    Part::ALL.map(Part::name).join(", ")
                )
            })
    }

    /// Whether the settings file `name` (as in a backup) belongs to it.
    fn covers(self, name: &str) -> bool {
        let Some(name) = name.strip_prefix("config/") else {
            return false;
        };
        match self {
            Part::Shares => ["paritas/shares.json", "paritas/pools.json"].contains(&name),
            Part::Users => {
                ["users/passwd", "users/shadow", "users/numbers"].contains(&name)
                    || name.starts_with("samba/")
            }
            Part::Notifications => name == "paritas/notify.json",
            Part::Apps => {
                [
                    "paritas/docker.json",
                    "paritas/vms.json",
                    "paritas/packages.json",
                ]
                .contains(&name)
                    || name.starts_with("paritas/compose/")
                    || name.starts_with("paritas/vms/")
            }
            Part::Web => [
                "paritas/web-password",
                "paritas/web-password.two-step",
                "paritas/web-users.json",
                "paritas/acme.json",
                "state/web-ui.json",
            ]
            .contains(&name),
            Part::System => {
                [
                    "hostname",
                    "timezone",
                    "timeservers",
                    "kernel-options",
                    "users/root",
                    "ssh/authorized_keys",
                    "paritas/allowlists.json",
                ]
                .contains(&name)
                    || name.starts_with("network/")
            }
        }
    }

    /// Whether the running system uses it as soon as it is restored.
    pub fn used_at_once(self) -> bool {
        matches!(self, Part::Shares | Part::Notifications)
    }
}

/// A file or folder in a backup.
#[derive(Debug, PartialEq, Eq)]
pub struct Entry<'a> {
    /// Its name, under `config/`.
    pub name: String,
    /// Whether it is a folder.
    pub dir: bool,
    /// A file's contents.
    pub data: &'a [u8],
}

/// The files and folders of a backup made by [`archive`], checked: every
/// name under `config/`, with no `..` or other way out of it, only files
/// and folders, each header's checksum right, nothing cut short.
pub fn read_backup(tar: &[u8]) -> Result<Vec<Entry<'_>>, String> {
    let mut out = Vec::new();
    let mut at = 0;
    loop {
        let Some(h) = tar.get(at..at + 512) else {
            return Err("it ends early: not a whole backup".into());
        };
        if h.iter().all(|&b| b == 0) {
            break;
        }
        let text = |r: std::ops::Range<usize>| {
            let f = &h[r];
            let end = f.iter().position(|&b| b == 0).unwrap_or(f.len());
            String::from_utf8_lossy(&f[..end]).into_owned()
        };
        let sum: u32 = h[..148]
            .iter()
            .chain(&[b' '; 8])
            .chain(&h[156..])
            .map(|&b| b as u32)
            .sum();
        if u32::from_str_radix(text(148..156).trim(), 8).ok() != Some(sum) {
            return Err("it is not a backup of a stick's settings (not a tar archive)".into());
        }
        let size = u64::from_str_radix(text(124..136).trim(), 8)
            .map_err(|_| "a file's size cannot be read")? as usize;
        let (prefix, base) = (text(345..500), text(0..100));
        let name = if prefix.is_empty() {
            base
        } else {
            format!("{prefix}/{base}")
        };
        let name = name.trim_end_matches('/').to_string();
        let inside = name.strip_prefix("config/").is_some_and(|rel| {
            rel.split('/')
                .all(|c| !c.is_empty() && c != "." && c != "..")
        });
        if !inside && name != "config" {
            return Err(format!("{name}: not in the settings folder (config/)"));
        }
        let dir = match h[156] {
            b'0' | 0 => false,
            b'5' => true,
            _ => return Err(format!("{name}: neither a file nor a folder")),
        };
        let body = at + 512..at + 512 + size;
        let Some(data) = tar.get(body) else {
            return Err("it ends early: not a whole backup".into());
        };
        if name != "config" {
            out.push(Entry { name, dir, data });
        }
        at += 512 + size.div_ceil(512) * 512;
    }
    Ok(out)
}

/// Whether the settings folder `config` holds settings of its own: a
/// share, a user, a password, network, host name or time zone. A new
/// stick has none (what the system makes as it first starts does not
/// count: the SSH host keys, the web certificate, Samba's databases).
pub fn configured(config: &Path) -> bool {
    // The code to set the page up with is there because nothing is set yet, and
    // which arrays there are is noted as soon as one is found and started.
    let made = ["paritas/web-password.code", "paritas/arrays.json"];
    let is_set = |f: &(String, PathBuf, bool)| !f.2 && !made.iter().any(|m| f.0.starts_with(m));
    let has_files = |rel: &str| {
        let mut found = Vec::new();
        let dir = config.join(rel);
        dir.is_dir() && walk(&dir, Path::new(rel), &mut found).is_ok() && found.iter().any(is_set)
    };
    ["paritas", "users", "network"].into_iter().any(has_files)
        || ["hostname", "timezone"]
            .into_iter()
            .any(|f| config.join(f).is_file())
}

/// What [`restore`] did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Restored {
    /// Files written from the backup.
    pub written: usize,
    /// Settings on the stick that the backup does not have, removed.
    pub removed: usize,
}

/// Puts the settings of a backup (a tar archive made by [`archive`]) in the
/// settings folder `config`: every file of the backup is written (each
/// whole, or not at all), and settings files the backup does not have are
/// removed, so that the settings are the backup's. The system's records
/// not in the backup (see [`is_record`]) are kept. The system uses the
/// settings fully only once restarted.
pub fn restore(tar: &[u8], config: &Path) -> Result<Restored, String> {
    restore_parts(tar, config, &[])
}

/// [`restore`], but of `parts` only: the other settings stay as they are. All
/// of them if none is named.
pub fn restore_parts(tar: &[u8], config: &Path, parts: &[Part]) -> Result<Restored, String> {
    let wanted = |name: &str| parts.is_empty() || parts.iter().any(|p| p.covers(name));
    let mut entries = read_backup(tar)?;
    if let Some(none) = parts
        .iter()
        .find(|p| !entries.iter().any(|e| !e.dir && p.covers(&e.name)))
    {
        return Err(format!("the backup holds no {} settings", none.name()));
    }
    if !entries.iter().any(|e| !e.dir) {
        return Err("the backup holds no settings".into());
    }
    crate::settings_format::check_backup(
        entries
            .iter()
            .filter(|e| !e.dir)
            .map(|e| (e.name.trim_start_matches("config/"), e.data)),
    )?;
    entries.retain(|e| wanted(&e.name) || (parts.is_empty() && e.dir));
    let at = |name: &str| config.join(name.trim_start_matches("config/"));
    // The cache in a backup's shares may be another disk than the one there
    // is now.
    let shares = parts
        .contains(&Part::Shares)
        .then(|| {
            entries
                .iter()
                .find(|e| Part::Shares.covers(&e.name))
                .map(|e| shares_without_cache(e.data, &at(&e.name)))
        })
        .flatten()
        .transpose()?;
    let err = |p: &Path, e: io::Error| format!("{}: {e}", p.display());
    // The numbers given to users since the backup stay given.
    let numbers = config.join("users").join(crate::users::NUMBERS);
    let given = {
        let now = |name: &str| fs::read_to_string(config.join("users").join(name));
        let then = |name: &str| {
            let name = format!("config/users/{name}");
            let found = entries.iter().find(|e| e.name == name);
            found.map_or_else(String::new, |e| {
                String::from_utf8_lossy(e.data).into_owned()
            })
        };
        let (now_n, now_p) = (now("numbers"), now("passwd"));
        crate::users::highest(&now_n.unwrap_or_default(), &now_p.unwrap_or_default())
            .max(crate::users::highest(&then("numbers"), &then("passwd")))
    };
    let mut done = Restored::default();
    for e in &entries {
        let path = at(&e.name);
        if e.dir {
            fs::create_dir_all(&path).map_err(|x| err(&path, x))?;
            continue;
        }
        let data = match &shares {
            Some(merged) if Part::Shares.covers(&e.name) => merged.as_slice(),
            _ => e.data,
        };
        crate::record::save(&path, data).map_err(|x| err(&path, x))?;
        done.written += 1;
    }
    let kept: std::collections::BTreeSet<&str> = entries
        .iter()
        .filter(|e| !e.dir)
        .map(|e| e.name.as_str())
        .collect();
    let mut found = Vec::new();
    walk(config, Path::new("config"), &mut found).map_err(|x| err(config, x))?;
    for (name, path, dir) in found {
        let name = name.replace('\\', "/");
        if name.ends_with("encryption/start.key") {
            continue;
        }
        // The copies kept beside files stay, or go, with them.
        if !dir && let Some(of) = name.strip_suffix(".tmp") {
            if wanted(of) && !kept.contains(of) && !is_record(of) && of != "config/users/numbers" {
                let _ = fs::remove_file(&path);
            }
            continue;
        }
        // Written anew below.
        if name == "config/users/numbers" {
            continue;
        }
        if !dir && wanted(&name) && !kept.contains(name.as_str()) && !is_record(&name) {
            match fs::remove_file(&path) {
                Ok(()) => done.removed += 1,
                Err(x) if x.kind() == io::ErrorKind::NotFound => {}
                Err(x) => return Err(err(&path, x)),
            }
        }
    }
    if given > 0 && wanted("config/users/numbers") {
        crate::record::save(&numbers, format!("{given}\n").as_bytes())
            .map_err(|x| err(&numbers, x))?;
    }
    Ok(done)
}

/// The shares file `backup` with the cache of the one at `now`.
fn shares_without_cache(backup: &[u8], now: &Path) -> Result<Vec<u8>, String> {
    let mut shares: crate::shares::SharesFile = serde_json::from_slice(backup)
        .map_err(|e| format!("the backup's shares cannot be read: {e}"))?;
    shares.cache = crate::shares::SharesFile::load(now)?.cache;
    serde_json::to_vec_pretty(&shares).map_err(|e| e.to_string())
}

/// The mount points of data disks under `mount_root` (`disk1`, `disk2`,
/// …), as `mounts` (the text of a `mounts` file in `/proc`) lists them, in slot
/// order.
pub fn mounted_disks(mounts: &str, mount_root: &Path) -> Vec<PathBuf> {
    let mut found: Vec<(u32, PathBuf)> = mounts
        .lines()
        .filter_map(|l| l.split_whitespace().nth(1))
        .map(|p| PathBuf::from(p.replace("\\040", " ")))
        .filter_map(|p| {
            let n = p
                .strip_prefix(mount_root)
                .ok()?
                .to_str()?
                .strip_prefix("disk")?
                .parse()
                .ok()?;
            Some((n, p))
        })
        .collect();
    found.sort();
    found.dedup();
    found.into_iter().map(|(_, p)| p).collect()
}

/// Where backups go: on every data disk mounted.
pub fn backup_dirs(mounts: &str, mount_root: &Path) -> Vec<PathBuf> {
    mounted_disks(mounts, mount_root)
        .into_iter()
        .map(|d| d.join(BACKUP_DIR))
        .collect()
}

/// The device mounted at `mount_point` and whether read-only, from the
/// text of a `mounts` file in `/proc`.
pub fn mount_of(mounts: &str, mount_point: &str) -> Option<(String, bool)> {
    mounts.lines().rev().find_map(|l| {
        let mut f = l.split_whitespace();
        let (dev, at, _, opts) = (f.next()?, f.next()?, f.next()?, f.next()?);
        (at == mount_point).then(|| (dev.to_string(), opts.split(',').any(|o| o == "ro")))
    })
}

/// The stick's I/O error count at the first look of this boot (see
/// [`status`]).
#[cfg(target_os = "linux")]
const IO_ERRORS_BASE: &str = "/run/paritas/stick-io-errors";

/// The kernel's count of the commands disk `name` (`sda`) failed.
#[cfg(target_os = "linux")]
fn failed_commands(name: &str) -> Option<u64> {
    let t = fs::read_to_string(format!("/sys/block/{name}/device/ioerr_cnt")).ok()?;
    u64::from_str_radix(t.trim().trim_start_matches("0x"), 16).ok()
}

/// The disk the stick is: `sda`.
#[cfg(target_os = "linux")]
fn stick_disk() -> Option<String> {
    let mounts = fs::read_to_string(SYSTEM_MOUNTS).ok()?;
    let (device, _) = mount_of(&mounts, "/boot")?;
    let sys = Path::new("/sys/class/block").join(device.rsplit('/').next()?);
    let parent = fs::canonicalize(sys).ok()?.parent()?.to_path_buf();
    Some(parent.file_name()?.to_str()?.to_string())
}

/// Held while the stick is asked for what it may refuse, and while its
/// errors are counted: in between, a refusal would look like an error.
#[cfg(target_os = "linux")]
static COUNTING: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Runs `ask`, which asks `disk` for what it may not have (its health):
/// what the stick refuses meanwhile is no I/O error of its (see
/// [`status`]).
#[cfg(target_os = "linux")]
pub fn asking<T>(disk: &Path, ask: impl FnOnce() -> T) -> T {
    let name = fs::canonicalize(disk)
        .ok()
        .and_then(|p| Some(p.file_name()?.to_str()?.to_string()))
        .filter(|n| stick_disk().as_ref() == Some(n));
    if name.is_none() {
        return ask();
    }
    let _one = COUNTING.lock().unwrap_or_else(|e| e.into_inner());
    let before = name.as_deref().and_then(failed_commands);
    let answer = ask();
    let after = name.as_deref().and_then(failed_commands);
    let base = fs::read_to_string(IO_ERRORS_BASE)
        .ok()
        .and_then(|b| b.trim().parse::<u64>().ok());
    if let (Some(before), Some(after), Some(base)) = (before, after, base)
        && after > before
    {
        let _ = fs::write(IO_ERRORS_BASE, format!("{}\n", base + after - before));
    }
    answer
}

/// The system's mounts. `paritas serve` runs in a mount namespace of its
/// own: what it mounts for everyone, and the stick, are seen as the first
/// process sees them.
pub const SYSTEM_MOUNTS: &str = "/proc/1/mounts";

/// `path` as the first process sees it (see [`SYSTEM_MOUNTS`]).
pub fn in_system(path: &Path) -> PathBuf {
    Path::new("/proc/1/root").join(path.strip_prefix("/").unwrap_or(path))
}

/// The stick as it is now: `/boot` on the Paritas OS, with the backups on
/// the data disks under `mount_root`.
#[cfg(target_os = "linux")]
pub fn status(mount_root: Option<&Path>) -> StickStatus {
    if !Path::new(crate::system::RELEASE).exists() {
        return StickStatus::default();
    }
    let mounts = fs::read_to_string(SYSTEM_MOUNTS).unwrap_or_default();
    let mut s = StickStatus {
        present: true,
        ..StickStatus::default()
    };
    if let Some(root) = mount_root {
        let dirs = backup_dirs(&mounts, root);
        let seen: Vec<PathBuf> = dirs.iter().map(|d| in_system(d)).collect();
        // Named as the system sees them.
        let named = |p: PathBuf| -> PathBuf {
            match p.strip_prefix("/proc/1/root") {
                Ok(rel) => Path::new("/").join(rel),
                Err(_) => p,
            }
        };
        s.backups = backups_in(&seen)
            .into_iter()
            .map(|b| Backup {
                path: named(b.path),
                copies: b.copies.into_iter().map(named).collect(),
                ..b
            })
            .collect();
    }
    let Some((device, read_only)) = mount_of(&mounts, "/boot") else {
        return s;
    };
    s.read_only = read_only;
    s.unconfigured = !configured(&in_system(Path::new(crate::system::STICK)));
    if let Ok(c) = std::ffi::CString::new(
        in_system(Path::new("/boot"))
            .into_os_string()
            .into_encoded_bytes(),
    ) {
        // SAFETY: a valid path and a zeroed statvfs to fill.
        let mut v: libc::statvfs = unsafe { std::mem::zeroed() };
        if unsafe { libc::statvfs(c.as_ptr(), &mut v) } == 0 {
            s.bytes = v.f_blocks as u64 * v.f_frsize as u64;
            s.free = v.f_bavail as u64 * v.f_frsize as u64;
        }
    }
    let part = device.rsplit('/').next().unwrap_or_default().to_string();
    let sys = Path::new("/sys/class/block").join(&part);
    s.written = fs::read_to_string(sys.join("stat"))
        .ok()
        .and_then(|t| t.split_whitespace().nth(6)?.parse::<u64>().ok())
        .map(|sectors| sectors * 512);
    // The whole disk holds the error count: the partition's parent.
    let disk = fs::canonicalize(&sys)
        .ok()
        .and_then(|p| Some(p.parent()?.file_name()?.to_str()?.to_string()));
    if let Some(d) = &disk {
        let path = Path::new("/dev").join(d);
        (s.model, s.serial, s.transport, s.link_mbps) = crate::scan::describe(&path);
        s.disk_bytes = fs::read_to_string(format!("/sys/block/{d}/size"))
            .ok()
            .and_then(|t| t.trim().parse::<u64>().ok())
            .map_or(0, |sectors| sectors * 512);
        s.disk = Some(path.display().to_string());
    }
    // The kernel's count includes commands a stick fails while it is first
    // probed (asking for pages it does not have), which are no sign of
    // trouble: errors are counted from the first look of this boot, kept in
    // /run (emptied at every boot), and [`asking`] moves that on.
    let _one = COUNTING.lock().unwrap_or_else(|e| e.into_inner());
    s.io_errors = disk.and_then(|d| {
        let now = failed_commands(&d)?;
        let base_file = Path::new(IO_ERRORS_BASE);
        let base = match fs::read_to_string(base_file) {
            Ok(b) => b.trim().parse().unwrap_or(now),
            Err(_) => {
                if let Some(dir) = base_file.parent() {
                    let _ = fs::create_dir_all(dir);
                }
                let _ = fs::write(base_file, format!("{now}\n"));
                now
            }
        };
        Some(now.saturating_sub(base))
    });
    s.device = Some(device);
    s
}

/// Off Linux there is no stick to look at.
#[cfg(not(target_os = "linux"))]
pub fn status(_mount_root: Option<&Path>) -> StickStatus {
    StickStatus::default()
}

/// What changed about the stick between two looks that is worth a
/// notification: level, subject and body.
pub fn changes(
    old: &StickStatus,
    new: &StickStatus,
) -> Vec<(crate::notify::Level, String, String)> {
    use crate::notify::Level;
    let mut out = Vec::new();
    if !old.present || !new.present {
        return out;
    }
    if new.device.is_none() && old.device.is_some() {
        out.push((
            Level::Alert,
            "The USB stick is gone".into(),
            "The stick the system started from is no longer mounted: settings cannot be \
             saved. Check that it is plugged in; a backup of its settings is kept on the array."
                .into(),
        ));
        return out;
    }
    if new.read_only && !old.read_only {
        out.push((
            Level::Alert,
            "The USB stick is read-only".into(),
            "The kernel made it read-only after an error: settings cannot be saved. After a \
             power cut, restarting usually repairs it (the stick is checked at boot); \
             otherwise the stick may be failing: replace it, restoring its settings from a \
             backup."
                .into(),
        ));
    }
    if let (Some(a), Some(b)) = (old.io_errors, new.io_errors) {
        if b > a {
            out.push((
                Level::Warning,
                format!(
                    "The USB stick had {} I/O error{}",
                    b - a,
                    if b - a == 1 { "" } else { "s" }
                ),
                format!(
                    "{b} since the system started. A stick that has errors may be failing: \
                     keep a backup of its settings, and replace it."
                ),
            ));
        }
    }
    let low = |s: &StickStatus| s.bytes > 0 && s.free < s.bytes / 20;
    if low(new) && !low(old) {
        out.push((
            Level::Warning,
            "The USB stick is nearly full".into(),
            format!(
                "{} MiB free: settings may soon fail to save.",
                new.free >> 20
            ),
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("paritas-stick-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    /// The files of a ustar archive: names and contents.
    fn unpack(tar: &[u8]) -> Vec<(String, Vec<u8>)> {
        let mut out = Vec::new();
        let mut at = 0;
        while at + 512 <= tar.len() && tar[at..at + 512].iter().any(|&b| b != 0) {
            let h = &tar[at..at + 512];
            let sum: u32 = h[..148]
                .iter()
                .chain(&[b' '; 8])
                .chain(&h[156..])
                .map(|&b| b as u32)
                .sum();
            let field = |r: std::ops::Range<usize>| {
                String::from_utf8_lossy(&h[r])
                    .trim_end_matches(['\0', ' '])
                    .to_string()
            };
            assert_eq!(
                u32::from_str_radix(&field(148..156), 8).unwrap(),
                sum,
                "checksum"
            );
            let size = u64::from_str_radix(&field(124..136), 8).unwrap() as usize;
            let prefix = field(345..500);
            let base = field(0..100);
            let name = if prefix.is_empty() {
                base
            } else {
                format!("{prefix}/{base}")
            };
            at += 512;
            if h[156] == b'0' {
                out.push((name, tar[at..at + size].to_vec()));
            }
            at += size.next_multiple_of(512);
        }
        out
    }

    #[test]
    fn a_file_is_left_out_of_an_archive() {
        let dir = std::env::temp_dir().join(format!("paritas-without-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("paritas")).unwrap();
        for f in ["mirror-key.json", "mirror-key.json.tmp", "shares.json"] {
            std::fs::write(dir.join("paritas").join(f), f).unwrap();
        }
        let has = |tar: &[u8], what: &str| tar.windows(what.len()).any(|w| w == what.as_bytes());
        let all = archive(&dir, "config").unwrap();
        assert!(has(&all, "mirror-key.json"));
        let tar = archive_without(&dir, "config", &["mirror-key.json"]).unwrap();
        assert!(has(&tar, "shares.json") && !has(&tar, "mirror-key"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn archives_and_keeps_backups() {
        let root = temp("arch");
        let config = root.join("config");
        fs::create_dir_all(config.join("paritas")).unwrap();
        fs::write(config.join("hostname"), "tower\n").unwrap();
        fs::write(config.join("paritas/shares.json"), "{}").unwrap();
        let long = "a".repeat(90);
        fs::create_dir_all(config.join(&long)).unwrap();
        fs::write(config.join(&long).join("b".repeat(40)), "x").unwrap();
        let tar = archive(&config, "config").unwrap();
        assert_eq!(tar.len() % 512, 0);
        let files = unpack(&tar);
        let names: Vec<&str> = files.iter().map(|(n, _)| n.as_str()).collect();
        assert!(names.contains(&"config/hostname"), "{names:?}");
        assert!(names.contains(&"config/paritas/shares.json"));
        assert!(names.contains(&format!("config/{long}/{}", "b".repeat(40)).as_str()));
        assert_eq!(
            files.iter().find(|f| f.0 == "config/hostname").unwrap().1,
            b"tower\n"
        );
        assert_eq!(
            archive(&config, "config").unwrap(),
            tar,
            "the same files, the same archive"
        );

        let dir = root.join("disk1").join(BACKUP_DIR);
        let b = back_up(&config, &dir, 1000).unwrap().expect("made");
        assert_eq!(b.time, 1000);
        assert!(
            back_up(&config, &dir, 2000).unwrap().is_none(),
            "unchanged: not again"
        );
        // The system's own records change all the time: no new backup for
        // them alone.
        fs::create_dir_all(config.join("state/health")).unwrap();
        fs::write(config.join("state/notifications.json"), "[1]").unwrap();
        fs::write(config.join("state/health/disk.json"), "{}").unwrap();
        fs::write(config.join("state/notified-state.json"), "{}").unwrap();
        fs::write(config.join("state/notifications.json.tmp"), "[half").unwrap();
        fs::create_dir_all(config.join("logs")).unwrap();
        fs::write(config.join("logs/2026-12-17-warnings.log"), "warn").unwrap();
        assert!(
            !unpack(&archive(&config, "config").unwrap())
                .iter()
                .any(|f| f.0.ends_with(".tmp")),
            "half-written files are left out"
        );
        assert!(
            back_up(&config, &dir, 2000).unwrap().is_none(),
            "records only"
        );
        fs::write(config.join("state/web-cert.pem"), "cert").unwrap();
        assert_eq!(back_up(&config, &dir, 1500).unwrap().unwrap().time, 1500);
        fs::write(config.join("hostname"), "nas\n").unwrap();
        // The clock went back: still after the newest.
        assert_eq!(back_up(&config, &dir, 500).unwrap().unwrap().time, 1501);
        for i in 0..KEEP as u64 + 3 {
            fs::write(config.join("hostname"), format!("n{i}")).unwrap();
            back_up(&config, &dir, 3000 + i).unwrap().unwrap();
        }
        let kept = backups(&dir);
        assert_eq!(kept.len(), KEEP);
        assert_eq!(kept[0].time, 3000 + KEEP as u64 + 2, "newest first");
        let newest = unpack(&fs::read(&kept[0].path).unwrap());
        let host = newest.iter().find(|f| f.0 == "config/hostname").unwrap();
        assert_eq!(host.1, format!("n{}", KEEP + 2).as_bytes());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn copies_on_several_disks_are_listed_once() {
        let root = temp("copies");
        let config = root.join("config");
        fs::create_dir_all(&config).unwrap();
        fs::write(config.join("hostname"), "tower\n").unwrap();
        let dirs: Vec<PathBuf> = (1..=3)
            .map(|d| root.join(format!("disk{d}")).join(BACKUP_DIR))
            .collect();
        // What the server notes meanwhile makes no difference between them.
        let data = archive(&config, "config").unwrap();
        for d in &dirs {
            keep(&data, d, 1000).unwrap().unwrap();
            fs::create_dir_all(config.join("state")).unwrap();
            fs::write(config.join("state/notifications.json"), "[1]").unwrap();
        }
        // Disk 3 also has an older one of its own.
        fs::write(config.join("hostname"), "old\n").unwrap();
        back_up(&config, &root.join("other"), 900).unwrap();
        fs::rename(
            root.join("other/stick-900.tar"),
            dirs[2].join("stick-900.tar"),
        )
        .unwrap();
        let list = backups_in(&dirs);
        assert_eq!(list.len(), 2, "{list:?}");
        assert_eq!(list[0].time, 1000);
        assert_eq!(list[0].path, dirs[0].join("stick-1000.tar"));
        assert_eq!(
            list[0].copies,
            [
                dirs[1].join("stick-1000.tar"),
                dirs[2].join("stick-1000.tar")
            ]
        );
        assert_eq!(list[1].time, 900);
        assert!(list[1].copies.is_empty());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn restores_parts_of_a_backup() {
        let root = temp("parts");
        let old = root.join("old");
        for d in ["paritas/compose/web", "users", "samba", "state"] {
            fs::create_dir_all(old.join(d)).unwrap();
        }
        let shares = |name: &str, cache: &str| {
            format!(
                r#"{{"shares":[{{"name":"{name}"}}],"cache":{{"uuid":"{cache}","filesystem":"xfs"}}}}"#
            )
        };
        fs::write(old.join("hostname"), "tower\n").unwrap();
        fs::write(old.join("paritas/shares.json"), shares("media", "old-disk")).unwrap();
        fs::write(old.join("paritas/compose/web/compose.yaml"), "a").unwrap();
        fs::write(old.join("users/passwd"), "alice:x").unwrap();
        fs::write(old.join("samba/passdb.tdb"), "alice's").unwrap();
        let tar = archive(&old, "config").unwrap();

        let new = root.join("new");
        for d in ["paritas", "users", "samba"] {
            fs::create_dir_all(new.join(d)).unwrap();
        }
        fs::write(new.join("hostname"), "other\n").unwrap();
        fs::write(new.join("paritas/shares.json"), shares("found", "new-disk")).unwrap();
        fs::write(new.join("paritas/ups.json"), "ups").unwrap();
        fs::write(new.join("users/passwd"), "bob:x").unwrap();
        fs::write(new.join("samba/secrets.tdb"), "made by smbd").unwrap();

        let read = |p: &str| fs::read_to_string(new.join(p)).unwrap();
        let r = restore_parts(&tar, &new, &[Part::Shares]).unwrap();
        assert_eq!((r.written, r.removed), (1, 0));
        let file = crate::shares::SharesFile::load(&new.join("paritas/shares.json")).unwrap();
        assert_eq!(file.shares[0].name, "media");
        assert_eq!(file.cache.unwrap().uuid, "new-disk", "the cache stays");
        assert_eq!(read("hostname"), "other\n");
        assert_eq!(read("users/passwd"), "bob:x");

        restore_parts(&tar, &new, &[Part::Users, Part::Apps]).unwrap();
        assert_eq!(read("users/passwd"), "alice:x");
        assert_eq!(read("samba/passdb.tdb"), "alice's");
        assert!(!new.join("samba/secrets.tdb").exists());
        assert_eq!(read("paritas/compose/web/compose.yaml"), "a");
        assert_eq!(read("hostname"), "other\n");
        assert_eq!(read("paritas/ups.json"), "ups");

        let none = restore_parts(&tar, &new, &[Part::Notifications]).unwrap_err();
        assert!(none.contains("no notifications"), "{none}");
        assert!(Part::parse("cache").is_err());
        for p in Part::ALL {
            assert_eq!(Part::parse(p.name()), Ok(p));
        }
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn restores_a_backup() {
        let root = temp("restore");
        let old = root.join("old");
        fs::create_dir_all(old.join("paritas")).unwrap();
        fs::create_dir_all(old.join("state/health")).unwrap();
        fs::create_dir_all(old.join("users")).unwrap();
        fs::write(old.join("hostname"), "tower\n").unwrap();
        fs::write(old.join("paritas/shares.json"), "{\"media\":{}}").unwrap();
        fs::write(old.join("users/root"), "$6$hash").unwrap();
        fs::write(old.join("state/health/sda.json"), "old health").unwrap();
        let tar = archive(&old, "config").unwrap();
        assert!(configured(&old));

        // A new stick: keys and a certificate from its first boot, a
        // record, no settings.
        let new = root.join("new");
        fs::create_dir_all(new.join("ssh")).unwrap();
        fs::create_dir_all(new.join("state")).unwrap();
        fs::create_dir_all(new.join("paritas")).unwrap();
        fs::write(new.join("ssh/ssh_host_ed25519_key"), "new key").unwrap();
        fs::write(new.join("state/notifications.json"), "[new]").unwrap();
        fs::write(new.join("state/web-cert.pem"), "new cert").unwrap();
        fs::create_dir_all(new.join("samba")).unwrap();
        fs::write(new.join("samba/secrets.tdb"), "made by smbd").unwrap();
        fs::create_dir_all(new.join("paritas")).unwrap();
        fs::write(new.join("paritas/web-password.code"), "ABCD-EFGH").unwrap();
        assert!(
            !configured(&new),
            "keys, a certificate, Samba's files and the setup code are not settings"
        );
        let arrays = new.join("paritas/arrays.json");
        fs::write(&arrays, "{\"arrays\":[]}").unwrap();
        assert!(!configured(&new), "nor is what arrays were found");
        fs::remove_file(arrays).unwrap();

        fs::create_dir_all(new.join("users")).unwrap();
        fs::write(new.join("users/numbers"), "3004\n").unwrap();
        let r = restore(&tar, &new).unwrap();
        assert_eq!(r.written, 4);
        let numbers = fs::read_to_string(new.join("users/numbers")).unwrap();
        assert_eq!(numbers, "3004\n", "numbers given stay given");
        fs::remove_file(new.join("users/numbers")).unwrap();
        assert_eq!(fs::read_to_string(new.join("hostname")).unwrap(), "tower\n");
        assert_eq!(
            fs::read_to_string(new.join("paritas/shares.json")).unwrap(),
            "{\"media\":{}}"
        );
        assert_eq!(
            fs::read_to_string(new.join("state/health/sda.json")).unwrap(),
            "old health"
        );
        // The new stick's own settings that the backup lacks go; its
        // records stay.
        assert_eq!(r.removed, 4);
        assert!(!new.join("samba/secrets.tdb").exists());
        assert!(!new.join("ssh/ssh_host_ed25519_key").exists());
        assert!(!new.join("state/web-cert.pem").exists());
        assert_eq!(
            fs::read_to_string(new.join("state/notifications.json")).unwrap(),
            "[new]"
        );
        assert!(configured(&new));
        assert_eq!(settings(&archive(&new, "config").unwrap()), settings(&tar));
        let leftovers: Vec<_> = fs::read_dir(&new)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".restore"))
            .collect();
        assert!(leftovers.is_empty());
        fs::remove_dir_all(&root).unwrap();
    }

    /// A ustar header for `name`, of type `kind` and `size` bytes, with its
    /// checksum.
    fn raw_header(name: &str, kind: u8, size: usize) -> Vec<u8> {
        let mut h = Vec::new();
        header(&mut h, name, size as u64, 0, kind, 0o600).unwrap();
        h
    }

    #[test]
    fn an_empty_setting_is_filled_from_the_newest_backup_that_has_it() {
        let root = temp("refill");
        let (config, dir) = (root.join("config"), root.join("backups"));
        fs::create_dir_all(config.join("paritas/compose/web")).unwrap();
        let file = |name: &str| config.join(name);
        let (shares, docker) = (file("paritas/shares.json"), file("paritas/docker.json"));
        let others = ["timeservers", "paritas/compose/web/x.json"];
        fs::write(&shares, r#"{"shares":[]}"#).unwrap();
        for f in others {
            fs::write(file(f), "192.0.2.1").unwrap();
        }
        back_up(&config, &dir, 1000).unwrap().unwrap();
        fs::write(&shares, r#"{"shares":[{"name":"media"}]}"#).unwrap();
        fs::write(&docker, "{}").unwrap();
        back_up(&config, &dir, 2000).unwrap().unwrap();
        let dirs = [dir.clone()];
        assert_eq!(refill(&config, &dirs), []);
        // A power cut empties them, and that is backed up as well. What may be
        // empty is left so.
        for f in ["paritas/shares.json", "paritas/docker.json"]
            .iter()
            .chain(&others)
        {
            fs::write(file(f), "").unwrap();
        }
        back_up(&config, &dir, 3000).unwrap().unwrap();
        // One has a whole copy beside it, which is newer.
        fs::write(crate::record::tmp_of(&docker), "{\"on\":true}").unwrap();
        let filled = refill(&config, &dirs);
        let from = dir.join("stick-2000.tar");
        assert_eq!(filled, [("config/paritas/shares.json".to_string(), from)]);
        assert!(fs::read_to_string(&shares).unwrap().contains("media"));
        assert_eq!(fs::read(&docker).unwrap(), b"{\"on\":true}");
        for f in &others {
            assert_eq!(fs::read(file(f)).unwrap(), b"", "{f}");
        }
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_recovery_drive_restores_itself_once() {
        let dir = temp("recover");
        let old = dir.join("old/config");
        fs::create_dir_all(old.join("paritas")).unwrap();
        fs::write(old.join("paritas/shares.json"), "{}").unwrap();
        fs::write(old.join("hostname"), "tower\n").unwrap();
        let disk = dir.join("disk1");
        back_up(&old, &disk, 1000).unwrap().unwrap();
        // A newer backup, damaged: the one before is used.
        fs::write(disk.join("stick-2000.tar"), "not a backup").unwrap();
        let dirs = [disk];

        let new = dir.join("new/config");
        fs::create_dir_all(&new).unwrap();
        assert_eq!(recover(&new, &dirs), Recovery::None, "not asked");
        fs::write(new.join(RECOVER), "").unwrap();
        assert!(
            matches!(recover(&new, &dirs), Recovery::Restored(p) if p.ends_with("stick-1000.tar"))
        );
        assert_eq!(fs::read_to_string(new.join("hostname")).unwrap(), "tower\n");
        assert!(!new.join(RECOVER).exists());
        assert_eq!(recover(&new, &dirs), Recovery::None, "once");

        // Settings made since are kept.
        fs::write(new.join("hostname"), "mine\n").unwrap();
        fs::write(new.join(RECOVER), "").unwrap();
        assert_eq!(recover(&new, &dirs), Recovery::None);
        assert_eq!(fs::read_to_string(new.join("hostname")).unwrap(), "mine\n");
        // Nothing to restore: said, once.
        let bare = dir.join("bare/config");
        fs::create_dir_all(&bare).unwrap();
        fs::write(bare.join(RECOVER), "").unwrap();
        assert!(matches!(recover(&bare, &[]), Recovery::Failed(w) if w.contains("no backup")));
        assert_eq!(recover(&bare, &[]), Recovery::None);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn refuses_what_is_not_a_backup() {
        let root = temp("refuse");
        let config = root.join("config");
        fs::create_dir_all(&config).unwrap();
        fs::write(config.join("hostname"), "keep\n").unwrap();
        let end = vec![0u8; 1024];
        let file = |name: &str| {
            let mut t = raw_header(name, b'0', 1);
            t.push(b'x');
            t.resize(t.len().next_multiple_of(512), 0);
            t.extend_from_slice(&end);
            t
        };
        for (tar, why) in [
            (file("config/../escape"), "not in the settings folder"),
            (file("/etc/passwd"), "not in the settings folder"),
            (file("other/file"), "not in the settings folder"),
            (file("config//x"), "not in the settings folder"),
            (
                {
                    let mut t = raw_header("config/link", b'2', 0);
                    t.extend_from_slice(&end);
                    t
                },
                "neither a file nor a folder",
            ),
            (file("config/x")[..600].to_vec(), "ends early"),
            (b"PK\x03\x04 a zip file".repeat(40), "not a tar archive"),
            (
                {
                    let mut t = raw_header("config", b'5', 0);
                    t.extend_from_slice(&end);
                    t
                },
                "holds no settings",
            ),
        ] {
            let e = restore(&tar, &config).unwrap_err();
            assert!(e.contains(why), "{e} (wanted: {why})");
        }
        assert_eq!(
            fs::read_to_string(config.join("hostname")).unwrap(),
            "keep\n"
        );
        assert!(!root.join("escape").exists());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn mounts() {
        let m = "/dev/sdb1 /boot vfat rw,noatime 0 0\n\
                 /dev/ublkb1 /mnt/disk2 xfs rw 0 0\n\
                 /dev/ublkb0 /mnt/disk1 xfs rw 0 0\n\
                 /dev/ublkb9 /mnt/disk10 xfs rw 0 0\n\
                 mergerfs /mnt/user/media fuse.mergerfs rw 0 0\n";
        let root = Path::new("/mnt");
        assert_eq!(
            mounted_disks(m, root),
            [
                Path::new("/mnt/disk1"),
                Path::new("/mnt/disk2"),
                Path::new("/mnt/disk10")
            ]
        );
        assert_eq!(
            backup_dirs(m, root),
            [
                Path::new("/mnt/disk1").join(BACKUP_DIR),
                Path::new("/mnt/disk2").join(BACKUP_DIR),
                Path::new("/mnt/disk10").join(BACKUP_DIR)
            ]
        );
        assert_eq!(mount_of(m, "/boot"), Some(("/dev/sdb1".into(), false)));
        let ro = format!("{m}/dev/sdb1 /boot vfat ro,noatime 0 0\n");
        assert_eq!(
            mount_of(&ro, "/boot"),
            Some(("/dev/sdb1".into(), true)),
            "the last mount wins"
        );
        assert_eq!(mount_of(m, "/nowhere"), None);
    }

    #[test]
    fn stick_changes() {
        let ok = StickStatus {
            present: true,
            device: Some("/dev/sdb1".into()),
            bytes: 1000 << 20,
            free: 500 << 20,
            io_errors: Some(0),
            ..StickStatus::default()
        };
        assert!(changes(&ok, &ok).is_empty());
        let subjects = |new: &StickStatus| -> Vec<String> {
            changes(&ok, new).into_iter().map(|c| c.1).collect()
        };
        let mut s = ok.clone();
        s.read_only = true;
        s.io_errors = Some(2);
        assert_eq!(
            subjects(&s),
            [
                "The USB stick is read-only",
                "The USB stick had 2 I/O errors"
            ]
        );
        let mut s = ok.clone();
        s.free = 10 << 20;
        assert_eq!(subjects(&s), ["The USB stick is nearly full"]);
        let mut s = ok.clone();
        s.device = None;
        assert_eq!(subjects(&s), ["The USB stick is gone"]);
        let off = StickStatus::default();
        assert!(
            changes(&off, &off).is_empty(),
            "not the Paritas OS: nothing"
        );
        // At a server's start, trouble already there is told; I/O errors
        // since boot are not.
        assert!(changes(&ok.as_if_well(), &ok).is_empty());
        let mut s = ok.clone();
        s.read_only = true;
        s.io_errors = Some(3);
        assert_eq!(
            changes(&s.as_if_well(), &s)
                .into_iter()
                .map(|c| c.1)
                .collect::<Vec<_>>(),
            ["The USB stick is read-only"]
        );
        let mut s = ok.clone();
        s.device = None;
        assert_eq!(changes(&s.as_if_well(), &s)[0].1, "The USB stick is gone");
    }
}

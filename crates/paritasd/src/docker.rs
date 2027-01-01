//! Docker, and Compose projects, on the Paritas OS.
//!
//! Docker keeps its images, containers and volumes on one data disk
//! (`.paritas/docker` at its top: an overlay filesystem cannot sit on a
//! share's mergerfs), so it runs only while the array is started: the
//! server starts the engine once the disks are mounted and stops it, and
//! its containers, before unmounting them. Its unit is not enabled at
//! boot, where its data would land in memory.
//!
//! A Compose project is a `compose.yaml` kept with the settings, on the
//! stick (`/etc/paritas/compose/<name>/`), so it survives the loss of a
//! disk and is in the settings' backups; what it keeps goes on the array.
//! Relative paths in it (`./config`) are taken from the project's folder in
//! the `appdata` share, on Docker's disk (`/mnt/disk2/appdata/<name>`).
//! Projects start with Docker unless set not to (`docker compose up -d`);
//! their containers' own restart policies apply as well.

pub use paritas_core::recovery::Member;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// Where Docker's settings are kept by default.
pub const DEFAULT_CONFIG: &str = "/etc/paritas/docker.json";
/// Where Compose projects are kept by default.
pub const DEFAULT_PROJECTS: &str = "/etc/paritas/compose";
/// Docker's data, at the top of its disk.
pub const DATA_DIR: &str = ".paritas/docker";
/// The share holding each project's folder, on Docker's disk.
pub const APPDATA: &str = "appdata";
/// A project's Compose file.
pub const COMPOSE_FILE: &str = "compose.yaml";
/// A project's variables, beside it: `NAME=value` lines, used where the
/// Compose file says `${NAME}`.
pub const ENV_FILE: &str = ".env";
/// The largest Compose file taken.
pub const MAX_COMPOSE: usize = 256 * 1024;
/// The names of the variables in the text of an [`ENV_FILE`].
pub fn variables(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.starts_with('#'))
        .filter_map(|l| l.strip_prefix("export ").unwrap_or(l).split_once('='))
        .map(|(name, _)| name.trim().to_string())
        .filter(|n| !n.is_empty())
        .collect()
}

/// The engine's settings file, written at each start.
pub const DAEMON_JSON: &str = "/etc/docker/daemon.json";
/// The boot stick, as mounted by the Paritas OS.
pub const STICK_ROOT: &str = "/boot";
/// Docker's filesystem image on the stick, for [`Location::Stick`]: the
/// stick is FAT, which Docker cannot keep its data on.
pub const STICK_IMAGE: &str = "docker.img";
/// Where that image is mounted.
pub const STICK_MOUNT: &str = "/run/paritas/docker";
/// The largest image: FAT keeps no file of 4 GiB or more.
pub const STICK_IMAGE_MAX: u64 = 4 * 1024 * 1024 * 1024 - 1024 * 1024;
/// Space left free on the stick beside the image: room for an update's
/// new system.
pub const STICK_KEEP_FREE: u64 = 1024 * 1024 * 1024;

/// Where Docker keeps its data.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Location {
    /// The data disk with the most free space when first started, kept
    /// while it is there.
    #[default]
    Auto,
    /// A filesystem image on the boot stick.
    Stick,
    /// The cache, outside the array.
    Cache,
    /// This data disk (by slot).
    Disk(usize),
}

impl Location {
    /// From a user's words: `auto`, `usb` (or `stick`, `boot-usb`),
    /// `cache`, or a data disk such as `disk2`.
    pub fn parse(words: &str) -> Result<Location, String> {
        let w = words.trim().to_ascii_lowercase().replace([' ', '_'], "-");
        match w.as_str() {
            "auto" => Ok(Location::Auto),
            "usb" | "stick" | "boot-usb" | "boot-stick" => Ok(Location::Stick),
            "cache" => Ok(Location::Cache),
            _ => match crate::names::parse_member(words) {
                Ok(Member::Data(slot)) => Ok(Location::Disk(slot)),
                _ => Err(format!(
                    "{words:?}: Docker's data goes on auto (a data disk chosen), cache, usb (the \
                     boot stick) or a data disk such as disk2"
                )),
            },
        }
    }

    /// As [`Location::parse`] takes it: `auto`, `usb`, `cache`, `disk2`.
    pub fn value(&self) -> String {
        match self {
            Location::Auto => "auto".into(),
            Location::Stick => "usb".into(),
            Location::Cache => "cache".into(),
            Location::Disk(slot) => format!("disk{}", slot + 1),
        }
    }
}

/// Docker's settings.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DockerConfig {
    /// Whether Docker runs while the array is started.
    #[serde(default)]
    pub enabled: bool,
    /// Where its data is.
    #[serde(default)]
    pub location: Location,
    /// For [`Location::Auto`]: the data disk chosen, kept while it is there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chosen: Option<usize>,
    /// The pool it is on, by UUID, whatever `location` says (see
    /// [`crate::pools`]): a version that knows no pools can read the rest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pool: Option<String>,
    /// Projects not started with Docker.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub manual: BTreeSet<String>,
    /// Whether the registries are not asked for newer images.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub no_update_checks: bool,
    /// Registries of one's own.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub registries: Vec<crate::docker_registries::Registry>,
}

/// Docker as the server sees it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DockerInfo {
    /// Why Docker cannot be used here, if it cannot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable: Option<String>,
    /// Whether Docker runs while the array is started.
    pub enabled: bool,
    /// Where its data is: `auto`, `usb`, `cache` or a data disk, `disk2`.
    pub location: String,
    /// The data disk holding its data (chosen, for `auto`), by name
    /// (`disk 2`); `None` on the stick, or before `auto` has chosen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disk: Option<String>,
    /// Where its data is, while started.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_dir: Option<String>,
    /// Whether the engine runs.
    pub running: bool,
    /// The engine's version, while it runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// The server's time zone, for new projects.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timezone: Option<String>,
    /// Why the engine did not start, if it did not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// The Compose projects, by name.
    pub projects: Vec<ProjectInfo>,
    /// Newer images for the containers.
    #[serde(default)]
    pub updates: UpdatesInfo,
    /// Registries of one's own.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub registries: Vec<crate::docker_registries::RegistryInfo>,
    /// Whether containers can be given graphics (`/dev/dri`).
    #[serde(default)]
    pub graphics: bool,
    /// Whether they can compute on an AMD card (`/dev/kfd`).
    #[serde(default)]
    pub rocm: bool,
}

/// What is known of newer images (see [`crate::docker_updates`]).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdatesInfo {
    /// Whether they are looked for every day.
    pub on: bool,
    /// When they were last looked for, in seconds since 1970; 0 for never.
    pub asked: u64,
    /// The images that have a newer one, as the containers name them.
    #[serde(default)]
    pub newer: Vec<String>,
    /// Those that could not be looked up, and why.
    #[serde(default)]
    pub unknown: BTreeMap<String, String>,
}

/// A Compose project.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectInfo {
    /// Its name, also Compose's project name.
    pub name: String,
    /// Whether it starts with Docker.
    pub autostart: bool,
    /// Its folder, for relative paths, while Docker runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    /// Its containers.
    pub containers: Vec<Container>,
    /// The names of the variables in its [`ENV_FILE`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub variables: Vec<String>,
    /// Those of its images that have a newer one: *update* gets them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub newer: Vec<String>,
    /// What is being done to it (`up`, `pull`…), if anything.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub busy: Option<String>,
    /// How far that is, in words, while images are downloaded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<String>,
    /// Why the last thing done to it failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// The shares it names that there are none of, if it was not started
    /// for that.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missing_shares: Vec<String>,
}

/// A container of a project, as `docker ps` lists it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Container {
    /// Its ID, shortened to 12 characters.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub id: String,
    /// The service it runs.
    pub service: String,
    /// The container's name.
    pub name: String,
    /// Its image.
    pub image: String,
    /// `running`, `exited`, `restarting`, `created`, `paused`…
    pub state: String,
    /// Docker's words: `Up 2 hours (healthy)`, `Exited (0) 5 minutes ago`.
    pub status: String,
    /// The ports it publishes: `0.0.0.0:8080->80/tcp`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub ports: String,
}

/// What can be done to a project.
pub const ACTIONS: [&str; 5] = ["up", "down", "restart", "pull", "update"];

/// Checks a project's name: what Compose takes as a project name, up to
/// 40 characters: lowercase letters, digits, `-` and `_`, starting with a
/// letter or digit.
pub fn check_name(name: &str) -> Result<(), String> {
    let first_ok = name
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
    let ok = first_ok
        && name.len() <= 40
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_');
    if ok {
        Ok(())
    } else {
        Err(format!(
            "{name:?} is not a project name: up to 40 lowercase letters, digits, - and _, \
             starting with a letter or digit"
        ))
    }
}

/// The engine's settings: its data on the disk, logs kept by size, and what
/// it needs to know of `registries`.
pub fn daemon_json(data_root: &Path, registries: &[crate::docker_registries::Registry]) -> String {
    let mut json = serde_json::json!({
        "data-root": data_root,
        "log-driver": "local",
    });
    for (key, value) in crate::docker_registries::engine_settings(registries) {
        json[key] = value;
    }
    serde_json::to_string_pretty(&json).expect("serialises") + "\n"
}

/// The size of Docker's image on a stick with `free` bytes free: as large
/// as FAT allows (on a stick of 16 GB or more), if [`STICK_KEEP_FREE`] is
/// left beside it; `None` if not.
pub fn stick_image_size(free: u64) -> Option<u64> {
    (free >= STICK_IMAGE_MAX + STICK_KEEP_FREE).then_some(STICK_IMAGE_MAX)
}

/// The containers of each Compose project, from `docker ps -a --format
/// json` (one JSON object a line).
pub fn parse_ps(text: &str) -> BTreeMap<String, Vec<Container>> {
    #[derive(Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct Line {
        #[serde(default, rename = "ID")]
        id: String,
        #[serde(default)]
        names: String,
        #[serde(default)]
        image: String,
        #[serde(default)]
        state: String,
        #[serde(default)]
        status: String,
        #[serde(default)]
        ports: String,
        #[serde(default)]
        labels: String,
    }
    let mut found: BTreeMap<String, Vec<Container>> = BTreeMap::new();
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let Ok(l) = serde_json::from_str::<Line>(line) else {
            continue;
        };
        let label = |key: &str| {
            l.labels
                .split(',')
                .find_map(|kv| kv.strip_prefix(key)?.strip_prefix('='))
                .map(str::to_string)
        };
        let Some(project) = label("com.docker.compose.project") else {
            continue;
        };
        found.entry(project).or_default().push(Container {
            service: label("com.docker.compose.service").unwrap_or_default(),
            id: l.id.chars().take(12).collect(),
            name: l.names,
            image: l.image,
            state: l.state,
            status: l.status,
            ports: l.ports,
        });
    }
    for list in found.values_mut() {
        list.sort_by(|a, b| a.service.cmp(&b.service).then(a.name.cmp(&b.name)));
    }
    found
}

/// Where the shares are mounted, each in a folder of its name.
const SHARES: &str = "/mnt/user";

/// The folders under the shares that the services in `config` are given,
/// from `docker compose config --format json`.
pub(crate) fn share_folders(config: &str) -> BTreeSet<PathBuf> {
    let config: serde_json::Value = serde_json::from_str(config).unwrap_or_default();
    let services = config["services"].as_object();
    services
        .into_iter()
        .flat_map(|s| s.values())
        .filter_map(|s| s["volumes"].as_array())
        .flatten()
        .filter(|v| v["type"] == "bind")
        .filter_map(|v| v["source"].as_str().map(PathBuf::from))
        .filter(|p| share_of(p).is_some())
        .collect()
}

/// The folders under `own`, a project's folder, that services in `config`
/// are given and want for a user of their own (their label `paritas.owner`,
/// such as `1000:1000`): each, and that user and group.
pub(crate) fn owned_folders(config: &str, own: &Path) -> Vec<(PathBuf, u32, u32)> {
    let config: serde_json::Value = serde_json::from_str(config).unwrap_or_default();
    let mut found = Vec::new();
    for service in config["services"].as_object().into_iter().flatten() {
        let owner = service.1["labels"]["paritas.owner"].as_str();
        let ids = owner
            .and_then(|o| o.split_once(':'))
            .and_then(|(u, g)| Some((u.parse::<u32>().ok()?, g.parse::<u32>().ok()?)));
        let Some((user, group)) = ids else { continue };
        for v in service.1["volumes"].as_array().into_iter().flatten() {
            let Some(source) = v["source"].as_str().map(PathBuf::from) else {
                continue;
            };
            let plain = source
                .components()
                .all(|c| !matches!(c, std::path::Component::ParentDir));
            if v["type"] == "bind" && plain && source != own && source.starts_with(own) {
                found.push((source, user, group));
            }
        }
    }
    found
}

/// The share a folder is in, by its name.
fn share_of(path: &Path) -> Option<String> {
    let inside = path.strip_prefix(SHARES).ok()?.components().next()?;
    match inside {
        std::path::Component::Normal(name) => Some(name.to_string_lossy().into_owned()),
        _ => None,
    }
}

/// Docker's words for a port that something else has, in plainer ones.
pub(crate) fn port_taken(said: &str) -> Option<String> {
    if !said.contains("address already in use") && !said.contains("port is already allocated") {
        return None;
    }
    let port: u16 = said
        .split(|c: char| !(c.is_ascii_digit() || c == ':' || c == '.'))
        .filter_map(|w| w.trim_end_matches(':').rsplit_once(':')?.1.parse().ok())
        .next_back()?;
    let by = match port {
        80 | 443 => "Paritas's own web page",
        22 => "the server's SSH",
        139 | 445 => "the server's shares (SMB)",
        111 | 2049 => "the server's shares (NFS)",
        _ => "another container, or the server itself",
    };
    Some(format!(
        "port {port} is used already, by {by}. Choose another in the Compose file, on the left \
         of the colon"
    ))
}

/// Whether what Docker said while downloading is likely to pass by itself:
/// a registry that is busy, or a connection that was lost.
fn passes(said: &str) -> bool {
    [
        "toomanyrequests",
        "TLS handshake timeout",
        "i/o timeout",
        "connection reset by peer",
        "unexpected EOF",
        "502 Bad Gateway",
        "503 Service Unavailable",
        "504 Gateway",
        "request canceled while waiting for connection",
    ]
    .iter()
    .any(|w| said.contains(w))
        // Its limit for who is not logged in, which lasts for hours.
        && !said.contains("pull rate limit")
}

/// Why a project is not started that names shares there are none of.
pub fn no_such_shares(names: &[String]) -> String {
    let list = |f: fn(&String) -> String| names.iter().map(f).collect::<Vec<_>>().join(", ");
    let (these, them) = if names.len() == 1 {
        ("share", "it")
    } else {
        ("shares", "them")
    };
    format!(
        "there is no {these} {}, which it keeps files in ({}): what it wrote there would be in \
         memory only, and lost at the next start. Make {them} first (Shares, or paritas share \
         set), or name another folder",
        list(|n| n.clone()),
        list(|n| format!("{SHARES}/{n}")),
    )
}

/// How far the download of a project's images is, from what `docker
/// compose --progress plain` prints: a line for each change to a layer.
#[derive(Default)]
pub(crate) struct Pull {
    /// The layers being downloaded or unpacked, by ID: how much of how much
    /// is there, and whether it is being unpacked.
    layers: BTreeMap<String, (u64, u64, bool)>,
}

impl Pull {
    /// Takes a line, if it is about a layer.
    pub(crate) fn hear(&mut self, line: &str) -> bool {
        let Some((id, what)) = line.trim().split_once(' ') else {
            return false;
        };
        if id.len() != 12 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
            return false;
        }
        let amounts = || {
            let (now, all) = what.rsplit(' ').next()?.split_once('/')?;
            Some((size(now)?, size(all)?))
        };
        let layer = self.layers.entry(id.to_string()).or_default();
        if what.starts_with("Downloading") {
            if let Some((now, all)) = amounts() {
                *layer = (now, all, false);
            }
        } else if what.starts_with("Extracting") {
            if let Some((_, all)) = amounts() {
                *layer = (all, all, true);
            }
        } else if what.starts_with("Download complete") || what.starts_with("Verifying") {
            layer.0 = layer.1;
        } else if what.starts_with("Pull complete") || what.starts_with("Already exists") {
            *layer = (layer.1, layer.1, false);
        }
        true
    }

    /// In words: `downloading, 312 MB of 843 MB`, or `unpacking 843 MB`.
    pub(crate) fn words(&self) -> Option<String> {
        let sum = |f: fn(&(u64, u64, bool)) -> u64| {
            let all = self.layers.values().map(f);
            all.fold(0u64, u64::saturating_add)
        };
        let (now, all) = (sum(|l| l.0), sum(|l| l.1));
        let mb = |b: u64| format!("{} MB", b.div_ceil(1_000_000));
        if all == 0 {
            None
        } else if now < all {
            Some(format!("downloading, {} of {}", mb(now), mb(all)))
        } else if self.layers.values().any(|l| l.2) {
            Some(format!("unpacking {}", mb(all)))
        } else {
            None
        }
    }
}

/// Docker's way to write a size: `12.13MB`, `310.7kB`, `512B`.
fn size(words: &str) -> Option<u64> {
    let at = words.find(|c: char| c.is_ascii_alphabetic())?;
    let number: f64 = words[..at].parse().ok()?;
    let unit = match &words[at..] {
        "B" => 1.0,
        "kB" => 1e3,
        "MB" => 1e6,
        "GB" => 1e9,
        _ => return None,
    };
    Some((number * unit) as u64)
}

/// Whether a filesystem is mounted at `point`, as the system sees it.
fn mounted(point: &Path) -> bool {
    #[cfg(target_os = "linux")]
    return crate::shares::is_mount_point(point);
    #[cfg(not(target_os = "linux"))]
    return point.is_dir() && false;
}

/// Runs the engine's programs. The server's runs them in the system's
/// mount namespace; tests give their own.
pub trait Programs: Send + Sync {
    /// Runs `program` with `args`: its output, or why it failed.
    fn run(&self, program: &str, args: &[&str]) -> Result<String, String>;
    /// Writes `text` to the system's `path`.
    fn write(&self, path: &Path, text: &str) -> Result<(), String>;
    /// The system's `path`, as the server reaches it.
    fn host(&self, path: &Path) -> PathBuf {
        path.to_path_buf()
    }
    /// Makes the system's folder `path`, in one that is there, for all who
    /// may use the shares; one that is there already is left as it is.
    fn make_folder(&self, path: &Path) -> Result<(), String> {
        #[cfg(target_os = "linux")]
        return crate::shares::make_share_dir(path);
        #[cfg(not(target_os = "linux"))]
        Err(format!("{}: Linux only", path.display()))
    }
    /// Makes the system's folder `path` for a user and a group, by number;
    /// one that is there already is left as it is.
    fn make_owned(&self, path: &Path, user: u32, group: u32) -> Result<(), String> {
        let at = self.host(path);
        if at.exists() {
            return Ok(());
        }
        std::fs::create_dir_all(&at).map_err(|e| format!("{}: {e}", path.display()))?;
        #[cfg(unix)]
        std::os::unix::fs::chown(&at, Some(user), Some(group))
            .map_err(|e| format!("{}: {e}", path.display()))?;
        #[cfg(not(unix))]
        let _ = (user, group);
        Ok(())
    }
    /// Whether a filesystem is mounted on the system's `point`.
    fn mounted(&self, point: &Path) -> bool;
    /// Bytes free on the filesystem holding the system's `path`.
    fn free(&self, path: &Path) -> Option<u64>;
    /// Asks the QEMU monitor (`greets`) or guest agent on the system's
    /// socket `path` for `command`, waiting up to `wait`.
    fn ask(
        &self,
        path: &Path,
        command: &str,
        greets: bool,
        wait: std::time::Duration,
    ) -> Result<serde_json::Value, String> {
        #[cfg(unix)]
        return crate::vms::ask(&self.host(path), command, greets, wait);
        #[cfg(not(unix))]
        {
            let _ = (path, command, greets, wait);
            Err("Linux only".into())
        }
    }
    /// Asks the Docker engine for `path` of its API: the answer's body.
    fn engine(&self, path: &str) -> Result<String, String> {
        #[cfg(unix)]
        return engine_get(&self.host(Path::new("/run/docker.sock")), path, None);
        #[cfg(not(unix))]
        Err(format!("{path}: Linux only"))
    }
    /// The same, with what the engine logs in to a registry with.
    fn engine_as(&self, path: &str, login: Option<&str>) -> Result<String, String> {
        let _ = login;
        self.engine(path)
    }
    /// Runs `program` with `args`, and has `hear` take each line it writes
    /// to standard error as it comes; those it does not take say why it
    /// failed.
    fn listen(
        &self,
        program: &str,
        args: &[&str],
        hear: &mut dyn FnMut(&str) -> bool,
    ) -> Result<(), String> {
        let _ = hear;
        self.run(program, args).map(drop)
    }
    /// Runs `program` with `args`, telling it `input`: its output.
    fn feed(&self, program: &str, args: &[&str], input: &str) -> Result<String, String> {
        #[cfg(target_os = "linux")]
        return crate::fs::host_feed(program, args, input);
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (args, input);
            Err(format!("{program}: Linux only"))
        }
    }
    /// Fetches `url`, of at most `limit` bytes, to the system's `path`: see
    /// [`crate::download::to_file`].
    fn download(
        &self,
        url: &str,
        path: &Path,
        limit: u64,
        go_on: &dyn Fn(u64, u64) -> bool,
    ) -> Result<(), String> {
        crate::download::to_file(url, &self.host(path), limit, go_on)
    }
    /// A file's SHA-256, by the system's `path`.
    fn sha256(&self, path: &Path) -> Result<String, String> {
        crate::update::sha256_file(&self.host(path)).map_err(|e| e.to_string())
    }
    /// How long to wait where a user would wait `usual`: tests are quicker.
    fn patience(&self, usual: std::time::Duration) -> std::time::Duration {
        usual
    }
}

/// `GET path` from the engine listening on `socket`. HTTP/1.0, so that the
/// answer is sent whole and the connection closed after it.
#[cfg(unix)]
fn engine_get(socket: &Path, path: &str, login: Option<&str>) -> Result<String, String> {
    use std::io::{Read, Write};
    let why = |e: std::io::Error| format!("Docker does not answer: {e}");
    let mut s = std::os::unix::net::UnixStream::connect(socket).map_err(why)?;
    s.set_read_timeout(Some(std::time::Duration::from_secs(60)))
        .map_err(why)?;
    let login = login.map_or_else(String::new, |l| format!("X-Registry-Auth: {l}\r\n"));
    s.write_all(format!("GET {path} HTTP/1.0\r\nHost: docker\r\n{login}\r\n").as_bytes())
        .map_err(why)?;
    let mut answer = Vec::new();
    s.read_to_end(&mut answer).map_err(why)?;
    let answer = String::from_utf8_lossy(&answer);
    let (head, body) = answer
        .split_once("\r\n\r\n")
        .ok_or("Docker's answer was cut short")?;
    if head.split_whitespace().nth(1) != Some("200") {
        let said = serde_json::from_str::<serde_json::Value>(body).ok();
        let said = said.as_ref().and_then(|v| v["message"].as_str());
        return Err(said.unwrap_or("Docker refused").to_string());
    }
    Ok(body.to_string())
}

/// The system's own programs, for the server's other parts.
pub(crate) fn system_programs() -> Box<dyn Programs> {
    Box::new(System)
}

/// The mounted data disk under `mount_root` with the most free space.
pub(crate) fn emptiest_disk(programs: &dyn Programs, mount_root: &Path) -> Result<usize, String> {
    let mut best: Option<(u64, usize)> = None;
    let entries = std::fs::read_dir(programs.host(mount_root))
        .map_err(|e| format!("{}: {e}", mount_root.display()))?;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(slot) = name
            .strip_prefix("disk")
            .and_then(|n| n.parse::<usize>().ok())
            .and_then(|n| n.checked_sub(1))
        else {
            continue;
        };
        let point = crate::fs::mount_point(mount_root, slot);
        if !programs.mounted(&point) {
            continue;
        }
        let free = programs.free(&point).unwrap_or(0);
        if best.is_none_or(|(f, s)| free > f || (free == f && slot < s)) {
            best = Some((free, slot));
        }
    }
    best.map(|(_, slot)| slot)
        .ok_or_else(|| "no data disk with a filesystem is mounted".into())
}

/// The system's own programs.
struct System;

impl Programs for System {
    #[cfg(target_os = "linux")]
    fn run(&self, program: &str, args: &[&str]) -> Result<String, String> {
        let args: Vec<&std::ffi::OsStr> = args.iter().map(std::ffi::OsStr::new).collect();
        crate::fs::host_output(program, &args)
    }
    #[cfg(not(target_os = "linux"))]
    fn run(&self, program: &str, _: &[&str]) -> Result<String, String> {
        Err(format!("{program}: Linux only"))
    }
    #[cfg(unix)]
    fn engine_as(&self, path: &str, login: Option<&str>) -> Result<String, String> {
        engine_get(&self.host(Path::new("/run/docker.sock")), path, login)
    }
    #[cfg(target_os = "linux")]
    fn listen(
        &self,
        program: &str,
        args: &[&str],
        hear: &mut dyn FnMut(&str) -> bool,
    ) -> Result<(), String> {
        crate::fs::host_listen(program, args, hear)
    }
    fn write(&self, path: &Path, text: &str) -> Result<(), String> {
        let path = crate::shares::host_path(path);
        crate::record::save(&path, text.as_bytes()).map_err(|e| format!("{}: {e}", path.display()))
    }
    fn host(&self, path: &Path) -> PathBuf {
        crate::shares::host_path(path)
    }
    fn mounted(&self, point: &Path) -> bool {
        mounted(point)
    }
    #[cfg(target_os = "linux")]
    fn free(&self, path: &Path) -> Option<u64> {
        crate::fs::space(path).map(|s| s.free)
    }
    #[cfg(not(target_os = "linux"))]
    fn free(&self, _: &Path) -> Option<u64> {
        None
    }
}

/// Where Docker runs, while it does.
#[derive(Clone, Debug)]
struct Running {
    /// Where its data and the projects' folders are: a data disk's mount
    /// point (`/mnt/disk2`), or the stick image's.
    root: PathBuf,
    /// The data disk, if on one.
    slot: Option<usize>,
    /// Whether the stick's image is mounted for it.
    stick: bool,
}

impl Running {
    /// Docker's data root: `.paritas/docker` on a disk, `docker` in the
    /// stick's image (its own filesystem).
    fn data_dir(&self) -> PathBuf {
        if self.stick {
            self.root.join("docker")
        } else {
            self.root.join(DATA_DIR)
        }
    }
}

#[derive(Default)]
struct State {
    /// The mount root, while the array is started.
    mount_root: Option<PathBuf>,
    /// Set while the engine runs, started by us.
    running: Option<Running>,
    /// Why the engine did not start.
    error: Option<String>,
    /// What is being done to each project.
    busy: BTreeMap<String, String>,
    /// How far that is, in words.
    progress: BTreeMap<String, String>,
    /// Why the last thing done to each project failed.
    failed: BTreeMap<String, String>,
    /// The shares each project named that there are none of.
    missing: BTreeMap<String, Vec<String>>,
}

/// What is told of a failure: (subject, body).
type Tell = Box<dyn Fn(&str, &str) + Send>;

/// Docker and its projects, for the server.
pub struct Docker {
    /// Where the settings are; `None` where Docker is not managed.
    config: Option<PathBuf>,
    projects: PathBuf,
    programs: Box<dyn Programs>,
    /// Told when a project fails in the background, or the engine does not
    /// start: (subject, body).
    tell: Mutex<Option<Tell>>,
    /// Told of newer images, which are no failure.
    tell_info: Mutex<Option<Tell>>,
    /// What is known of newer images.
    pub updates: crate::docker_updates::Updates,
    /// Held while the registries are changed: one at a time.
    pub(crate) changing_registries: Mutex<()>,
    /// Held while the engine is started, stopped or moved: one at a time.
    /// Else one moved while it starts would be found started already, and
    /// go on with its data where it was.
    engine_turn: Mutex<()>,
    state: Mutex<State>,
    /// Set while the array is being stopped: what is starting gives up.
    /// systemd starts nothing ordered after the server while that is being
    /// stopped, so waiting for it would hold the stop up for ever.
    cancelled: std::sync::atomic::AtomicBool,
}

impl Default for Docker {
    /// Not managed: every change is refused.
    fn default() -> Docker {
        Docker::new(None, PathBuf::from(DEFAULT_PROJECTS))
    }
}

impl std::fmt::Debug for Docker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Docker")
            .field("config", &self.config)
            .field("projects", &self.projects)
            .finish_non_exhaustive()
    }
}

/// Answers a request about Docker, or gives it back.
pub fn answer(
    docker: &Arc<Docker>,
    req: crate::control::Request,
) -> Result<crate::control::Response, Box<crate::control::Request>> {
    use crate::control::{Request, Response};
    let done = |r: Result<String, String>| match r {
        Ok(m) => Response::Done(m),
        Err(e) => Response::Error(e),
    };
    Ok(match req {
        Request::Docker => Response::Docker(docker.info()),
        Request::SetDocker {
            enabled,
            location,
            look_for_updates,
        } => done(docker.set(enabled, location.as_deref(), look_for_updates)),
        Request::LookForImages => done(docker.look_for_updates(crate::record::now())),
        Request::SetRegistry { registry } => done(docker.set_registry(&registry)),
        Request::RemoveRegistry { address } => done(docker.remove_registry(&address)),
        Request::ProjectEnv { name } => match docker.env_text(&name) {
            Ok(t) => Response::Text(t),
            Err(e) => Response::Error(e),
        },
        Request::ComposeFile { name } => match docker.compose_text(&name) {
            Ok(t) => Response::Text(t),
            Err(e) => Response::Error(e),
        },
        Request::SaveProject {
            name,
            compose,
            env,
            autostart,
        } => done(docker.save_project(&name, &compose, env.as_deref(), autostart)),
        Request::RemoveProject { name } => done(docker.remove_project(&name)),
        Request::ProjectAction { name, action } => done(docker.act(&name, &action)),
        Request::ProjectLogs { name, lines } => match docker.logs(&name, lines.unwrap_or(200)) {
            Ok(t) => Response::Text(t),
            Err(e) => Response::Error(e),
        },
        Request::DockerObjects => match docker.objects() {
            Ok(o) => Response::DockerObjects(o),
            Err(e) => Response::Error(e),
        },
        Request::ContainerDetail { name } => match docker.container_detail(&name) {
            Ok(d) => Response::ContainerDetail(Box::new(d)),
            Err(e) => Response::Error(e),
        },
        Request::ContainerAction { name, action } => done(docker.container_action(&name, &action)),
        Request::ContainerLogs { name, lines } => {
            match docker.container_logs(&name, lines.unwrap_or(200)) {
                Ok(t) => Response::Text(t),
                Err(e) => Response::Error(e),
            }
        }
        Request::CreateNetwork { network } => done(docker.create_network(&network)),
        Request::RemoveNetwork { name } => done(docker.remove_network(&name)),
        Request::DockerImages => match docker.images() {
            Ok(i) => Response::DockerImages(i),
            Err(e) => Response::Error(e),
        },
        Request::RemoveImage { id } => done(docker.remove_image(&id)),
        Request::PruneImages { all } => done(docker.prune_images(all)),
        Request::CreateVolume { name } => done(docker.create_volume(&name)),
        Request::RemoveVolume { name } => done(docker.remove_volume(&name)),
        other => return Err(Box::new(other)),
    })
}

/// Said when Docker is not managed here.
pub const NOT_MANAGED: &str = "Docker is set up by Paritas on the Paritas OS only: \
     on another system, use its own Docker";

impl Docker {
    /// Docker with its settings in `config` (`None`: not managed here) and
    /// projects in `projects`, run by the system's programs.
    pub fn new(config: Option<PathBuf>, projects: PathBuf) -> Docker {
        Docker::with_programs(config, projects, Box::new(System))
    }

    /// The same, run by `programs`.
    pub fn with_programs(
        config: Option<PathBuf>,
        projects: PathBuf,
        programs: Box<dyn Programs>,
    ) -> Docker {
        Docker {
            config,
            projects,
            programs,
            tell: Mutex::new(None),
            tell_info: Mutex::new(None),
            updates: Default::default(),
            changing_registries: Mutex::new(()),
            engine_turn: Mutex::new(()),
            state: Mutex::new(State::default()),
            cancelled: Default::default(),
        }
    }

    /// Sets what is told of failures in the background.
    pub fn set_tell(&self, tell: impl Fn(&str, &str) + Send + 'static) {
        *self.tell.lock().unwrap() = Some(Box::new(tell));
    }

    fn tell(&self, subject: &str, body: &str) {
        eprintln!("paritasd: {subject}: {body}");
        if let Some(tell) = &*self.tell.lock().unwrap() {
            tell(subject, body);
        }
    }

    /// Has what is no failure told by `tell`: (subject, body).
    pub fn set_tell_info(&self, tell: impl Fn(&str, &str) + Send + 'static) {
        *self.tell_info.lock().unwrap() = Some(Box::new(tell));
    }

    pub(crate) fn tell_info(&self, subject: &str, body: &str) {
        if let Some(tell) = &*self.tell_info.lock().unwrap() {
            tell(subject, body);
        }
    }

    /// As if the engine had been started.
    #[cfg(test)]
    pub(crate) fn run_for_test(&self) {
        self.state.lock().unwrap().running = Some(Running {
            root: PathBuf::from("/mnt/disk1"),
            slot: Some(0),
            stick: false,
        });
    }

    pub(crate) fn config_file(&self) -> Result<&Path, String> {
        self.config
            .as_deref()
            .ok_or_else(|| NOT_MANAGED.to_string())
    }

    /// Docker's settings.
    pub fn config(&self) -> DockerConfig {
        self.config
            .as_deref()
            .and_then(crate::record::load)
            .unwrap_or_default()
    }

    pub(crate) fn save_config(&self, config: &DockerConfig) -> Result<(), String> {
        let file = self.config_file()?;
        let text = serde_json::to_vec_pretty(config).expect("serialises");
        crate::record::save(file, &text).map_err(|e| format!("{}: {e}", file.display()))
    }

    fn project_file(&self, name: &str) -> PathBuf {
        self.projects.join(name).join(COMPOSE_FILE)
    }

    fn env_file(&self, name: &str) -> PathBuf {
        self.projects.join(name).join(ENV_FILE)
    }

    /// A project's variables, as they were written; empty without any.
    pub fn env_text(&self, name: &str) -> Result<String, String> {
        self.compose_text(name)?;
        let file = self.env_file(name);
        match std::fs::read_to_string(&file) {
            Ok(text) => Ok(text),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
            Err(e) => Err(format!("{}: {e}", file.display())),
        }
    }

    /// The projects' names, in order.
    pub fn project_names(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(&self.projects)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|n| check_name(n).is_ok() && self.project_file(n).is_file())
            .collect();
        names.sort();
        names
    }

    /// A project's Compose file.
    pub fn compose_text(&self, name: &str) -> Result<String, String> {
        check_name(name)?;
        std::fs::read_to_string(self.project_file(name))
            .map_err(|_| format!("there is no project {name}"))
    }

    pub(crate) fn docker(&self, args: &[&str]) -> Result<String, String> {
        self.programs.run("docker", args)
    }

    /// Asks the engine for `path` of its API.
    pub(crate) fn engine(&self, path: &str) -> Result<String, String> {
        self.programs.engine(path)
    }

    /// The same about `image`, logged in to its registry if there is a
    /// login.
    pub(crate) fn engine_of(&self, image: &str, path: &str) -> Result<String, String> {
        self.programs
            .engine_as(path, self.login_for(image).as_deref())
    }

    pub(crate) fn run(&self, program: &str, args: &[&str]) -> Result<String, String> {
        self.programs.run(program, args)
    }

    pub(crate) fn feed(&self, program: &str, args: &[&str], said: &str) -> Result<String, String> {
        self.programs.feed(program, args, said)
    }

    pub(crate) fn write(&self, path: &Path, text: &str) -> Result<(), String> {
        self.programs.write(path, text)
    }

    pub(crate) fn host(&self, path: &Path) -> PathBuf {
        self.programs.host(path)
    }

    /// Where the engine keeps its data, while it is started.
    pub(crate) fn engine_root(&self) -> Option<PathBuf> {
        let state = self.state.lock().unwrap();
        state.running.as_ref().map(Running::data_dir)
    }

    /// The engine's settings anew, while it is started.
    pub(crate) fn write_daemon_json(
        &self,
        registries: &[crate::docker_registries::Registry],
    ) -> Result<(), String> {
        let Some(root) = self.engine_root() else {
            return Ok(());
        };
        self.write(Path::new(DAEMON_JSON), &daemon_json(&root, registries))
    }

    /// `docker compose` for project `name`, with its folder if Docker runs.
    fn compose(&self, name: &str, args: &[&str]) -> Result<String, String> {
        let all = self.compose_args(name, args);
        let all: Vec<&str> = all.iter().map(String::as_str).collect();
        self.docker(&all)
    }

    /// The same for what downloads images: how far that is is kept for
    /// [`Docker::info`]. A registry that is busy, or a connection that is
    /// lost, is tried again a few times; what came already is kept.
    fn compose_told(&self, name: &str, args: &[&str]) -> Result<(), String> {
        for seconds in [5, 20, 60] {
            let Err(e) = self.compose_once(name, args) else {
                return Ok(());
            };
            if !passes(&e) || self.cancelled() {
                return Err(e);
            }
            eprintln!("paritasd: Docker project {name}: {e}; trying again in {seconds} seconds");
            let words = "waiting for the registry, to try again".to_string();
            let mut state = self.state.lock().unwrap();
            state.progress.insert(name.to_string(), words);
            drop(state);
            let asked = std::time::Instant::now();
            let wait = self
                .programs
                .patience(std::time::Duration::from_secs(seconds));
            while asked.elapsed() < wait && !self.cancelled() {
                std::thread::sleep(std::time::Duration::from_millis(100).min(wait));
            }
        }
        self.compose_once(name, args)
    }

    fn compose_once(&self, name: &str, args: &[&str]) -> Result<(), String> {
        let mut all = self.compose_args(name, args);
        all.splice(1..1, ["--progress".to_string(), "plain".to_string()]);
        let all: Vec<&str> = all.iter().map(String::as_str).collect();
        let mut pull = Pull::default();
        let done = self.programs.listen("docker", &all, &mut |line| {
            let layer = pull.hear(line);
            let mut state = self.state.lock().unwrap();
            match pull.words() {
                Some(words) => state.progress.insert(name.to_string(), words),
                None => state.progress.remove(name),
            };
            // Compose starts the lines about its progress with a space.
            layer || line.starts_with(' ')
        });
        self.state.lock().unwrap().progress.remove(name);
        done
    }

    /// Makes the folders in shares that project `name` is given and are not
    /// there yet, for all who may use the share: Docker would make them for
    /// root alone. The shares there are none of, if any, instead: Docker
    /// would make each as a folder in memory, where what the project writes
    /// is lost at the next start.
    fn make_folders(&self, name: &str) -> Result<Vec<String>, String> {
        let config = self.compose(name, &["config", "--format", "json"]);
        let config = config.unwrap_or_default();
        let folders = share_folders(&config);
        let missing: BTreeSet<String> = folders
            .iter()
            .filter_map(|f| share_of(f))
            .filter(|s| !self.programs.mounted(&Path::new(SHARES).join(s)))
            .collect();
        if missing.is_empty() {
            if let Some(own) = self.folder(name) {
                for (folder, user, group) in owned_folders(&config, &own) {
                    self.programs.make_owned(&folder, user, group)?;
                }
            }
            for folder in &folders {
                let mut upper: Vec<&Path> = folder.ancestors().collect();
                upper.reverse();
                // From below the share itself: `/`, `mnt`, `user`, the share.
                for f in upper.into_iter().skip(4) {
                    self.programs.make_folder(f)?;
                }
            }
        }
        Ok(missing.into_iter().collect())
    }

    /// The arguments of `docker` for `docker compose` and `args`.
    fn compose_args(&self, name: &str, args: &[&str]) -> Vec<String> {
        let file = self.project_file(name);
        let folder = self.folder(name);
        let mut all: Vec<String> = vec!["compose".into(), "--project-name".into(), name.into()];
        if let Some(folder) = &folder {
            all.extend(["--project-directory".into(), folder.display().to_string()]);
        }
        let env = self.env_file(name);
        if env.is_file() {
            // Named, Compose reads no other: one put in the project's folder
            // by hand goes first.
            let own = folder.map(|f| f.join(ENV_FILE));
            let own = own.filter(|f| self.programs.host(f).is_file());
            for f in own.iter().chain([&env]) {
                all.extend(["--env-file".into(), f.display().to_string()]);
            }
        }
        all.extend(["-f".into(), file.display().to_string()]);
        all.extend(args.iter().map(|a| a.to_string()));
        all
    }

    /// A project's folder on Docker's disk, while Docker runs.
    fn folder(&self, name: &str) -> Option<PathBuf> {
        let state = self.state.lock().unwrap();
        let running = state.running.as_ref()?;
        Some(running.root.join(APPDATA).join(name))
    }

    /// Starts the engine and waits until it is up, unless the array is
    /// stopped meanwhile.
    fn engine_up(&self) -> Result<(), String> {
        const LONGEST: std::time::Duration = std::time::Duration::from_secs(180);
        let run = |args: &[&str]| self.programs.run("systemctl", args);
        run(&["reset-failed", "docker.service"]).ok();
        run(&["start", "--no-block", "docker.service"])?;
        let asked = std::time::Instant::now();
        let why = loop {
            if self.engine_active() {
                return Ok(());
            }
            if self.cancelled() {
                break "the array is stopping";
            }
            if run(&["is-failed", "--quiet", "docker.service"]).is_ok() {
                break "it failed (journalctl -u docker says why)";
            }
            if asked.elapsed() > self.programs.patience(LONGEST) {
                break "it took too long";
            }
            std::thread::sleep(std::time::Duration::from_millis(200));
        };
        // Takes back a start still waiting, too.
        let _ = run(&["stop", "docker.service"]);
        Err(why.into())
    }

    fn engine_active(&self) -> bool {
        self.programs
            .run("systemctl", &["is-active", "--quiet", "docker.service"])
            .is_ok()
    }

    /// Docker and its projects.
    pub fn info(&self) -> DockerInfo {
        let config = self.config();
        let mut info = DockerInfo {
            unavailable: self.config.is_none().then(|| NOT_MANAGED.to_string()),
            enabled: config.enabled,
            timezone: std::fs::read_to_string(self.programs.host(Path::new("/etc/timezone")))
                .ok()
                .map(|z| z.trim().to_string())
                .filter(|z| !z.is_empty() && crate::system::check_timezone_name(z).is_ok()),
            location: self.place(&config),
            disk: match (&config.pool, config.location) {
                (Some(_), _) => self.pool_name(&config).map(|n| format!("the pool {n}")),
                (None, location) => match location {
                    Location::Disk(slot) => Some(slot),
                    Location::Auto => config.chosen,
                    Location::Stick | Location::Cache => None,
                }
                .map(|s| crate::names::member_name(Member::Data(s))),
            },
            registries: self.registries(),
            graphics: self.has_graphics(),
            rocm: self.has_graphics() && self.programs.host(Path::new("/dev/kfd")).exists(),
            ..DockerInfo::default()
        };
        let (running, error, busy, failed, progress, missing) = {
            let s = self.state.lock().unwrap();
            (
                s.running.clone(),
                s.error.clone(),
                s.busy.clone(),
                s.failed.clone(),
                s.progress.clone(),
                s.missing.clone(),
            )
        };
        info.error = error;
        let found = self.updates.found();
        info.updates = UpdatesInfo {
            on: !config.no_update_checks,
            asked: found.asked,
            newer: found.newer.keys().cloned().collect(),
            unknown: found.unknown.clone(),
        };
        let mut containers: BTreeMap<String, Vec<Container>> = BTreeMap::new();
        if let Some(r) = &running {
            if let Some(slot) = r.slot {
                info.disk = Some(crate::names::member_name(Member::Data(slot)));
            }
            info.data_dir = Some(r.data_dir().display().to_string());
            info.running = self.engine_active();
            if info.running {
                info.version = self
                    .docker(&["version", "--format", "{{.Server.Version}}"])
                    .ok()
                    .map(|v| v.trim().to_string());
                containers = self
                    .docker(&["ps", "-a", "--format", "json"])
                    .map(|t| parse_ps(&t))
                    .unwrap_or_default();
            }
        }
        info.projects = self
            .project_names()
            .into_iter()
            .map(|name| ProjectInfo {
                variables: variables(&self.env_text(&name).unwrap_or_default()),
                newer: containers
                    .get(&name)
                    .into_iter()
                    .flatten()
                    .filter_map(|c| found.containers.get(&c.name).cloned())
                    .collect::<BTreeSet<_>>()
                    .into_iter()
                    .collect(),
                autostart: !config.manual.contains(&name),
                folder: running
                    .as_ref()
                    .map(|r| r.root.join(APPDATA).join(&name).display().to_string()),
                containers: containers.remove(&name).unwrap_or_default(),
                busy: busy.get(&name).cloned(),
                progress: progress.get(&name).cloned(),
                missing_shares: missing.get(&name).cloned().unwrap_or_default(),
                error: failed.get(&name).cloned(),
                name,
            })
            .collect();
        info
    }

    /// Changes the settings: on or off, and where its data is (see
    /// [`Location::parse`]). Applied at once if the array is started.
    pub fn set(
        self: &Arc<Self>,
        enabled: Option<bool>,
        location: Option<&str>,
        look_for_updates: Option<bool>,
    ) -> Result<String, String> {
        self.config_file()?;
        let _turn = self.engine_turn.lock().unwrap();
        let before = self.config();
        let mut config = before.clone();
        if let Some(on) = look_for_updates {
            config.no_update_checks = !on;
        }
        if let Some(location) = location {
            match crate::pools::named(location, self.config_file()?) {
                Some(pool) => config.pool = Some(pool?.uuid),
                None => {
                    let new = Location::parse(location)?;
                    if new != config.location || config.pool.is_some() {
                        config.chosen = None;
                    }
                    (config.location, config.pool) = (new, None);
                }
            }
        }
        if let Some(enabled) = enabled {
            config.enabled = enabled;
        }
        self.save_config(&config)?;
        let moved = (config.location, &config.pool) != (before.location, &before.pool);
        if config.enabled == before.enabled && !moved {
            // Nothing the engine has to be started again for, unless it is
            // not running as it should be.
            if config.no_update_checks != before.no_update_checks {
                return Ok(if config.no_update_checks {
                    "newer images are not looked for".into()
                } else {
                    "newer images are looked for every day".into()
                });
            }
        }
        let started = self.state.lock().unwrap().mount_root.is_some();
        if !started {
            return Ok(if config.enabled {
                "Docker is on: it starts with the array".into()
            } else {
                "Docker is off".into()
            });
        }
        self.stop_engine()?;
        if !config.enabled {
            return Ok("Docker is off: it and its containers are stopped".into());
        }
        if let Err(e) = self.start_engine() {
            // Moved where it cannot run: back where it was, if it ran there.
            if before.enabled && moved {
                self.save_config(&before)?;
                if self.start_engine().is_ok() {
                    return Err(format!(
                        "{e}: Docker's data stays where it was ({})",
                        self.place(&before)
                    ));
                }
            }
            return Err(e);
        }
        Ok("Docker is started, with its projects".into())
    }

    /// The array is started, its disks mounted under `mount_root`: starts
    /// Docker if it is on.
    pub fn array_started(self: &Arc<Self>, mount_root: &Path) {
        let _turn = self.engine_turn.lock().unwrap();
        if self.cancelled() {
            return;
        }
        self.state.lock().unwrap().mount_root = Some(mount_root.to_path_buf());
        if self.config.is_some() && self.config().enabled {
            if let Err(e) = self.start_engine() {
                if !self.cancelled() {
                    self.tell("Docker did not start", &e);
                }
            }
        }
    }

    /// Has what is starting, or would start next, give up: the array is
    /// about to stop.
    pub fn cancel_start(&self) {
        self.cancelled
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// The array is started: starting is wanted again.
    pub fn allow_start(&self) {
        self.cancelled
            .store(false, std::sync::atomic::Ordering::SeqCst);
    }

    pub(crate) fn cancelled(&self) -> bool {
        self.cancelled.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// The array is stopping: stops Docker and its containers, which hold
    /// files on the disks.
    pub fn array_stopping(&self) -> Result<(), String> {
        let _turn = self.engine_turn.lock().unwrap();
        self.stop_engine()?;
        self.state.lock().unwrap().mount_root = None;
        Ok(())
    }

    fn start_engine(self: &Arc<Self>) -> Result<(), String> {
        let config = self.config();
        let result = (|| {
            let mount_root = self
                .state
                .lock()
                .unwrap()
                .mount_root
                .clone()
                .ok_or("the array is stopped")?;
            let running = match config.location {
                _ if config.pool.is_some() => self.on_pool(&mount_root, &config)?,
                Location::Stick => self.mount_stick()?,
                Location::Cache => self.on_cache(&mount_root)?,
                Location::Disk(slot) => self.on_disk(&mount_root, slot)?,
                Location::Auto => {
                    let slot = self.choose_disk(&mount_root, config.chosen)?;
                    if config.chosen != Some(slot) {
                        let mut c = self.config();
                        c.chosen = Some(slot);
                        self.save_config(&c)?;
                    }
                    self.on_disk(&mount_root, slot)?
                }
            };
            let started = (|| {
                let data = running.data_dir();
                for dir in [&data, &running.root.join(APPDATA)] {
                    let at = self.programs.host(dir);
                    std::fs::create_dir_all(&at).map_err(|e| format!("{}: {e}", dir.display()))?;
                }
                self.programs.write(
                    Path::new(DAEMON_JSON),
                    &daemon_json(&data, &config.registries),
                )?;
                self.give_registries(&config.registries, &[], false)?;
                self.engine_up()
                    .map_err(|e| format!("the engine did not start: {e}"))
            })();
            if let Err(e) = started {
                if running.stick {
                    let _ = self.programs.run("umount", &[STICK_MOUNT]);
                }
                return Err(e);
            }
            Ok(running)
        })();
        let mut state = self.state.lock().unwrap();
        match result {
            Ok(running) => {
                state.running = Some(running);
                state.error = None;
            }
            Err(e) => {
                state.running = None;
                state.error = Some(e.clone());
                return Err(e);
            }
        }
        drop(state);
        for name in self.project_names() {
            if !config.manual.contains(&name) {
                let _ = self.act(&name, "up");
            }
        }
        Ok(())
    }

    /// Docker on data disk `slot`, which must be mounted.
    fn on_disk(&self, mount_root: &Path, slot: usize) -> Result<Running, String> {
        let root = crate::fs::mount_point(mount_root, slot);
        if !self.programs.mounted(&root) {
            return Err(format!(
                "{}, which holds Docker's data, is not mounted (no filesystem, or missing)",
                crate::names::member_name(Member::Data(slot))
            ));
        }
        Ok(Running {
            root,
            slot: Some(slot),
            stick: false,
        })
    }

    /// The UUID of the pool that Docker's data is on, also while it is off.
    pub fn pool(&self) -> Option<String> {
        self.config.as_ref()?;
        self.config().pool
    }

    fn pool_name(&self, config: &DockerConfig) -> Option<String> {
        let (uuid, file) = (config.pool.as_ref()?, self.config.as_ref()?);
        let its = crate::pools::kept(uuid, file, Path::new("/"));
        its.ok().map(|(name, _)| name)
    }

    /// Where its data is, as it is given: `disk2`, `pool:Fast`.
    fn place(&self, config: &DockerConfig) -> String {
        match &config.pool {
            None => config.location.value(),
            Some(uuid) => {
                let name = self.pool_name(config);
                format!("{}{}", crate::pools::WORD, name.as_ref().unwrap_or(uuid))
            }
        }
    }

    /// Docker on its pool, which must be mounted.
    fn on_pool(&self, mount_root: &Path, config: &DockerConfig) -> Result<Running, String> {
        let uuid = config.pool.as_deref().unwrap_or_default();
        let (name, root) = crate::pools::kept(uuid, self.config_file()?, mount_root)?;
        if !self.programs.mounted(&root) {
            return Err(format!(
                "the pool {name}, which holds Docker's data, is not in use"
            ));
        }
        Ok(Running {
            root,
            slot: None,
            stick: false,
        })
    }

    /// Docker on the cache, which must be mounted.
    fn on_cache(&self, mount_root: &Path) -> Result<Running, String> {
        let root = crate::cache::mount_point(mount_root);
        if !self.programs.mounted(&root) {
            return Err("the cache, which holds Docker's data, is not there".into());
        }
        Ok(Running {
            root,
            slot: None,
            stick: false,
        })
    }

    /// Whether the server's graphics can render, not only show a picture.
    fn has_graphics(&self) -> bool {
        std::fs::read_dir(self.programs.host(Path::new("/dev/dri"))).is_ok_and(|d| {
            d.flatten()
                .any(|e| e.file_name().to_string_lossy().starts_with("renderD"))
        })
    }

    /// Whether Docker's data is on the cache, also while it is off: its
    /// share [`APPDATA`] is kept there then, and the cache is needed.
    pub fn is_on_cache(&self) -> bool {
        let config = self.config();
        self.config.is_some() && config.location == Location::Cache && config.pool.is_none()
    }

    /// For [`Location::Auto`]: the disk chosen before if it is mounted,
    /// otherwise the mounted data disk with the most free space.
    fn choose_disk(&self, mount_root: &Path, chosen: Option<usize>) -> Result<usize, String> {
        if let Some(slot) = chosen {
            if self
                .programs
                .mounted(&crate::fs::mount_point(mount_root, slot))
            {
                return Ok(slot);
            }
        }
        emptiest_disk(&*self.programs, mount_root).map_err(|e| format!("{e} for Docker's data"))
    }

    /// Docker on the boot stick: its image, made the first time (as large
    /// as FAT allows, on a stick of 16 GB or more), mounted.
    fn mount_stick(&self) -> Result<Running, String> {
        let image = Path::new(STICK_ROOT).join(STICK_IMAGE);
        let image_text = image.display().to_string();
        if !self.programs.host(&image).is_file() {
            let free = self
                .programs
                .free(Path::new(STICK_ROOT))
                .ok_or("the boot stick is not mounted")?;
            let size = stick_image_size(free).ok_or_else(|| {
                format!(
                    "the boot stick has {} MiB free: Docker's image needs {} MiB, and {} MiB \
                     are kept free for updates (a stick of 16 GB or more, written by \
                     paritas-usb, has room)",
                    free >> 20,
                    STICK_IMAGE_MAX >> 20,
                    STICK_KEEP_FREE >> 20
                )
            })?;
            let made = self
                .programs
                .run("fallocate", &["-l", &size.to_string(), &image_text])
                .and_then(|_| {
                    self.programs.run(
                        "mkfs.ext4",
                        &["-q", "-F", "-m", "0", "-L", "paritas-docker", &image_text],
                    )
                });
            if let Err(e) = made {
                let _ = std::fs::remove_file(self.programs.host(&image));
                return Err(format!("Docker's image on the stick was not made: {e}"));
            }
        }
        let point = Path::new(STICK_MOUNT);
        if !self.programs.mounted(point) {
            self.programs.run("mkdir", &["-p", STICK_MOUNT])?;
            self.programs
                .run("mount", &["-o", "loop,noatime", &image_text, STICK_MOUNT])
                .map_err(|e| format!("Docker's image on the stick did not mount: {e}"))?;
        }
        Ok(Running {
            root: point.to_path_buf(),
            slot: None,
            stick: true,
        })
    }

    fn stop_engine(&self) -> Result<(), String> {
        let Some(running) = self.state.lock().unwrap().running.take() else {
            return Ok(());
        };
        // The socket's stop is queued, not waited for: at shutdown it
        // waits for sockets.target, which waits for every service, this
        // one's too (`paritas stop --exit` is paritas.service's stop),
        // so waiting would never end. Stopped first, the socket cannot
        // start the engine again.
        let _ = self
            .programs
            .run("systemctl", &["stop", "--no-block", "docker.socket"]);
        match self.programs.run("systemctl", &["stop", "docker.service"]) {
            Ok(_) => {}
            // At shutdown, systemd stops Docker itself (first: see the
            // OS's drop-in), and may refuse the request: stopped is
            // stopped.
            Err(_) if !self.engine_active() => {}
            Err(e) => {
                self.state.lock().unwrap().running = Some(running);
                return Err(format!("Docker did not stop: {e}"));
            }
        }
        self.end_containers(&running.data_dir());
        if running.stick && self.programs.mounted(Path::new(STICK_MOUNT)) {
            self.programs
                .run("umount", &[STICK_MOUNT])
                .map_err(|e| format!("Docker's image on the stick did not unmount: {e}"))?;
        }
        Ok(())
    }

    /// The engine ends its containers, but not if it was itself ended for
    /// taking too long: one that is left would hold the disk, which could then
    /// not be unmounted, nor the array be stopped. So would the filesystem of
    /// one that ended, if the engine gave up before it unmounted that.
    fn end_containers(&self, data: &Path) {
        const SCOPES: &str = "docker-*.scope";
        let left = ["list-units", "--no-legend", "--plain", SCOPES];
        let left = self.programs.run("systemctl", &left).unwrap_or_default();
        if left.contains("docker-") {
            // Not a job, which systemd refuses while the system goes down.
            let _ = self
                .programs
                .run("systemctl", &["kill", "--signal=SIGKILL", SCOPES]);
            eprintln!("paritasd: containers that Docker left running were ended");
            std::thread::sleep(self.programs.patience(std::time::Duration::from_secs(1)));
        }
        let mounts = self.programs.host(Path::new("/proc/1/mountinfo"));
        let mounts = std::fs::read_to_string(mounts).unwrap_or_default();
        for point in crate::fs::mounted_below(&mounts, data) {
            eprintln!("paritasd: {}, which Docker left mounted", point.display());
            let _ = self
                .programs
                .run("umount", &["-l", &point.display().to_string()]);
        }
    }

    pub(crate) fn need_engine(&self) -> Result<(), String> {
        if self.state.lock().unwrap().running.is_some() {
            return Ok(());
        }
        Err(if self.config().enabled {
            "Docker is not running: it runs while the array is started".into()
        } else {
            "Docker is off: turn it on first (paritas docker enable)".into()
        })
    }

    /// Saves project `name`'s Compose file, once Compose accepts it, and
    /// whether it starts with Docker; brought up at once if Docker runs
    /// and it does. `env` is the text of its [`ENV_FILE`]: none if empty, as
    /// it is if `None`.
    pub fn save_project(
        self: &Arc<Self>,
        name: &str,
        compose: &str,
        env: Option<&str>,
        autostart: Option<bool>,
    ) -> Result<String, String> {
        self.config_file()?;
        check_name(name)?;
        if compose.len().max(env.map_or(0, str::len)) > MAX_COMPOSE {
            return Err(format!(
                "a Compose file is at most {} KiB",
                MAX_COMPOSE / 1024
            ));
        }
        if compose.trim().is_empty() {
            return Err("the Compose file is empty".into());
        }
        if self.state.lock().unwrap().busy.contains_key(name) {
            return Err(format!("{name} is busy: wait for it"));
        }
        let file = self.project_file(name);
        let new = !file.is_file();
        // Checked as it would be used, beside the one it replaces.
        let trial = self.projects.join(name).join(".compose.yaml.new");
        let trial_env = self.projects.join(name).join(".env.new");
        // What `save` leaves beside each.
        let tidy = || {
            for f in [&trial, &trial_env] {
                let _ = std::fs::remove_file(f);
                let _ = std::fs::remove_file(crate::record::tmp_of(f));
            }
        };
        crate::record::save(&trial, compose.as_bytes())
            .map_err(|e| format!("{}: {e}", trial.display()))?;
        let mut args = vec!["compose", "--project-name", name];
        let env_file = self.env_file(name);
        let used_env = match env {
            Some(text) if !text.trim().is_empty() => {
                if let Err(e) = crate::record::save(&trial_env, text.as_bytes()) {
                    tidy();
                    return Err(format!("{}: {e}", trial_env.display()));
                }
                Some(trial_env.display().to_string())
            }
            Some(_) => None,
            None => env_file.is_file().then(|| env_file.display().to_string()),
        };
        if let Some(f) = &used_env {
            args.extend(["--env-file", f]);
        }
        let trial_path = trial.display().to_string();
        args.extend(["-f", &trial_path, "config", "--quiet"]);
        if let Err(e) = self.docker(&args) {
            tidy();
            if new {
                let _ = std::fs::remove_dir_all(self.projects.join(name));
            }
            return Err(format!("Compose does not take this file: {e}"));
        }
        // The variables first: the file that asks for them comes after.
        if let Some(text) = env.filter(|t| !t.trim().is_empty()) {
            crate::record::save(&env_file, text.as_bytes())
                .map_err(|e| format!("{}: {e}", env_file.display()))?;
        }
        crate::record::save(&file, compose.as_bytes())
            .map_err(|e| format!("{}: {e}", file.display()))?;
        if env.is_some_and(|t| t.trim().is_empty()) && env_file.is_file() {
            crate::record::remove(&env_file).map_err(|e| format!("{}: {e}", env_file.display()))?;
        }
        tidy();
        let mut config = self.config();
        let autostart = autostart.unwrap_or(!config.manual.contains(name));
        let changed = if autostart {
            config.manual.remove(name)
        } else {
            config.manual.insert(name.to_string())
        };
        if changed {
            self.save_config(&config)?;
        }
        let saved = if new { "added" } else { "saved" };
        if autostart && self.need_engine().is_ok() {
            self.act(name, "up")?;
            return Ok(format!("{name} {saved}; bringing it up"));
        }
        Ok(format!("{name} {saved}"))
    }

    /// Removes project `name`: its containers and networks first (`down`;
    /// its volumes and folder are kept), then its Compose file.
    pub fn remove_project(&self, name: &str) -> Result<String, String> {
        self.config_file()?;
        self.compose_text(name)?;
        if self.state.lock().unwrap().busy.contains_key(name) {
            return Err(format!("{name} is busy: wait for it"));
        }
        if self.need_engine().is_ok() {
            self.compose(name, &["down", "--remove-orphans"])
                .map_err(|e| format!("{name} was not taken down: {e}"))?;
        }
        std::fs::remove_dir_all(self.projects.join(name))
            .map_err(|e| format!("{}: {e}", self.projects.join(name).display()))?;
        let mut config = self.config();
        if config.manual.remove(name) {
            self.save_config(&config)?;
        }
        {
            let mut state = self.state.lock().unwrap();
            state.failed.remove(name);
            state.missing.remove(name);
        }
        Ok(format!(
            "{name} removed (its volumes, and its folder in {APPDATA}, are kept)"
        ))
    }

    /// Starts `action` (see [`ACTIONS`]) on project `name`, in the
    /// background: `status` follows it.
    pub fn act(self: &Arc<Self>, name: &str, action: &str) -> Result<String, String> {
        self.config_file()?;
        self.compose_text(name)?;
        if !ACTIONS.contains(&action) {
            return Err(format!("{action}: not one of {}", ACTIONS.join(", ")));
        }
        self.need_engine()?;
        {
            let mut state = self.state.lock().unwrap();
            if let Some(doing) = state.busy.get(name) {
                return Err(format!("{name} is busy ({doing}): wait for it"));
            }
            state.busy.insert(name.to_string(), action.to_string());
            state.failed.remove(name);
            state.missing.remove(name);
        }
        let me = Arc::clone(self);
        let (name, action) = (name.to_string(), action.to_string());
        let started = format!("{name}: {action} started");
        std::thread::spawn(move || {
            let result = me.run_action(&name, &action);
            let mut state = me.state.lock().unwrap();
            state.busy.remove(&name);
            if let Err(e) = result {
                state.failed.insert(name.clone(), format!("{action}: {e}"));
                drop(state);
                me.tell(&format!("Docker project {name}: {action} failed"), &e);
            }
        });
        Ok(started)
    }

    fn run_action(&self, name: &str, action: &str) -> Result<(), String> {
        if let Some(folder) = self.folder(name) {
            std::fs::create_dir_all(self.programs.host(&folder))
                .map_err(|e| format!("{}: {e}", folder.display()))?;
        }
        if ["up", "restart", "update"].contains(&action) {
            let missing = self.make_folders(name)?;
            if !missing.is_empty() {
                let why = no_such_shares(&missing);
                let mut state = self.state.lock().unwrap();
                state.missing.insert(name.to_string(), missing);
                return Err(why);
            }
        }
        let up = ["up", "--detach", "--remove-orphans"];
        match action {
            "up" => self.compose_told(name, &up),
            "down" => self.compose(name, &["down", "--remove-orphans"]).map(drop),
            "restart" => self.compose(name, &["restart"]).map(drop),
            "pull" => self.compose_told(name, &["pull"]),
            _ => self
                .compose_told(name, &["pull"])
                .and_then(|_| self.compose_told(name, &up))
                .inspect(|_| self.clear_replaced()),
        }
        .map_err(|e| port_taken(&e).unwrap_or(e))
        .inspect(|_| {
            if ["up", "update"].contains(&action) {
                self.settle_updates();
            }
        })
    }

    /// The last `lines` lines of project `name`'s logs.
    pub fn logs(&self, name: &str, lines: u32) -> Result<String, String> {
        self.compose_text(name)?;
        self.need_engine()?;
        let lines = lines.clamp(1, 10_000).to_string();
        self.compose(
            name,
            &["logs", "--no-color", "--timestamps", "--tail", &lines],
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Programs that do what they are told and remember it, on a pretend
    /// system under `root`: its mounts, with their free space.
    #[derive(Default)]
    struct Fake {
        root: PathBuf,
        ran: Arc<Mutex<Vec<String>>>,
        written: Arc<Mutex<Vec<(PathBuf, String)>>>,
        mounts: Arc<Mutex<BTreeMap<PathBuf, u64>>>,
        /// How long the engine takes to start.
        starts_in: std::time::Duration,
        /// What the next downloads fail with.
        troubles: Arc<Mutex<Vec<String>>>,
    }

    impl Programs for Fake {
        fn patience(&self, usual: std::time::Duration) -> std::time::Duration {
            usual / 500
        }
        fn run(&self, program: &str, args: &[&str]) -> Result<String, String> {
            let line = format!("{program} {}", args.join(" "));
            self.ran.lock().unwrap().push(line.clone());
            if line.starts_with("systemctl start") {
                std::thread::sleep(self.starts_in);
            }
            if line.ends_with(" pull") {
                if let Some(e) = self.troubles.lock().unwrap().pop() {
                    return Err(e);
                }
            }
            if line.contains("config --quiet") {
                let file = args[args.iter().position(|a| *a == "-f").unwrap() + 1];
                let text = std::fs::read_to_string(file).unwrap();
                return if text.contains("services:") {
                    Ok(String::new())
                } else {
                    Err("services must be a mapping".into())
                };
            }
            if program == "fallocate" {
                std::fs::create_dir_all(self.host(Path::new(STICK_ROOT))).unwrap();
                std::fs::write(self.host(Path::new(args[2])), b"").unwrap();
            }
            if program == "mount" {
                self.mounts
                    .lock()
                    .unwrap()
                    .insert(PathBuf::from(args[3]), 1 << 30);
            }
            if program == "umount" {
                self.mounts.lock().unwrap().remove(Path::new(args[0]));
            }
            if line.starts_with("docker ps") {
                return Ok(r#"{"Names":"web-app-1","Image":"nginx","State":"running","Status":"Up 1 minute","Ports":"0.0.0.0:8080->80/tcp","Labels":"com.docker.compose.project=web,com.docker.compose.service=app"}"#.into());
            }
            Ok(String::new())
        }
        fn write(&self, path: &Path, text: &str) -> Result<(), String> {
            self.written
                .lock()
                .unwrap()
                .push((path.to_path_buf(), text.to_string()));
            Ok(())
        }
        fn host(&self, path: &Path) -> PathBuf {
            let here = [STICK_ROOT, "/run", "/proc"];
            if here.iter().any(|p| path.starts_with(p)) {
                self.root.join(path.strip_prefix("/").unwrap())
            } else {
                path.to_path_buf()
            }
        }
        fn mounted(&self, point: &Path) -> bool {
            self.mounts.lock().unwrap().contains_key(point)
        }
        fn free(&self, path: &Path) -> Option<u64> {
            self.mounts.lock().unwrap().get(path).copied()
        }
    }

    #[test]
    fn shares_a_project_names() {
        let config = r#"{"services":{
            "a":{"volumes":[
                {"type":"bind","source":"/mnt/user/projects","target":"/p"},
                {"type":"bind","source":"/mnt/user/media/music","target":"/m"},
                {"type":"bind","source":"/mnt/disk1/appdata/a/config","target":"/c"},
                {"type":"bind","source":"/mnt/users/x","target":"/x"},
                {"type":"bind","source":"/mnt/user","target":"/all"},
                {"type":"volume","source":"v","target":"/v"}]},
            "b":{"volumes":[{"type":"bind","source":"/mnt/user/media","target":"/m"}]},
            "c":{"image":"nginx"}}}"#;
        let folders = share_folders(config);
        let named: BTreeSet<String> = folders.iter().filter_map(|f| share_of(f)).collect();
        assert_eq!(Vec::from_iter(named), ["media", "projects"]);
        assert_eq!(folders.len(), 3, "{folders:?}");
        assert!(share_folders("").is_empty() && share_folders("[]").is_empty());
        assert_eq!(share_of(Path::new("/mnt/user/../etc")), None);
    }

    #[test]
    fn how_far_a_download_is() {
        let mut p = Pull::default();
        for line in [" app Pulling ", "Container web-app-1  Starting", ""] {
            assert!(!p.hear(line), "{line}");
        }
        assert_eq!(p.words(), None);
        assert!(p.hear(" 95e67d9a68c4 Pulling fs layer "));
        assert!(p.hear(" a60f705b6f2b Downloading [>     ]  500kB/1.25MB"));
        assert!(p.hear(" 95e67d9a68c4 Downloading [=>    ]  2.5MB/29.93MB"));
        assert_eq!(p.words().unwrap(), "downloading, 3 MB of 32 MB");
        p.hear(" a60f705b6f2b Download complete ");
        p.hear(" 95e67d9a68c4 Verifying Checksum ");
        assert_eq!(p.words(), None);
        p.hear(" 95e67d9a68c4 Extracting [=>    ]  2.5MB/29.93MB");
        assert_eq!(p.words().unwrap(), "unpacking 32 MB");
        p.hear(" 95e67d9a68c4 Pull complete ");
        assert_eq!(p.words(), None);
        assert_eq!(size("310.7kB"), Some(310_700));
        assert_eq!(size("1.2GB"), Some(1_200_000_000));
        assert_eq!(size("12"), None);
    }

    #[test]
    fn folders_for_a_user_of_their_own() {
        let config = r#"{"services":{
            "a":{"labels":{"paritas.owner":"1000:100"},"volumes":[
                {"type":"bind","source":"/mnt/disk1/appdata/web/data","target":"/d"},
                {"type":"bind","source":"/mnt/disk1/appdata/web/../../etc","target":"/e"},
                {"type":"bind","source":"/mnt/disk1/appdata/web","target":"/all"},
                {"type":"bind","source":"/mnt/disk1/appdata/website","target":"/w"},
                {"type":"volume","source":"v","target":"/v"}]},
            "b":{"labels":{"paritas.owner":"root"},"volumes":[
                {"type":"bind","source":"/mnt/disk1/appdata/web/b","target":"/b"}]},
            "c":{"volumes":[{"type":"bind","source":"/mnt/disk1/appdata/web/c","target":"/c"}]}}}"#;
        let own = Path::new("/mnt/disk1/appdata/web");
        assert_eq!(owned_folders(config, own), [(own.join("data"), 1000, 100)]);
    }

    /// Found on 2026-12-24: a registry that was busy for a moment left a
    /// project without its images.
    #[test]
    fn a_busy_registry_is_asked_again() {
        let fake = Fake::default();
        let (ran, troubles) = (fake.ran.clone(), fake.troubles.clone());
        let docker = Docker::with_programs(None, PathBuf::from("/compose"), Box::new(fake));
        let pull = |said: &[&str]| {
            ran.lock().unwrap().clear();
            *troubles.lock().unwrap() = said.iter().rev().map(|s| s.to_string()).collect();
            let done = docker.compose_told("web", &["pull"]);
            (done, ran.lock().unwrap().len())
        };
        let busy = "docker: Error response from daemon: toomanyrequests: retry-after: 351.369µs";
        assert_eq!(pull(&[]), (Ok(()), 1));
        assert_eq!(
            pull(&[busy, "docker: net/http: TLS handshake timeout"]),
            (Ok(()), 3)
        );
        assert_eq!(pull(&[busy; 9]), (Err(busy.into()), 4));
        assert_eq!(docker.info().projects.len(), 0);
        for lasting in [
            "docker: manifest unknown",
            "toomanyrequests: You have reached your unauthenticated pull rate limit",
        ] {
            assert_eq!(pull(&[lasting; 9]), (Err(lasting.into()), 1));
        }
    }

    /// Found on 2026-12-24: moved in the seconds in which the array started
    /// it, Docker stayed where it was, but was said to have moved.
    /// The engine gave up on a container, whose program ended: only what was
    /// mounted for it is left, which holds the disk.
    /// On a pool, which is named and kept by its UUID: under another name it is
    /// the same. One that is away is not replaced by another place.
    #[test]
    fn on_a_pool() {
        let dir = std::env::temp_dir().join(format!("paritas-docker-pool-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let root = dir.join("mnt");
        let keep = |name: &str| {
            let pool = crate::pools::Pool {
                uuid: "u-1".into(),
                name: name.into(),
                ..Default::default()
            };
            let file = crate::pools::PoolsFile { pools: vec![pool] };
            file.save(&dir.join("pools.json")).unwrap();
        };
        keep("Tank");
        let fake = Fake {
            root: dir.clone(),
            ..Fake::default()
        };
        let mounts = fake.mounts.clone();
        let docker = Arc::new(Docker::with_programs(
            Some(dir.join("docker.json")),
            dir.join("compose"),
            Box::new(fake),
        ));
        assert!(docker.set(Some(true), Some("pool:Other"), None).is_err());
        docker.set(Some(true), Some("pool:tank"), None).unwrap();
        docker.array_started(&root);
        let info = docker.info();
        assert!(info.error.unwrap().contains("the pool Tank"));
        let at = root.join("pools/Tank");
        mounts.lock().unwrap().insert(at.clone(), 1 << 40);
        docker.array_started(&root);
        let info = docker.info();
        assert_eq!((info.location.as_str(), info.error), ("pool:Tank", None));
        assert_eq!(info.disk.as_deref(), Some("the pool Tank"));
        assert_eq!(info.data_dir, Some(at.join(DATA_DIR).display().to_string()));
        assert!(!docker.is_on_cache());
        keep("Fast");
        assert_eq!(docker.info().location, "pool:Fast");
        assert_eq!(docker.pool().as_deref(), Some("u-1"));
        docker.array_stopping().unwrap();
        docker.set(None, Some("auto"), None).unwrap();
        assert_eq!(docker.pool(), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn what_a_container_leaves_mounted() {
        let dir = std::env::temp_dir().join(format!("paritas-left-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mount_root = dir.join("mnt");
        let fake = Fake {
            root: dir.clone(),
            ..Fake::default()
        };
        let at = crate::fs::mount_point(&mount_root, 0);
        fake.mounts.lock().unwrap().insert(at.clone(), 1 << 40);
        let ran = fake.ran.clone();
        let docker = Arc::new(Docker::with_programs(
            Some(dir.join("docker.json")),
            dir.join("compose"),
            Box::new(fake),
        ));
        docker.set(Some(true), Some("disk1"), None).unwrap();
        docker.array_started(&mount_root);
        let data = at.join(".paritas").join("docker");
        let merged = data.join("overlay2").join("a").join("merged");
        std::fs::create_dir_all(dir.join("proc/1")).unwrap();
        std::fs::write(
            dir.join("proc/1/mountinfo"),
            format!(
                "40 22 259:0 / {} rw - xfs /dev/ublkb0 rw\n\
                 50 40 0:66 / {} rw - overlay overlay rw\n",
                at.display(),
                merged.display()
            ),
        )
        .unwrap();
        docker.array_stopping().unwrap();
        let ran = ran.lock().unwrap();
        let stopped = ran
            .iter()
            .position(|r| r == "systemctl stop docker.service");
        let line = format!("umount -l {}", merged.display());
        let released = ran.iter().position(|r| *r == line);
        assert!(stopped.is_some() && stopped < released, "{ran:?}");
        assert!(!ran.iter().any(|r| r.contains(" kill ")), "{ran:?}");
        // Not the disk itself: that is the array's to unmount.
        let disk = format!(" {}", at.display());
        assert!(!ran.iter().any(|r| r.ends_with(&disk)), "{ran:?}");
        drop(ran);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn moved_while_it_starts() {
        let dir = std::env::temp_dir().join(format!("paritas-moved-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mount_root = dir.join("mnt");
        let fake = Fake {
            root: dir.clone(),
            starts_in: std::time::Duration::from_millis(400),
            ..Fake::default()
        };
        for slot in [0, 1] {
            let at = crate::fs::mount_point(&mount_root, slot);
            fake.mounts.lock().unwrap().insert(at, 1 << 40);
        }
        let ran = fake.ran.clone();
        let docker = Arc::new(Docker::with_programs(
            Some(dir.join("docker.json")),
            dir.join("compose"),
            Box::new(fake),
        ));
        docker.set(Some(true), Some("disk1"), None).unwrap();
        let engine = || {
            let ran = ran.lock().unwrap();
            let all = ran.iter().filter(|r| r.ends_with(" docker.service"));
            let words = all.filter_map(|r| r.split(' ').nth(1));
            Vec::from_iter(
                words
                    .filter(|w| ["start", "stop"].contains(w))
                    .map(String::from),
            )
        };
        std::thread::scope(|s| {
            s.spawn(|| docker.array_started(&mount_root));
            while engine().is_empty() {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            docker.set(None, Some("disk2"), None).unwrap();
        });
        assert_eq!(engine(), ["start", "stop", "start"]);
        assert_eq!(docker.info().disk.as_deref(), Some("disk 2"));
        docker.array_stopping().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ports_that_are_taken() {
        let said = port_taken(
            "docker: Error response from daemon: driver failed programming external connectivity \
             on endpoint proxy-app-1 (a7d7b307): Error starting userland proxy: listen tcp4 \
             0.0.0.0:443: bind: address already in use",
        );
        assert!(
            said.unwrap()
                .starts_with("port 443 is used already, by Paritas's own")
        );
        let said = port_taken("Bind for 0.0.0.0:8096 failed: port is already allocated");
        assert!(
            said.unwrap()
                .starts_with("port 8096 is used already, by another container")
        );
        assert_eq!(port_taken("pull access denied"), None);
    }

    #[test]
    fn a_registry_of_ones_own() {
        use crate::docker_registries::NewRegistry;
        let dir = std::env::temp_dir().join(format!("paritas-registry-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let fake = Fake {
            root: dir.clone(),
            ..Fake::default()
        };
        let (written, ran) = (fake.written.clone(), fake.ran.clone());
        let docker = Docker::with_programs(
            Some(dir.join("docker.json")),
            dir.join("compose"),
            Box::new(fake),
        );
        let new = |user: &str, password: Option<&str>| NewRegistry {
            address: "https://Registry.example.com/".into(),
            user: Some(user.into()),
            password: password.map(String::from),
            ..NewRegistry::default()
        };
        assert!(
            docker.set_registry(&new("me", None)).is_err(),
            "no password"
        );
        let said = docker.set_registry(&new("me", Some("pw"))).unwrap();
        assert!(said.contains("used once Docker runs"), "{said}");
        let shown = docker.info().registries;
        assert_eq!(
            (shown[0].address.as_str(), shown[0].user.as_str()),
            ("registry.example.com", "me")
        );
        assert!(
            !serde_json::to_string(&docker.info())
                .unwrap()
                .contains("pw")
        );
        // For the engine's own questions, and only about its images.
        assert!(docker.login_for("registry.example.com/app:1").is_some());
        assert!(docker.login_for("nginx").is_none());
        // While the engine runs: read again, not started again.
        docker.run_for_test();
        written.lock().unwrap().clear();
        let ca = "-----BEGIN CERTIFICATE-----\nAA\n-----END CERTIFICATE-----";
        let own = NewRegistry {
            address: "192.0.2.7:5000".into(),
            insecure: Some(true),
            ca: Some(ca.into()),
            ..NewRegistry::default()
        };
        docker.set_registry(&own).unwrap();
        let files = written.lock().unwrap().clone();
        let text = |name: &str| {
            files
                .iter()
                .find(|(p, _)| p.ends_with(name))
                .map(|(_, t)| t.clone())
        };
        assert!(text("daemon.json").unwrap().contains("insecure-registries"));
        assert_eq!(text("192.0.2.7:5000/ca.crt").unwrap(), format!("{ca}\n"));
        assert!(
            ran.lock()
                .unwrap()
                .iter()
                .any(|l| l == "systemctl reload docker.service")
        );
        assert!(
            !ran.lock().unwrap().iter().any(|l| l.contains("pw")),
            "on a command line"
        );
        let wrong = NewRegistry {
            mirror: Some(true),
            ..own
        };
        assert!(
            docker.set_registry(&wrong).is_err(),
            "a mirror that is not checked"
        );
        docker.remove_registry("192.0.2.7:5000").unwrap();
        assert!(docker.remove_registry("192.0.2.7:5000").is_err());
        assert_eq!(docker.info().registries.len(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// An update removes the images it replaced; nothing else does.
    #[test]
    fn an_update_clears_what_it_replaced() {
        let dir =
            std::env::temp_dir().join(format!("paritas-docker-update-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("web")).unwrap();
        let fake = Fake {
            root: dir.clone(),
            ..Fake::default()
        };
        let ran = Arc::clone(&fake.ran);
        let docker = Docker::with_programs(None, dir.clone(), Box::new(fake));
        let pruned = |action: &str| {
            ran.lock().unwrap().clear();
            docker.run_action("web", action).unwrap();
            // Only those without a name.
            ran.lock()
                .unwrap()
                .iter()
                .any(|l| l == "docker image prune --force")
        };
        docker.state.lock().unwrap().running = Some(Running {
            root: dir.clone(),
            slot: None,
            stick: false,
        });
        assert!(pruned("update"));
        for action in ["up", "down", "restart", "pull"] {
            assert!(!pruned(action), "{action}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn locations_in_words() {
        assert_eq!(Location::parse("auto"), Ok(Location::Auto));
        for usb in ["usb", "USB", "stick", "boot usb", "boot-usb"] {
            assert_eq!(Location::parse(usb), Ok(Location::Stick), "{usb}");
        }
        assert_eq!(Location::parse("disk2"), Ok(Location::Disk(1)));
        assert!(Location::parse("parity").is_err() && Location::parse("P").is_err());
        for l in [Location::Auto, Location::Stick, Location::Disk(3)] {
            assert_eq!(Location::parse(&l.value()), Ok(l));
        }
        // As large as FAT allows, if room is left; nothing on a full stick.
        assert_eq!(stick_image_size(14 << 30), Some(STICK_IMAGE_MAX));
        let least = STICK_IMAGE_MAX + STICK_KEEP_FREE;
        assert_eq!(stick_image_size(least), Some(STICK_IMAGE_MAX));
        assert_eq!(stick_image_size(least - 1), None);
    }

    #[test]
    fn names_are_checked() {
        for good in ["web", "a", "my-app_2", "0day"] {
            assert!(check_name(good).is_ok(), "{good}");
        }
        for bad in ["", "Web", "-x", "_x", "a/b", "a.b", "..", &"x".repeat(41)] {
            assert!(check_name(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn containers_by_project() {
        let text = r#"{"Names":"web-db-1","Image":"postgres:16","State":"exited","Status":"Exited (0) 2 minutes ago","Ports":"","Labels":"com.docker.compose.service=db,com.docker.compose.project=web,x=y"}
{"Names":"web-app-1","Image":"nginx","State":"running","Status":"Up 1 minute","Ports":"0.0.0.0:8080->80/tcp","Labels":"com.docker.compose.project=web,com.docker.compose.service=app"}
{"Names":"loose","Image":"busybox","State":"running","Status":"Up","Labels":""}
not json"#;
        let found = parse_ps(text);
        assert_eq!(found.len(), 1);
        let web = &found["web"];
        assert_eq!(
            web.iter().map(|c| c.service.as_str()).collect::<Vec<_>>(),
            ["app", "db"]
        );
        assert_eq!(web[0].ports, "0.0.0.0:8080->80/tcp");
        assert_eq!(web[1].state, "exited");
    }

    /// Containers, networks and volumes: refused without the engine, then
    /// run as `docker` commands with the names given, checked first.
    #[test]
    fn docker_objects_commands() {
        let dir = std::env::temp_dir().join(format!("paritas-dobj-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("mnt/disk1")).unwrap();
        let fake = Fake {
            root: dir.clone(),
            ..Fake::default()
        };
        let (ran, mounts) = (fake.ran.clone(), fake.mounts.clone());
        let docker = Arc::new(Docker::with_programs(
            Some(dir.join("docker.json")),
            dir.join("compose"),
            Box::new(fake),
        ));
        assert!(
            docker
                .container_action("web", "stop")
                .unwrap_err()
                .contains("Docker is off")
        );
        assert!(docker.objects().is_err());
        docker.set(Some(true), None, None).unwrap();
        let mount_root = dir.join("mnt");
        mounts
            .lock()
            .unwrap()
            .insert(crate::fs::mount_point(&mount_root, 0), 10);
        docker.array_started(&mount_root);
        assert!(docker.info().error.is_none());
        let last = || ran.lock().unwrap().last().cloned().unwrap();

        assert_eq!(
            docker.container_action("web", "stop").unwrap(),
            "web stopped"
        );
        assert_eq!(last(), "docker stop --time 10 web");
        docker.container_action("web", "remove").unwrap();
        assert_eq!(last(), "docker rm --force web");
        docker.container_action("web", "unpause").unwrap();
        assert_eq!(last(), "docker unpause web");
        for (name, action) in [("--all", "stop"), ("web", "exec"), ("a b", "start")] {
            let before = ran.lock().unwrap().len();
            assert!(
                docker.container_action(name, action).is_err(),
                "{name} {action}"
            );
            assert_eq!(ran.lock().unwrap().len(), before, "nothing run");
        }
        docker.container_logs("web", 50).unwrap();
        assert_eq!(last(), "docker logs --timestamps --tail 50 web");

        let net =
            |name: &str, driver: &str, subnet: Option<&str>| crate::docker_objects::NewNetwork {
                name: name.into(),
                driver: driver.into(),
                parent: Some("eth0".into()),
                subnet: subnet.map(str::to_string),
                ..Default::default()
            };
        docker.create_network(&net("apps", "", None)).unwrap();
        assert_eq!(last(), "docker network create --driver bridge apps");
        docker
            .create_network(&net("lan", "macvlan", Some("192.0.2.0/24")))
            .unwrap();
        assert_eq!(
            last(),
            "docker network create --driver macvlan --subnet 192.0.2.0/24 --opt parent=eth0 lan"
        );
        let tagged = |driver: &str, parent: &str, vlan: u16| crate::docker_objects::NewNetwork {
            vlan: Some(vlan),
            parent: Some(parent.into()),
            ..net("lab", driver, Some("10.0.20.0/24"))
        };
        docker
            .create_network(&tagged("ipvlan", "enp2s0", 20))
            .unwrap();
        assert_eq!(
            last(),
            "docker network create --driver ipvlan --subnet 10.0.20.0/24 --opt parent=enp2s0.20 lab"
        );
        for (driver, parent, vlan) in [
            ("bridge", "enp2s0", 20),
            ("macvlan", "", 20),
            ("macvlan", "enp2s0", 5000),
            ("macvlan", "enx001122334455", 20),
        ] {
            assert!(
                docker
                    .create_network(&tagged(driver, parent, vlan))
                    .is_err(),
                "{driver} {parent} {vlan}"
            );
        }
        assert!(docker.create_network(&net("lan", "macvlan", None)).is_err());
        assert!(docker.create_network(&net("lan", "overlay", None)).is_err());
        assert!(
            docker
                .create_network(&net("lan", "bridge", Some("192.0.2.0/40")))
                .is_err()
        );
        let mut bad_gateway = net("lan", "bridge", None);
        bad_gateway.gateway = Some("192.0.2.1".into());
        assert!(
            docker
                .create_network(&bad_gateway)
                .unwrap_err()
                .contains("subnet"),
            "a gateway needs its subnet"
        );
        assert!(docker.remove_network("host").is_err());
        docker.remove_network("apps").unwrap();
        assert_eq!(last(), "docker network rm apps");
        docker.create_volume("data").unwrap();
        assert_eq!(last(), "docker volume create --driver local data");
        docker.remove_volume("data").unwrap();
        assert_eq!(last(), "docker volume rm data");
        // The fake engine has one container, no networks or volumes.
        let objects = docker.objects().unwrap();
        assert_eq!(objects.containers.len(), 1);
        assert!(
            ran.lock()
                .unwrap()
                .iter()
                .any(|r| r == "docker ps -a --no-trunc --format json")
        );
        docker.array_stopping().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn engine_follows_the_array() {
        let dir = std::env::temp_dir().join(format!("paritas-docker-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let fake = Fake {
            root: dir.clone(),
            ..Fake::default()
        };
        let (ran, written, mounts) = (fake.ran.clone(), fake.written.clone(), fake.mounts.clone());
        let docker = Arc::new(Docker::with_programs(
            Some(dir.join("docker.json")),
            dir.join("compose"),
            Box::new(fake),
        ));
        assert!(
            Arc::new(Docker::default())
                .set(Some(true), None, None)
                .unwrap_err()
                .contains("Paritas OS")
        );

        // Projects are kept and checked without the engine.
        let err = docker
            .save_project("web", "nonsense", Some("A=1"), None)
            .unwrap_err();
        assert!(err.contains("services must be a mapping"), "{err}");
        assert!(docker.project_names().is_empty());
        assert!(
            !dir.join("compose/web").exists(),
            "nothing left of a refused one"
        );
        let yaml = "services:\n  app:\n    image: nginx\n";
        let env = "# for the app\nexport PASSWORD=x=y\n TOKEN = z\n";
        let added = docker.save_project("web", yaml, Some(env), None);
        assert_eq!(added.unwrap(), "web added");
        // Kept beside it, checked with it, and as it was unless given.
        let env_file = dir.join("compose/web/.env");
        assert_eq!(docker.env_text("web").unwrap(), env);
        assert_eq!(docker.info().projects[0].variables, ["PASSWORD", "TOKEN"]);
        docker.save_project("web", yaml, None, None).unwrap();
        assert_eq!(docker.env_text("web").unwrap(), env);
        let last = ran.lock().unwrap().last().unwrap().clone();
        assert!(
            last.contains("--env-file ") && last.contains(".env -f "),
            "{last}"
        );
        docker.save_project("web", yaml, Some(" \n"), None).unwrap();
        assert!(!env_file.exists() && docker.env_text("web").unwrap().is_empty());
        let left = std::fs::read_dir(dir.join("compose/web")).unwrap();
        let mut left: Vec<_> = left.map(|e| e.unwrap().file_name()).collect();
        left.sort();
        assert_eq!(left, ["compose.yaml", "compose.yaml.tmp"]);
        docker
            .save_project("tools", yaml, None, Some(false))
            .unwrap();
        assert_eq!(docker.project_names(), ["tools", "web"]);
        assert_eq!(docker.compose_text("web").unwrap(), yaml);
        assert!(
            docker
                .act("web", "up")
                .unwrap_err()
                .contains("Docker is off")
        );

        // On, while the array is stopped: kept for its start, on a disk
        // chosen then (auto, the default).
        assert!(docker.set(Some(true), Some("parity"), None).is_err());
        assert!(
            docker
                .set(Some(true), None, None)
                .unwrap()
                .contains("starts with the array")
        );
        assert_eq!(docker.info().location, "auto");
        let systemctl = || {
            ran.lock()
                .unwrap()
                .iter()
                .filter(|r| r.starts_with("systemctl"))
                .count()
        };
        assert_eq!(systemctl(), 0);

        // The array starts with no disk mounted: told, not started.
        let mount_root = dir.join("mnt");
        for d in ["disk1", "disk2"] {
            std::fs::create_dir_all(mount_root.join(d)).unwrap();
        }
        docker.array_started(&mount_root);
        let info = docker.info();
        assert!(
            !info.running && info.error.as_deref().unwrap().contains("no data disk"),
            "{info:?}"
        );
        docker.array_stopping().unwrap();

        // Auto takes the disk with the most free space, and keeps it.
        let point = |slot| crate::fs::mount_point(&mount_root, slot);
        mounts
            .lock()
            .unwrap()
            .extend([(point(0), 10), (point(1), 50)]);
        let wait = || {
            while docker.info().projects.iter().any(|p| p.busy.is_some()) {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        };
        docker.array_started(&mount_root);
        wait();
        let info = docker.info();
        assert_eq!((info.error, info.disk.as_deref()), (None, Some("disk 2")));
        assert_eq!(docker.config().chosen, Some(1));
        assert!(written.lock().unwrap().last().unwrap().1.contains("disk2"));
        assert!(
            mount_root.join("disk2/appdata/web").is_dir(),
            "the project's folder"
        );
        docker.array_stopping().unwrap();
        mounts.lock().unwrap().insert(point(0), 100);
        docker.array_started(&mount_root);
        wait();
        assert_eq!(docker.info().disk.as_deref(), Some("disk 2"), "kept");
        docker.array_stopping().unwrap();
        mounts.lock().unwrap().remove(&point(1));
        docker.array_started(&mount_root);
        wait();
        assert_eq!(
            docker.info().disk.as_deref(),
            Some("disk 1"),
            "the one there"
        );

        // To a boot stick too full: refused, Docker stays where it was.
        mounts
            .lock()
            .unwrap()
            .insert(PathBuf::from(STICK_ROOT), 1 << 30);
        let e = docker.set(None, Some("usb"), None).unwrap_err();
        assert!(e.contains("stays where it was (auto)"), "{e}");
        wait();
        let info = docker.info();
        assert_eq!(
            (info.location.as_str(), info.disk.as_deref()),
            ("auto", Some("disk 1"))
        );
        assert!(info.error.is_none(), "{info:?}");

        // To the boot stick while running: an image made, mounted, used.
        mounts
            .lock()
            .unwrap()
            .insert(PathBuf::from(STICK_ROOT), 14 << 30);
        assert!(
            docker
                .set(None, Some("usb"), None)
                .unwrap()
                .contains("started")
        );
        wait();
        let info = docker.info();
        assert_eq!(
            (info.location.as_str(), info.disk.as_deref()),
            ("usb", None)
        );
        assert!(info.data_dir.unwrap().starts_with(STICK_MOUNT));
        let made = format!("fallocate -l {STICK_IMAGE_MAX}");
        assert!(
            ran.lock().unwrap().iter().any(|r| r.starts_with(&made)),
            "{:?}",
            ran.lock().unwrap()
        );
        assert!(docker.programs.mounted(Path::new(STICK_MOUNT)));
        docker.array_stopping().unwrap();
        assert!(
            !docker.programs.mounted(Path::new(STICK_MOUNT)),
            "unmounted at the stop"
        );
        // Made once only.
        docker.array_started(&mount_root);
        wait();
        docker.array_stopping().unwrap();
        assert_eq!(
            ran.lock()
                .unwrap()
                .iter()
                .filter(|r| r.starts_with("fallocate"))
                .count(),
            1
        );

        // Off: nothing runs; the settings are kept.
        assert_eq!(
            docker.set(Some(false), None, None).unwrap(),
            "Docker is off"
        );
        let config = docker.config();
        assert_eq!((config.enabled, config.location), (false, Location::Stick));
        assert!(config.manual.contains("tools"));
        assert_eq!(docker.info().projects.len(), 2);
        assert!(systemctl() > 0);

        assert!(docker.remove_project("web").unwrap().contains("removed"));
        assert_eq!(docker.project_names(), ["tools"]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

//! Updating Paritas OS from the running system (see the OS guide,
//! https://github.com/ParitasStorage/ParitasOS/blob/main/docs/os.md, "Updates").
//!
//! A release is the build's zip (`paritas-<version>.zip`): the stick's
//! `EFI/` and `paritas/` folders. Its `paritas/SHA256SUMS` lists every
//! file's SHA-256, and `paritas/SHA256SUMS.minisig` signs that list with
//! the project's release key (minisign, legacy Ed25519 signatures), whose
//! public half is built in ([`RELEASE_KEYS`]). A release is taken from
//! GitHub's release list, or from a zip downloaded by hand.
//!
//! On the stick, the system lives in `paritas/`. An update:
//!
//! 1. unpacks the new system to `paritas.new/` (removing the previous
//!    system first if there is no room for three), flushes it, and checks
//!    every file read back from the stick against the signed list;
//! 2. puts the release's boot loader files in `EFI/` where they differ;
//! 3. renames `paritas/` to `paritas.previous/` and `paritas.new/` to
//!    `paritas/`;
//! 4. sets `paritas_trial=1` in GRUB's environment block
//!    (`EFI/paritas/grubenv`).
//!
//! The boot menu (`os/grub.cfg` in ParitasOS) starts whichever of `paritas`,
//! `paritas.new`, `paritas.previous` is complete, in that order, so an
//! update cut off by a power cut still starts. It moves `paritas_trial`
//! from 1 to 2 when it starts the new system; finding 2 (the new system
//! never said it started) it starts `paritas.previous` instead and sets 3.
//! Once running, the server calls [`after_boot`]: the new system clears
//! the mark; the previous one, started instead, puts itself back in
//! `paritas/` and says the update failed.

use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

/// The project's releases (GitHub's API).
pub const RELEASES_URL: &str = "https://api.github.com/repos/ParitasStorage/ParitasOS/releases";

/// The public keys releases are signed with, as minisign writes them: one or
/// more, in any order. A release signed with any of them is taken. Paritas
/// Installer has the same file (`src/release-key.pub` there): change both.
/// What to do when a key is added, lost or leaked is in ParitasOS,
/// `docs/os.md`, "The release keys".
pub const RELEASE_KEYS: &str = include_str!("../release-key.pub");

/// A test build's extra key: the public key (minisign's base64 line) that
/// was in `PARITAS_TEST_RELEASE_KEY` when it was built, so that test images
/// can be signed without the release key (the OS's boot test). The release
/// build refuses to run with it set (`tools/release/ci-build.sh` in
/// ParitasOS), and `paritas --version` says when a build trusts one.
pub const TEST_RELEASE_KEY: Option<&str> = option_env!("PARITAS_TEST_RELEASE_KEY");

/// Every key a release may be signed with: [`RELEASE_KEYS`], and a test
/// build's [`TEST_RELEASE_KEY`].
pub fn trusted_keys() -> String {
    match TEST_RELEASE_KEY {
        Some(test) => format!("{RELEASE_KEYS}\n{test}\n"),
        None => RELEASE_KEYS.to_string(),
    }
}

/// Where the stick is mounted on Paritas OS.
pub const STICK_ROOT: &str = "/boot";

/// The system's folder on the stick.
pub const SYSTEM: &str = "paritas";
/// The new system's folder while an update puts it in place.
pub const NEW: &str = "paritas.new";
/// The previous system's folder, kept to start instead.
pub const PREVIOUS: &str = "paritas.previous";

/// Where the web server keeps a release uploaded to install (its
/// CacheDirectory=): removed once installed. On Paritas OS it is in the
/// system's memory, as all of `/` is; not in `/run`, whose 10% of the
/// memory may be smaller than a release.
pub const UPLOADS: &str = "/var/cache/paritas-web";

/// Where the server downloads a release to install, likewise.
pub const DOWNLOADS: &str = "/var/cache/paritas";

/// GRUB's environment block on the stick, which counts a new system's
/// tries (see the module's documentation).
pub const GRUBENV: &str = "EFI/paritas/grubenv";

/// In a system folder: the list of its files' SHA-256s.
pub const SUMS: &str = "SHA256SUMS";
/// In a system folder: the signature over [`SUMS`].
pub const SIGNATURE: &str = "SHA256SUMS.minisig";

/// The files a system folder must have.
const NEEDED: [&str; 4] = ["vmlinuz", "initrd.img", "filesystem.squashfs", "version"];

// --- Releases ---

/// A published release.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Release {
    /// Its version, such as `0.2.0` (the tag without its `v`).
    pub version: String,
    /// Its title.
    pub name: String,
    /// Its notes (Markdown).
    pub notes: String,
    /// When it was published (RFC 3339).
    pub published: String,
    /// Whether it is a test release.
    pub prerelease: bool,
    /// Where its zip is downloaded from, if it has one.
    pub zip_url: Option<String>,
    /// The zip's size in bytes.
    pub zip_size: u64,
    /// Whether it is newer than the system running.
    pub newer: bool,
}

/// The releases in GitHub's answer (`GET /repos/{owner}/{repo}/releases`),
/// newest first, drafts left out; `newer` compared with `running`.
pub fn parse_releases(json: &[u8], running: &str) -> Result<Vec<Release>, String> {
    let list: serde_json::Value =
        serde_json::from_slice(json).map_err(|e| format!("the release list: {e}"))?;
    let list = list.as_array().ok_or("the release list is not a list")?;
    let mut out = Vec::new();
    for r in list {
        if r["draft"].as_bool().unwrap_or(false) {
            continue;
        }
        let tag = r["tag_name"].as_str().unwrap_or_default();
        let version = tag.strip_prefix('v').unwrap_or(tag).to_string();
        if version.is_empty() {
            continue;
        }
        let zip_name = format!("paritas-{version}.zip");
        let zip = r["assets"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|a| a["name"].as_str() == Some(zip_name.as_str()));
        out.push(Release {
            newer: compare_versions(&version, running) == Ordering::Greater,
            name: r["name"]
                .as_str()
                .filter(|n| !n.is_empty())
                .unwrap_or(tag)
                .to_string(),
            notes: r["body"].as_str().unwrap_or_default().to_string(),
            published: r["published_at"].as_str().unwrap_or_default().to_string(),
            prerelease: r["prerelease"].as_bool().unwrap_or(false),
            zip_url: zip.and_then(|a| a["browser_download_url"].as_str().map(String::from)),
            zip_size: zip.and_then(|a| a["size"].as_u64()).unwrap_or(0),
            version,
        });
    }
    out.sort_by(|a, b| compare_versions(&b.version, &a.version));
    Ok(out)
}

/// Compares versions such as `0.10.1` and `0.2.0-rc.1` by their numbers;
/// a pre-release (`-...`) comes before the release itself.
pub fn compare_versions(a: &str, b: &str) -> Ordering {
    let split = |v: &str| {
        let v = v.trim().trim_start_matches('v');
        let (main, pre) = v.split_once('-').map_or((v, None), |(m, p)| (m, Some(p)));
        let nums: Vec<u64> = main.split('.').map(|n| n.parse().unwrap_or(0)).collect();
        (nums, pre.map(str::to_owned))
    };
    let ((mut an, ap), (mut bn, bp)) = (split(a), split(b));
    let len = an.len().max(bn.len());
    an.resize(len, 0);
    bn.resize(len, 0);
    an.cmp(&bn).then_with(|| match (ap, bp) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (Some(x), Some(y)) => compare_parts(&x, &y),
    })
}

/// Whether `version` is a beta: whoever runs one is to hear of the next one, as
/// that has the corrections. Until 1.0.0, all are.
pub fn is_beta(version: &str) -> bool {
    version.contains('-') || compare_versions(version, "1.0.0").is_lt()
}

/// Compares what follows a version's `-` part by part: `rc.10` is after
/// `rc.9`, and a number before a word.
fn compare_parts(a: &str, b: &str) -> Ordering {
    let (mut a, mut b) = (a.split('.'), b.split('.'));
    loop {
        let order = match (a.next(), b.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => Ordering::Less,
            (Some(_), None) => Ordering::Greater,
            (Some(x), Some(y)) => match (x.parse::<u64>(), y.parse::<u64>()) {
                (Ok(x), Ok(y)) => x.cmp(&y),
                (Ok(_), Err(_)) => Ordering::Less,
                (Err(_), Ok(_)) => Ordering::Greater,
                _ => x.cmp(y),
            },
        };
        if order.is_ne() {
            return order;
        }
    }
}

// --- Checking a release ---

/// Checks `sig`, a minisign signature file, over `data`, made by one of
/// the public keys in `keys`.
pub fn verify_signature(data: &[u8], sig: &str, keys: &str) -> Result<(), String> {
    use base64::Engine;
    let b64 = |s: &str| {
        base64::engine::general_purpose::STANDARD
            .decode(s.trim())
            .map_err(|e| format!("not base64: {e}"))
    };
    let mut lines = sig.lines().filter(|l| !l.trim().is_empty());
    let (Some(_untrusted), Some(signature), Some(trusted), Some(global)) =
        (lines.next(), lines.next(), lines.next(), lines.next())
    else {
        return Err("the signature is not a minisign signature".into());
    };
    let signature = b64(signature)?;
    if signature.len() != 74 {
        return Err("the signature is not a minisign signature".into());
    }
    let (algorithm, key_id, signature) = (&signature[..2], &signature[2..10], &signature[10..]);
    if algorithm != b"Ed" {
        return Err(
            "the signature is of a kind not taken (sign with minisign -l, legacy Ed25519)".into(),
        );
    }
    let trusted = trusted
        .strip_prefix("trusted comment: ")
        .ok_or("the signature has no trusted comment")?;
    let global = b64(global)?;
    let key = keys
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with("untrusted comment:"))
        .filter_map(|l| b64(l).ok())
        .find(|k| k.len() == 42 && &k[..2] == b"Ed" && &k[2..10] == key_id)
        .ok_or("signed with a key Paritas does not know")?;
    let key = ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, &key[10..]);
    key.verify(data, signature)
        .map_err(|_| "the signature does not match: the file was changed")?;
    let mut both = signature.to_vec();
    both.extend_from_slice(trusted.as_bytes());
    key.verify(&both, &global)
        .map_err(|_| "the signature's comment was changed")?;
    Ok(())
}

/// The files in a `SHA256SUMS` list (`sha256sum`'s output): (path on the
/// stick, SHA-256 in hex). Only paths under `EFI/` and `paritas/`.
pub fn parse_sums(text: &str) -> Result<Vec<(PathBuf, String)>, String> {
    let mut out = Vec::new();
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let (hash, path) = line
            .split_once(' ')
            .ok_or_else(|| format!("{SUMS}: not a checksum line: {line}"))?;
        let path = path.trim_start_matches([' ', '*']);
        let hash = hash.to_ascii_lowercase();
        if hash.len() != 64 || !hash.bytes().all(|c| c.is_ascii_hexdigit()) {
            return Err(format!("{SUMS}: not a SHA-256: {line}"));
        }
        out.push((
            stick_path(path).ok_or_else(|| format!("{SUMS}: {path}: not a system file"))?,
            hash,
        ));
    }
    Ok(out)
}

/// `path` (`/`-separated) if it is a plain path under `EFI/` or `paritas/`.
fn stick_path(path: &str) -> Option<PathBuf> {
    let p = Path::new(path);
    let plain = p.components().all(|c| matches!(c, Component::Normal(_)));
    let top = p.components().next()?.as_os_str().to_str()?;
    (plain && (top == "EFI" || top == SYSTEM) && p.components().count() > 1)
        .then(|| p.to_path_buf())
}

/// Where a stick path of a release is kept in a system folder: `paritas/X`
/// as `X`, `EFI/X` as `EFI/X` (the boot loader that came with it).
fn in_folder(stick: &Path) -> PathBuf {
    stick
        .strip_prefix(SYSTEM)
        .map_or_else(|_| stick.to_path_buf(), Path::to_path_buf)
}

/// What to tell the user if the system that runs is not the one on the
/// stick, from the kernel's command line, the running version, and the
/// version in a folder of the stick: another drive had Paritas on it too,
/// and it was started from there.
pub fn another_system(
    cmdline: &str,
    running: &str,
    on_stick: impl Fn(&str) -> Option<String>,
) -> Option<String> {
    let folder = cmdline
        .split_whitespace()
        .find_map(|w| w.strip_prefix("live-media-path=/"))?;
    let there = on_stick(folder)?.trim().to_string();
    (!there.is_empty() && !running.is_empty() && there != running).then(|| {
        format!(
            "Paritas {running} is running, but the boot drive has {there}: another drive with \
             Paritas on it is plugged in, and the system was started from that one. Take the other \
             drive out, and restart."
        )
    })
}

/// [`another_system`] of the system this runs on.
pub fn started_from_another() -> Option<String> {
    let read = |p: &str| {
        std::fs::read_to_string(crate::shares::host_path(Path::new(p))).unwrap_or_default()
    };
    let release = read(crate::system::RELEASE);
    let running = release
        .lines()
        .find_map(|l| l.strip_prefix("PARITAS_VERSION="))?;
    another_system(&read("/proc/cmdline"), running.trim(), |folder| {
        std::fs::read_to_string(crate::shares::host_path(
            &Path::new(STICK_ROOT).join(folder).join("version"),
        ))
        .ok()
    })
}

/// A file's SHA-256 in hex.
pub fn sha256_file(path: &Path) -> std::io::Result<String> {
    use std::io::Read;
    let mut f = std::fs::File::open(path)?;
    let mut ctx = ring::digest::Context::new(&ring::digest::SHA256);
    let mut buf = vec![0; 1 << 20];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        ctx.update(&buf[..n]);
    }
    Ok(ctx
        .finish()
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

/// In a system folder: present when it was installed without a valid
/// signature, at the administrator's choice (a modified system).
pub const UNSIGNED: &str = "UNSIGNED";

/// Checks a system folder that need not be signed: its files are there,
/// and match `SHA256SUMS` if it has one (damage still shows). Returns its
/// version.
pub fn verify_unsigned(dir: &Path) -> Result<String, String> {
    for need in NEEDED {
        if !dir.join(need).is_file() {
            return Err(format!("no {SYSTEM}/{need}: not a Paritas system"));
        }
    }
    if let Ok(sums) = std::fs::read(dir.join(SUMS)) {
        let sums = String::from_utf8(sums).map_err(|_| format!("{SUMS}: not text"))?;
        for (stick, hash) in parse_sums(&sums)? {
            let file = in_folder(&stick);
            let got =
                sha256_file(&dir.join(&file)).map_err(|e| format!("{}: {e}", stick.display()))?;
            if got != hash {
                return Err(format!(
                    "{}: does not match its checksum (damaged in the download, or on the stick)",
                    stick.display()
                ));
            }
        }
    }
    let version =
        std::fs::read_to_string(dir.join("version")).map_err(|e| format!("version: {e}"))?;
    Ok(version.trim().to_string())
}

/// Checks a system folder against its signed list, with the keys in
/// `keys`: every file listed is there and matches, nothing else is. Returns
/// its version.
pub fn verify_system(dir: &Path, keys: &str) -> Result<String, String> {
    let read = |name: &str| {
        std::fs::read(dir.join(name)).map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => format!("no {name}: not a signed Paritas release"),
            _ => format!("{name}: {e}"),
        })
    };
    let sums = read(SUMS)?;
    let sig = String::from_utf8(read(SIGNATURE)?).map_err(|_| format!("{SIGNATURE}: not text"))?;
    verify_signature(&sums, &sig, keys).map_err(|e| format!("{SIGNATURE}: {e}"))?;
    let sums = String::from_utf8(sums).map_err(|_| format!("{SUMS}: not text"))?;
    let listed = parse_sums(&sums)?;
    for need in NEEDED {
        if !listed
            .iter()
            .any(|(p, _)| p == &Path::new(SYSTEM).join(need))
        {
            return Err(format!("{SUMS} does not list {SYSTEM}/{need}"));
        }
    }
    let mut seen = std::collections::BTreeSet::new();
    for (stick, hash) in &listed {
        let file = in_folder(stick);
        let got = sha256_file(&dir.join(&file)).map_err(|e| format!("{}: {e}", stick.display()))?;
        if &got != hash {
            return Err(format!(
                "{}: does not match its checksum (damaged in the download, or on the stick)",
                stick.display()
            ));
        }
        seen.insert(file);
    }
    for file in files_under(dir).map_err(|e| format!("{}: {e}", dir.display()))? {
        if file != Path::new(SUMS) && file != Path::new(SIGNATURE) && !seen.contains(&file) {
            return Err(format!("{}: not in the signed list", file.display()));
        }
    }
    let version =
        std::fs::read_to_string(dir.join("version")).map_err(|e| format!("version: {e}"))?;
    Ok(version.trim().to_string())
}

/// The files under `dir`, as paths relative to it.
fn files_under(dir: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    let mut todo = vec![PathBuf::new()];
    while let Some(rel) = todo.pop() {
        for entry in std::fs::read_dir(dir.join(&rel))? {
            let entry = entry?;
            let path = rel.join(entry.file_name());
            if entry.file_type()?.is_dir() {
                todo.push(path);
            } else {
                out.push(path);
            }
        }
    }
    Ok(out)
}

/// The bytes a folder's files take.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn size_of(dir: &Path) -> u64 {
    files_under(dir)
        .map(|files| {
            files
                .iter()
                .filter_map(|f| std::fs::metadata(dir.join(f)).ok())
                .map(|m| m.len())
                .sum()
        })
        .unwrap_or(0)
}

// --- GRUB's environment block ---

/// The size of GRUB's environment block.
const ENV_SIZE: usize = 1024;
const ENV_HEADER: &str = "# GRUB Environment Block\n";

/// The variables in an environment block.
pub fn env_parse(block: &[u8]) -> BTreeMap<String, String> {
    String::from_utf8_lossy(block)
        .lines()
        .filter(|l| !l.starts_with('#'))
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

/// An environment block holding `vars`.
pub fn env_block(vars: &BTreeMap<String, String>) -> Result<Vec<u8>, String> {
    let mut out = ENV_HEADER.as_bytes().to_vec();
    for (k, v) in vars {
        if k.contains(['=', '\n']) || v.contains(['\n', '\\']) {
            return Err(format!("cannot keep {k}={v} in GRUB's environment"));
        }
        out.extend_from_slice(format!("{k}={v}\n").as_bytes());
    }
    if out.len() > ENV_SIZE {
        return Err("GRUB's environment is full".into());
    }
    out.resize(ENV_SIZE, b'#');
    Ok(out)
}

/// The variable counting a new system's tries.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
const TRIAL: &str = "paritas_trial";

// --- Kernel options, and the machine's ID ---

/// The variable with the kernel options that were chosen.
const OPTIONS: &str = "paritas_options";
/// The variable counting their tries, as [`TRIAL`]: 1 is set with new ones,
/// the boot menu makes it 2 when it uses them, and it is cleared once the
/// system is up. Finding 2, or 3 (told of), the menu leaves them out.
const OPTIONS_TRY: &str = "paritas_options_try";
/// The variable with the machine's ID.
const MACHINE: &str = "paritas_machine";

/// Whether the kernel options chosen are in use.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum OptionsState {
    /// The running system was started with them.
    InUse,
    /// The next start uses them.
    NextStart,
    /// The system did not come up with them: they are left out until they
    /// are changed.
    LeftOut,
}

/// The state of kernel options `wanted`, by GRUB's variables and the running
/// system's command line. `None` if none are wanted.
pub fn options_state(
    vars: &BTreeMap<String, String>,
    wanted: &str,
    cmdline: &str,
) -> Option<OptionsState> {
    if wanted.is_empty() {
        return None;
    }
    let words: Vec<&str> = cmdline.split_whitespace().collect();
    let used = wanted.split_whitespace().all(|w| words.contains(&w));
    let kept = vars.get(OPTIONS).map(String::as_str) == Some(wanted);
    Some(match vars.get(OPTIONS_TRY).map(String::as_str) {
        _ if used => OptionsState::InUse,
        Some("2" | "3") if kept => OptionsState::LeftOut,
        _ => OptionsState::NextStart,
    })
}

/// GRUB's variables once the system is up, with the kernel options `wanted`
/// and the machine's ID `machine`; and whether the options were left out,
/// which is to be told of.
pub fn synced_vars(
    vars: &BTreeMap<String, String>,
    wanted: &str,
    machine: Option<&str>,
    cmdline: &str,
) -> (BTreeMap<String, String>, bool) {
    let mut new = vars.clone();
    if let Some(m) = machine {
        new.insert(MACHINE.into(), m.into());
    }
    if vars.get(OPTIONS).map_or("", String::as_str) != wanted {
        // Changed: they get a try of their own.
        new.remove(OPTIONS);
        new.remove(OPTIONS_TRY);
        if !wanted.is_empty() {
            new.insert(OPTIONS.into(), wanted.into());
            new.insert(OPTIONS_TRY.into(), "1".into());
        }
        return (new, false);
    }
    let tried = vars.get(OPTIONS_TRY).map(String::as_str) == Some("2");
    match options_state(vars, wanted, cmdline) {
        Some(OptionsState::InUse) if tried => {
            new.remove(OPTIONS_TRY);
            (new, false)
        }
        Some(OptionsState::LeftOut) if tried => {
            new.insert(OPTIONS_TRY.into(), "3".into());
            (new, true)
        }
        _ => (new, false),
    }
}

/// Whether `text` is a machine ID: 32 lower-case hexadecimal digits, not all
/// zeros.
pub fn is_machine_id(text: &str) -> bool {
    text.len() == 32
        && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        && text.bytes().any(|b| b != b'0')
}

// --- After a start ---

/// What to do once a system has started, from the folder it was started
/// from (`live-media-path`), the trial mark, and which folders are there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AfterBoot {
    /// Nothing.
    Nothing,
    /// A new system started: clear the mark.
    Started,
    /// An update was cut off before `paritas.new` was renamed: finish
    /// that, then as [`AfterBoot::Started`].
    FinishSwap,
    /// The new system did not start, and the previous one was started
    /// instead: put it back in `paritas/`.
    RollBack,
    /// A new system left unfinished by an update that was cut off before
    /// it was put in place: remove it.
    RemoveNew,
}

/// Decides [`AfterBoot`].
pub fn after_boot_action(booted: &str, trial: Option<&str>, new_there: bool) -> AfterBoot {
    match (booted, trial) {
        (NEW, _) => AfterBoot::FinishSwap,
        (PREVIOUS, Some("3")) => AfterBoot::RollBack,
        (SYSTEM, Some(_)) => AfterBoot::Started,
        (SYSTEM, None) if new_there => AfterBoot::RemoveNew,
        _ => AfterBoot::Nothing,
    }
}

/// Whether the boot copied the system to RAM: `toram`, or
/// `toram=filesystem.squashfs` (that file only, as the boot menu has
/// it), on the kernel's command line.
pub fn runs_from_ram(cmdline: &str) -> bool {
    cmdline
        .split_whitespace()
        .any(|w| w == "toram" || w.starts_with("toram="))
}

/// The folder the system started from, from the kernel's command line.
pub fn booted_from(cmdline: &str) -> Option<String> {
    cmdline
        .split_whitespace()
        .find_map(|w| w.strip_prefix("live-media-path="))
        .map(|p| p.trim_matches('/').to_string())
}

// --- State, for the CLI and the web page ---

/// Where an update stands.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateStatus {
    /// Why this system cannot be updated from here, if it cannot.
    pub unsupported: Option<String>,
    /// The version running.
    pub running: String,
    /// The stick folder it started from (`paritas`, or `paritas.previous`
    /// when the previous version was chosen at boot).
    pub booted_from: String,
    /// The version in `paritas/`, which starts next.
    pub installed: Option<String>,
    /// The version kept in `paritas.previous/`.
    pub previous: Option<String>,
    /// A newer version that is published, if one is known of (see
    /// [`crate::announce`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub newer: Option<String>,
    /// Whether a new system was put in place since this one started.
    pub restart_needed: bool,
    /// Whether the system in `paritas/` was installed without a valid
    /// signature (a modified system, see [`UNSIGNED`]).
    #[serde(default)]
    pub installed_unsigned: bool,
    /// Whether the system running was.
    #[serde(default)]
    pub running_unsigned: bool,
    /// The stick's free space, in bytes.
    pub free: u64,
    /// The stick's size, in bytes.
    pub bytes: u64,
    /// The update being made, or the last one since the server started.
    pub job: Option<Job>,
}

/// An update being made.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Job {
    /// What is installed: a version, or a file's name.
    pub what: String,
    /// Where it is: `downloading`, `unpacking`, `checking`, `installing`,
    /// `done` or `failed`.
    pub phase: String,
    /// Bytes done in this phase.
    pub done: u64,
    /// Bytes in this phase, if known (0 if not).
    pub total: u64,
    /// How it ended: what to do next, or why it failed.
    pub message: Option<String>,
}

impl Job {
    /// Whether it is still going.
    pub fn running(&self) -> bool {
        !matches!(self.phase.as_str(), "done" | "failed")
    }
}

/// The update being made, shared by the server's threads.
#[derive(Debug, Default)]
pub struct Updater {
    job: std::sync::Mutex<Option<Job>>,
}

impl Updater {
    /// The job, if any.
    pub fn job(&self) -> Option<Job> {
        self.job.lock().unwrap().clone()
    }

    /// Starts a job for `what`, unless one is running.
    pub fn begin(&self, what: &str) -> Result<(), String> {
        let mut job = self.job.lock().unwrap();
        if job.as_ref().is_some_and(Job::running) {
            return Err("an update is already being made".into());
        }
        *job = Some(Job {
            what: what.to_string(),
            phase: "downloading".into(),
            ..Job::default()
        });
        Ok(())
    }

    /// Moves the job on.
    pub fn progress(&self, phase: &str, done: u64, total: u64) {
        if let Some(j) = self.job.lock().unwrap().as_mut() {
            j.phase = phase.into();
            j.done = done;
            j.total = total;
        }
    }

    /// Ends the job.
    pub fn end(&self, result: &Result<String, String>) {
        if let Some(j) = self.job.lock().unwrap().as_mut() {
            let (phase, message) = match result {
                Ok(m) => ("done", m),
                Err(e) => ("failed", e),
            };
            j.phase = phase.into();
            j.message = Some(message.clone());
        }
    }
}

// --- On the stick (Linux) ---

#[cfg(target_os = "linux")]
pub use self::stick_ops::*;

#[cfg(target_os = "linux")]
mod stick_ops {
    use super::*;
    use std::fs;
    use std::io::{Read, Write};

    /// The largest release taken.
    const MAX_RELEASE: u64 = 2 << 30;
    /// Room left free on the stick after an update, for settings.
    const MARGIN: u64 = 32 << 20;

    fn err(path: &Path) -> impl Fn(std::io::Error) -> String + '_ {
        move |e| format!("{}: {e}", path.display())
    }

    /// The kernel's command line.
    pub fn cmdline() -> String {
        fs::read_to_string("/proc/cmdline").unwrap_or_default()
    }

    /// Why the system cannot be updated in place, if it cannot.
    pub fn unsupported(root: &Path, cmdline: &str) -> Option<String> {
        if !Path::new(crate::system::RELEASE).exists() || !root.join(SYSTEM).is_dir() {
            return Some("this system did not start from a Paritas USB stick".into());
        }
        if !super::runs_from_ram(cmdline) {
            return Some(
                "the system was started reading from the stick (the verbose boot entry): \
                 restart normally to update it"
                    .into(),
            );
        }
        None
    }

    fn version_in(dir: &Path) -> Option<String> {
        fs::read_to_string(dir.join("version"))
            .ok()
            .map(|v| v.trim().to_string())
    }

    /// The running version (`/etc/paritas-release`).
    pub fn running_version() -> String {
        fs::read_to_string(crate::system::RELEASE)
            .unwrap_or_default()
            .lines()
            .find_map(|l| l.strip_prefix("PARITAS_VERSION="))
            .unwrap_or("unknown")
            .trim()
            .to_string()
    }

    /// Marks, for this boot, that a new system was put in place.
    const INSTALLED_MARK: &str = "/run/paritas/update-installed";

    /// Where the update stands, with `root` the stick.
    pub fn status(root: &Path, updater: &Updater) -> UpdateStatus {
        let cmdline = cmdline();
        let (free, bytes) = space(root).unwrap_or((0, 0));
        // The previous version, once it has put itself back after an update
        // that failed, is where the system is.
        let folder = booted_from(&cmdline)
            .map(|f| {
                if f == PREVIOUS && !root.join(PREVIOUS).is_dir() {
                    SYSTEM.to_string()
                } else {
                    f
                }
            })
            .unwrap_or_default();
        UpdateStatus {
            unsupported: unsupported(root, &cmdline),
            running: running_version(),
            booted_from: folder.clone(),
            installed: version_in(&root.join(SYSTEM)),
            previous: version_in(&root.join(PREVIOUS)),
            newer: None,
            restart_needed: Path::new(INSTALLED_MARK).exists(),
            installed_unsigned: root.join(SYSTEM).join(UNSIGNED).exists(),
            running_unsigned: root.join(&folder).join(UNSIGNED).exists(),
            free,
            bytes,
            job: updater.job(),
        }
    }

    /// The free space and size of the file system at `path`.
    pub fn space(path: &Path) -> Option<(u64, u64)> {
        use std::os::unix::ffi::OsStrExt;
        let c = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
        let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
        if unsafe { libc::statvfs(c.as_ptr(), &mut s) } != 0 {
            return None;
        }
        let unit = s.f_frsize as u64;
        Some((s.f_bavail as u64 * unit, s.f_blocks as u64 * unit))
    }

    /// The RAM free for a download.
    pub fn ram_available() -> u64 {
        fs::read_to_string("/proc/meminfo")
            .unwrap_or_default()
            .lines()
            .find_map(|l| l.strip_prefix("MemAvailable:"))
            .and_then(|v| v.trim().trim_end_matches("kB").trim().parse::<u64>().ok())
            .map_or(0, |kb| kb * 1024)
    }

    /// Fetches the release list from `url`.
    pub fn releases(url: &str) -> Result<Vec<Release>, String> {
        let agent = crate::download::agent();
        let mut resp = agent
            .get(url)
            .header("Accept", "application/vnd.github+json")
            .header("User-Agent", "paritas-updater")
            .call()
            .map_err(|e| format!("cannot get the release list ({url}): {e}"))?;
        let body = resp
            .body_mut()
            .with_config()
            .limit(8 << 20)
            .read_to_vec()
            .map_err(|e| format!("the release list: {e}"))?;
        parse_releases(&body, &running_version())
    }

    /// Downloads `url` to `to`, telling `progress` the bytes done and the
    /// total.
    pub fn download(url: &str, to: &Path, progress: &dyn Fn(u64, u64)) -> Result<(), String> {
        let mut resp = crate::download::agent()
            .get(url)
            .header("User-Agent", "paritas-updater")
            .call()
            .map_err(|e| format!("cannot download {url}: {e}"))?;
        let total = resp
            .headers()
            .get("content-length")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(0);
        if total > MAX_RELEASE {
            return Err(format!("{url}: too large to be a Paritas release"));
        }
        if total > 0 && total + (128 << 20) > ram_available() {
            return Err(format!(
                "not enough free memory to download the release ({} MiB): download it by hand \
                 and install it from a data disk",
                total >> 20
            ));
        }
        if let Some(dir) = to.parent() {
            fs::create_dir_all(dir).map_err(err(dir))?;
            let free = space(dir).map_or(u64::MAX, |(free, _)| free);
            if total > 0 && total + (64 << 20) > free {
                return Err(format!(
                    "not enough room in {} to download the release ({} MiB, {} MiB free)",
                    dir.display(),
                    total >> 20,
                    free >> 20
                ));
            }
        }
        let mut file = fs::File::create(to).map_err(err(to))?;
        let mut body = resp.body_mut().with_config().limit(MAX_RELEASE).reader();
        let mut buf = vec![0; 1 << 20];
        let mut done = 0;
        loop {
            let n = body
                .read(&mut buf)
                .map_err(|e| format!("downloading {url}: {e}"))?;
            if n == 0 {
                break;
            }
            file.write_all(&buf[..n]).map_err(err(to))?;
            done += n as u64;
            progress(done, total);
        }
        Ok(())
    }

    /// Writes `bytes` to `path` and flushes it to the disk; then drops it
    /// from the page cache, so that checking it reads what the disk holds.
    fn write_through(
        path: &Path,
        from: &mut dyn Read,
        progress: &mut dyn FnMut(u64),
    ) -> Result<(), String> {
        use std::os::unix::io::AsRawFd;
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir).map_err(err(dir))?;
        }
        let mut f = fs::File::create(path).map_err(err(path))?;
        let mut buf = vec![0; 1 << 20];
        loop {
            let n = from.read(&mut buf).map_err(err(path))?;
            if n == 0 {
                break;
            }
            f.write_all(&buf[..n]).map_err(err(path))?;
            progress(n as u64);
        }
        f.sync_all().map_err(err(path))?;
        unsafe { libc::posix_fadvise(f.as_raw_fd(), 0, 0, libc::POSIX_FADV_DONTNEED) };
        Ok(())
    }

    fn sync_dir(dir: &Path) {
        if let Ok(d) = fs::File::open(dir) {
            let _ = d.sync_all();
        }
    }

    /// What an install did.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct Installed {
        /// The version installed.
        pub version: String,
        /// The version that was running, kept to start instead.
        pub previous: Option<String>,
        /// Whether the older previous version had to be removed first to
        /// make room.
        pub removed_previous: Option<String>,
        /// The boot loader files replaced.
        pub boot_files: Vec<PathBuf>,
        /// Installed without a valid signature, as allowed.
        pub unsigned: bool,
    }

    /// Installs the release `zip` on the stick at `root`, checked with
    /// `keys`; `progress` is told the phase, the bytes done and the total.
    /// With `allow_unsigned`, a system whose signature is missing or not
    /// made with `keys` is installed too, marked [`UNSIGNED`].
    pub fn install(
        zip: &Path,
        root: &Path,
        keys: &str,
        allow_unsigned: bool,
        progress: &dyn Fn(&str, u64, u64),
    ) -> Result<Installed, String> {
        if let Some(why) = unsupported(root, &cmdline()) {
            return Err(why);
        }
        let file = fs::File::open(zip).map_err(err(zip))?;
        let mut archive = zip::ZipArchive::new(file)
            .map_err(|e| format!("{}: not a Paritas release ({e})", zip.display()))?;
        // The release's files: (index, path on the stick, size).
        let mut entries = Vec::new();
        for i in 0..archive.len() {
            let f = archive.by_index(i).map_err(|e| e.to_string())?;
            if f.is_dir() {
                continue;
            }
            let name = f.name().map_err(|e| e.to_string())?.to_string();
            let Some((top, rest)) = name.split_once('/') else {
                continue;
            };
            if !top.starts_with("paritas-") {
                continue;
            }
            let Some(stick) = stick_path(rest) else {
                continue;
            };
            entries.push((i, stick, f.size()));
        }
        if !entries
            .iter()
            .any(|(_, p, _)| p == &Path::new(SYSTEM).join("filesystem.squashfs"))
        {
            return Err(format!(
                "{}: not a Paritas release (no {SYSTEM}/filesystem.squashfs)",
                zip.display()
            ));
        }
        // The version file last: the boot menu takes paritas.new as whole
        // once it is there.
        entries.sort_by_key(|(_, p, _)| p == &Path::new(SYSTEM).join("version"));
        let need: u64 = entries.iter().map(|(_, _, s)| s).sum();

        let new = root.join(NEW);
        let previous = root.join(PREVIOUS);
        if new.exists() {
            fs::remove_dir_all(&new).map_err(err(&new))?;
        }
        let (free, _) = space(root).ok_or("cannot read the stick's free space")?;
        let mut removed_previous = None;
        if need + MARGIN > free {
            let kept = size_of(&previous);
            if previous.is_dir() && need + MARGIN <= free + kept {
                removed_previous = version_in(&previous).or(Some("unknown".into()));
                fs::remove_dir_all(&previous).map_err(err(&previous))?;
                sync_dir(root);
            } else {
                let with_previous = if previous.is_dir() {
                    format!(
                        " ({} MiB with the previous version removed)",
                        (free + kept) >> 20
                    )
                } else {
                    String::new()
                };
                return Err(format!(
                    "the stick has {} MiB free{with_previous}; the update needs {} MiB. \
                     Write the release to a stick of 8 GB or more with paritas-usb, \
                     keeping the settings (its partition fills the stick, unlike one \
                     written from the image file)",
                    free >> 20,
                    (need + MARGIN) >> 20
                ));
            }
        }

        let mut done = 0;
        for (i, stick, _) in &entries {
            let mut f = archive.by_index(*i).map_err(|e| e.to_string())?;
            let to = new.join(in_folder(stick));
            write_through(&to, &mut f, &mut |n| {
                done += n;
                progress("unpacking", done, need);
            })?;
        }
        sync_dir(&new);
        sync_dir(root);

        progress("checking", 0, need);
        let checked = match verify_system(&new, keys) {
            Ok(v) => Ok((v, false)),
            Err(e) if allow_unsigned => match verify_unsigned(&new) {
                Ok(v) => {
                    eprintln!("paritasd: installing an unsigned system, as chosen: {e}");
                    fs::write(new.join(UNSIGNED), format!("{e}\n"))
                        .map_err(err(&new.join(UNSIGNED)))
                        .map(|()| (v, true))
                }
                Err(e) => Err(e),
            },
            Err(e) => Err(e),
        };
        let (version, unsigned) = match checked {
            Ok(v) => v,
            Err(e) => {
                let _ = fs::remove_dir_all(&new);
                return Err(e);
            }
        };

        progress("installing", 0, 0);
        let boot_files = install_boot_files(&new, root)?;
        ensure_env(root)?;
        let running = version_in(&root.join(SYSTEM));
        if previous.exists() {
            fs::remove_dir_all(&previous).map_err(err(&previous))?;
            sync_dir(root);
        }
        crate::record::rename(&root.join(SYSTEM), &previous).map_err(err(&previous))?;
        crate::record::rename(&new, &root.join(SYSTEM)).map_err(err(&new))?;
        set_trial(root, Some("1"))?;
        if let Some(dir) = Path::new(INSTALLED_MARK).parent() {
            let _ = fs::create_dir_all(dir);
        }
        let _ = fs::write(INSTALLED_MARK, &version);
        Ok(Installed {
            version,
            previous: running,
            removed_previous,
            boot_files,
            unsigned,
        })
    }

    /// Puts the boot loader files that came with the system in `dir` on
    /// the stick, where they differ. Returns those replaced.
    fn install_boot_files(dir: &Path, root: &Path) -> Result<Vec<PathBuf>, String> {
        let efi = dir.join("EFI");
        if !efi.is_dir() {
            return Ok(Vec::new());
        }
        let mut replaced = Vec::new();
        for rel in files_under(&efi).map_err(err(&efi))? {
            let from = efi.join(&rel);
            let to = root.join("EFI").join(&rel);
            let same = match (fs::read(&from), fs::read(&to)) {
                (Ok(a), Ok(b)) => a == b,
                _ => false,
            };
            if same {
                continue;
            }
            // Written beside it and renamed over it: the window in which a
            // power cut can spoil the boot loader is the rename's.
            let tmp = to.with_extension("paritas-new");
            let mut src = fs::File::open(&from).map_err(err(&from))?;
            write_through(&tmp, &mut src, &mut |_| {})?;
            crate::record::rename(&tmp, &to).map_err(err(&to))?;
            replaced.push(Path::new("EFI").join(rel));
        }
        Ok(replaced)
    }

    /// Makes GRUB's environment block if it is missing: GRUB writes it
    /// only in place.
    fn ensure_env(root: &Path) -> Result<(), String> {
        let path = root.join(GRUBENV);
        if fs::metadata(&path).is_ok_and(|m| m.len() == ENV_SIZE as u64) {
            return Ok(());
        }
        write_env(root, &BTreeMap::new())
    }

    fn write_env(root: &Path, vars: &BTreeMap<String, String>) -> Result<(), String> {
        let path = root.join(GRUBENV);
        let block = env_block(vars)?;
        if let Some(d) = path.parent() {
            fs::create_dir_all(d).map_err(err(d))?;
        }
        // In place, at the same size: no cluster is freed or taken.
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .map_err(err(&path))?;
        f.write_all(&block).map_err(err(&path))?;
        f.set_len(ENV_SIZE as u64).map_err(err(&path))?;
        f.sync_all().map_err(err(&path))?;
        if let Some(d) = path.parent() {
            sync_dir(d);
        }
        Ok(())
    }

    fn read_env(root: &Path) -> BTreeMap<String, String> {
        fs::read(root.join(GRUBENV))
            .map(|b| env_parse(&b))
            .unwrap_or_default()
    }

    fn set_trial(root: &Path, value: Option<&str>) -> Result<(), String> {
        let mut vars = read_env(root);
        match value {
            Some(v) => vars.insert(TRIAL.into(), v.into()),
            None => vars.remove(TRIAL),
        };
        write_env(root, &vars)
    }

    /// Where the stick at `root` keeps the kernel options chosen.
    fn options_file(root: &Path) -> std::path::PathBuf {
        root.join("config/kernel-options")
    }

    /// The kernel options chosen, if they can be used (the file may have been
    /// edited by hand).
    fn options_wanted(root: &Path) -> String {
        let text = fs::read_to_string(options_file(root)).unwrap_or_default();
        crate::system::check_kernel_options(&text).unwrap_or_default()
    }

    /// The kernel options chosen, and whether they are in use.
    pub fn kernel_options(root: &Path) -> (String, Option<OptionsState>) {
        let wanted = options_wanted(root);
        let state = options_state(&read_env(root), &wanted, &cmdline());
        (wanted, state)
    }

    /// Keeps `options` (checked) for the next start; none if empty.
    pub fn set_kernel_options(root: &Path, options: &str) -> Result<(), String> {
        let file = options_file(root);
        if options.is_empty() {
            crate::record::remove(&file).map_err(err(&file))?;
        } else {
            let text = format!("{options}\n");
            crate::record::save(&file, text.as_bytes()).map_err(err(&file))?;
        }
        if let Some(d) = file.parent() {
            sync_dir(d);
        }
        // Given anew, the same ones get another try.
        let mut vars = read_env(root);
        vars.remove(OPTIONS);
        vars.remove(OPTIONS_TRY);
        write_env(root, &synced_vars(&vars, options, None, "").0)
    }

    /// Once the system is up: has the boot menu know the kernel options and
    /// the machine's ID that the settings have (a backup restored may have
    /// brought others). The ID is made at the first start, and is the same
    /// from the second on, and with it the address the server gives itself
    /// where none is given out. Returns a notification to make, if any.
    pub fn sync_boot_options(root: &Path) -> Option<(String, String)> {
        let cmdline = cmdline();
        if unsupported(root, &cmdline).is_some() {
            return None;
        }
        let file = root.join("config/state/machine-id");
        let read = |p: &Path| fs::read_to_string(p).unwrap_or_default().trim().to_string();
        let mut machine = Some(read(&file)).filter(|m| is_machine_id(m));
        if machine.is_none() {
            let now = read(&crate::stick::in_system(Path::new("/etc/machine-id")));
            if is_machine_id(&now) {
                let kept = crate::record::save(&file, format!("{now}\n").as_bytes());
                match kept.map_err(err(&file)) {
                    Ok(()) => machine = Some(now),
                    Err(e) => eprintln!("paritasd: keeping the machine's ID: {e}"),
                }
            }
        }
        let wanted = options_wanted(root);
        let vars = read_env(root);
        let (new, left_out) = synced_vars(&vars, &wanted, machine.as_deref(), &cmdline);
        if new != vars {
            if let Err(e) = write_env(root, &new) {
                eprintln!("paritasd: the boot menu's settings: {e}");
            }
        }
        left_out.then(|| {
            (
                "The kernel options were left out".into(),
                format!(
                    "The system did not come up with them ({wanted}), so it was started without. \
                     They are not tried again until they are changed (Settings \u{203a} System)."
                ),
            )
        })
    }

    /// Makes the previous system the one that starts, and the current one
    /// the previous. Each step leaves a stick that starts (see
    /// `os/grub.cfg` in ParitasOS): `paritas.new` is started while `paritas` is
    /// missing.
    pub fn roll_back(root: &Path) -> Result<String, String> {
        if let Some(why) = unsupported(root, &cmdline()) {
            return Err(why);
        }
        let (current, previous, new) = (root.join(SYSTEM), root.join(PREVIOUS), root.join(NEW));
        let Some(to) = version_in(&previous) else {
            return Err("no previous version is kept on the stick".into());
        };
        if new.exists() {
            fs::remove_dir_all(&new).map_err(err(&new))?;
        }
        crate::record::rename(&current, &new).map_err(err(&current))?;
        crate::record::rename(&previous, &current).map_err(err(&previous))?;
        crate::record::rename(&new, &previous).map_err(err(&new))?;
        set_trial(root, None)?;
        if let Some(dir) = Path::new(INSTALLED_MARK).parent() {
            let _ = fs::create_dir_all(dir);
        }
        let _ = fs::write(INSTALLED_MARK, &to);
        Ok(to)
    }

    /// Once the system has started: finishes or undoes an update (see
    /// [`AfterBoot`]). Returns a notification to make, if any: (whether it
    /// is an alert, subject, body).
    pub fn after_boot(root: &Path) -> Option<(bool, String, String)> {
        let cmdline = cmdline();
        if unsupported(root, &cmdline).is_some() {
            return None;
        }
        let booted = booted_from(&cmdline)?;
        let env = read_env(root);
        let trial = env.get(TRIAL).map(String::as_str);
        let action = after_boot_action(&booted, trial, root.join(NEW).exists());
        let running = running_version();
        let fail = |what: &str, e: String| {
            Some((
                true,
                format!("Could not {what}"),
                format!("{e}. Check the stick (paritas system stick)."),
            ))
        };
        match action {
            AfterBoot::Nothing => None,
            AfterBoot::RemoveNew => {
                let _ = fs::remove_dir_all(root.join(NEW));
                None
            }
            AfterBoot::Started | AfterBoot::FinishSwap => {
                if action == AfterBoot::FinishSwap {
                    if let Err(e) = crate::record::rename(&root.join(NEW), &root.join(SYSTEM)) {
                        return fail("finish the update", e.to_string());
                    }
                    sync_dir(root);
                }
                if let Err(e) = set_trial(root, None) {
                    return fail("finish the update", e);
                }
                let previous = version_in(&root.join(PREVIOUS));
                Some((
                    false,
                    format!("Paritas was updated to {running}"),
                    format!(
                        "The new version started. {} is kept on the stick, and can be started \
                         instead from the boot menu, or made the one that starts \
                         (paritas system update rollback).",
                        previous.map_or("The previous version".to_string(), |v| format!(
                            "The previous version, {v},"
                        ))
                    ),
                ))
            }
            AfterBoot::RollBack => {
                let failed = version_in(&root.join(SYSTEM)).unwrap_or_else(|| "unknown".into());
                let current = root.join(SYSTEM);
                if let Err(e) = fs::remove_dir_all(&current) {
                    return fail("go back to the previous version", e.to_string());
                }
                sync_dir(root);
                if let Err(e) = crate::record::rename(&root.join(PREVIOUS), &current) {
                    return fail("go back to the previous version", e.to_string());
                }
                sync_dir(root);
                let _ = set_trial(root, None);
                Some((
                    true,
                    format!("The update to {failed} did not start"),
                    format!(
                        "Paritas started its previous version, {running}, instead, and keeps \
                         it; {failed} was removed from the stick. Its first start ended \
                         before the system was up (the console or the boot log shows why)."
                    ),
                ))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_system_from_another_drive() {
        let line = "BOOT_IMAGE=/paritas/vmlinuz boot=live live-media-path=/paritas quiet";
        let stick =
            |v: &'static str| move |folder: &str| (folder == "paritas").then(|| format!("{v}\n"));
        assert_eq!(another_system(line, "0.2.0", stick("0.2.0")), None);
        let told = another_system(line, "0.1.0", stick("0.2.0")).unwrap();
        assert!(
            told.contains("0.1.0 is running") && told.contains("has 0.2.0"),
            "{told}"
        );
        // Not the Paritas OS, or no stick.
        assert_eq!(another_system("quiet", "0.1.0", stick("0.2.0")), None);
        assert_eq!(another_system(line, "0.1.0", |_| None), None);
        assert_eq!(another_system(line, "", stick("0.2.0")), None);
    }

    #[test]
    fn versions() {
        assert_eq!(compare_versions("1.0-rc.10", "1.0-rc.9"), Ordering::Greater);
        assert_eq!(compare_versions("1.0-rc.1", "1.0-rc"), Ordering::Greater);
        assert_eq!(compare_versions("1.0-2", "1.0-beta"), Ordering::Less);
        assert_eq!(compare_versions("0.10.0", "0.9.9"), Ordering::Greater);
        assert_eq!(compare_versions("0.9.10", "0.9.9"), Ordering::Greater);
        assert_eq!(compare_versions("0.9.10", "0.10.0"), Ordering::Less);
        assert_eq!(compare_versions("v1.0", "1.0.0"), Ordering::Equal);
        assert_eq!(compare_versions("1.0.0-rc.1", "1.0.0"), Ordering::Less);
        assert_eq!(
            compare_versions("1.0.0-rc.2", "1.0.0-rc.1"),
            Ordering::Greater
        );
    }

    #[test]
    fn betas() {
        assert!(is_beta("0.9.9") && is_beta("v0.10.0") && is_beta("1.1.0-rc.1"));
        assert!(!is_beta("1.0.0") && !is_beta("1.10.0"));
    }

    #[test]
    fn releases_from_github() {
        let json = br#"[
          {"tag_name":"v0.1.0","name":"","body":"first","published_at":"2026-12-01T00:00:00Z","draft":false,"prerelease":false,
           "assets":[{"name":"paritas-0.1.0.zip","browser_download_url":"https://x/0.1.0.zip","size":400}]},
          {"tag_name":"v0.3.0","name":"Draft","draft":true,"assets":[]},
          {"tag_name":"v0.2.0-rc.1","name":"Two","body":"","published_at":"","draft":false,"prerelease":true,
           "assets":[{"name":"SHA256SUMS","browser_download_url":"https://x/sums","size":1}]}
        ]"#;
        let r = parse_releases(json, "0.1.0").unwrap();
        assert_eq!(r.len(), 2, "no draft");
        assert_eq!(
            (r[0].version.as_str(), r[0].newer, r[0].prerelease),
            ("0.2.0-rc.1", true, true)
        );
        assert_eq!(r[0].zip_url, None);
        assert_eq!((r[1].name.as_str(), r[1].newer), ("v0.1.0", false));
        assert_eq!(r[1].zip_url.as_deref(), Some("https://x/0.1.0.zip"));
        assert!(parse_releases(b"{}", "0.1.0").is_err());
    }

    /// A new minisign key pair's public file, and a signature by it, made with
    /// ring as minisign makes them (legacy Ed25519).
    fn sign(data: &[u8], key_id: [u8; 8], comment: &str) -> (String, String) {
        use base64::Engine;
        use ring::signature::KeyPair;
        let b64 = |b: &[u8]| base64::engine::general_purpose::STANDARD.encode(b);
        let made =
            ring::signature::Ed25519KeyPair::generate_pkcs8(&ring::rand::SystemRandom::new());
        let pair = ring::signature::Ed25519KeyPair::from_pkcs8(made.unwrap().as_ref()).unwrap();
        let mut public = b"Ed".to_vec();
        public.extend_from_slice(&key_id);
        public.extend_from_slice(pair.public_key().as_ref());
        let sig = pair.sign(data);
        let mut first = b"Ed".to_vec();
        first.extend_from_slice(&key_id);
        first.extend_from_slice(sig.as_ref());
        let mut both = sig.as_ref().to_vec();
        both.extend_from_slice(comment.as_bytes());
        let global = pair.sign(&both);
        (
            format!("untrusted comment: minisign public key\n{}\n", b64(&public)),
            format!(
                "untrusted comment: signature\n{}\ntrusted comment: {comment}\n{}\n",
                b64(&first),
                b64(global.as_ref())
            ),
        )
    }

    #[test]
    fn signatures() {
        let (key, sig) = sign(b"hello", [1; 8], "paritas 0.2.0");
        verify_signature(b"hello", &sig, &key).unwrap();
        assert!(
            verify_signature(b"hellO", &sig, &key)
                .unwrap_err()
                .contains("changed")
        );
        let other = sig.replace("paritas 0.2.0", "paritas 9.9.9");
        assert!(
            verify_signature(b"hello", &other, &key)
                .unwrap_err()
                .contains("comment")
        );
        let (stranger, _) = sign(b"", [2; 8], "");
        assert!(
            verify_signature(b"hello", &sig, &stranger)
                .unwrap_err()
                .contains("does not know")
        );
        assert!(verify_signature(b"hello", "nonsense", &key).is_err());
        // The keys built in are always trusted.
        assert!(trusted_keys().starts_with(RELEASE_KEYS));
        assert_eq!(trusted_keys() == RELEASE_KEYS, TEST_RELEASE_KEY.is_none());
    }

    /// With a second key, a release signed with either is taken: should one be
    /// lost, the other still brings updates.
    #[test]
    fn any_of_several_keys() {
        let (first, by_first) = sign(b"hello", [1; 8], "x");
        let (second, by_second) = sign(b"hello", [2; 8], "x");
        let (third, by_third) = sign(b"hello", [3; 8], "x");
        let (_, by_false_second) = sign(b"hello", [2; 8], "x");
        let check = |sig: &str, keys: &str| verify_signature(b"hello", sig, keys);
        let both = format!("{first}{second}");
        let turned = format!("{second}{first}");
        for keys in [&both, &turned, &both.replace('\n', "\r\n\r\n")] {
            check(&by_first, keys).unwrap();
            check(&by_second, keys).unwrap();
            assert!(verify_signature(b"hellO", &by_second, keys).is_err());
            let e = check(&by_third, keys).unwrap_err();
            assert!(e.contains("does not know"), "{e}");
            let e = check(&by_false_second, keys).unwrap_err();
            assert!(e.contains("does not match"), "{e}");
        }
        // The first one dropped, and a third added.
        let later = format!("{second}{third}");
        check(&by_second, &later).unwrap();
        check(&by_third, &later).unwrap();
        assert!(check(&by_first, &later).is_err());
    }

    /// Every key built in can be used: a line that is not a key would be
    /// passed over without a word, and be missed on the day it is needed.
    #[test]
    fn the_keys_built_in() {
        use base64::Engine;
        let lines: Vec<&str> = RELEASE_KEYS.lines().collect();
        assert!(!lines.is_empty() && lines.len() % 2 == 0);
        let mut ids = std::collections::BTreeSet::new();
        for pair in lines.chunks(2) {
            let key = base64::engine::general_purpose::STANDARD.decode(pair[1]);
            let key = key.unwrap();
            assert!(key.len() == 42 && key.starts_with(b"Ed"), "{}", pair[1]);
            let id: String = key[2..10]
                .iter()
                .rev()
                .map(|b| format!("{b:02X}"))
                .collect();
            let comment = format!("untrusted comment: minisign public key {id}");
            assert_eq!(pair[0], comment);
            assert!(ids.insert(id), "a key is there twice");
        }
    }

    #[test]
    fn a_system_is_checked() {
        let dir = std::env::temp_dir().join(format!("paritas-update-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("EFI/BOOT")).unwrap();
        let files = [
            ("vmlinuz", "kernel"),
            ("initrd.img", "initrd"),
            ("filesystem.squashfs", "system"),
            ("version", "0.2.0\n"),
            ("EFI/BOOT/BOOTX64.EFI", "shim"),
        ];
        let mut sums = String::new();
        for (name, body) in files {
            std::fs::write(dir.join(name), body).unwrap();
            let stick = if name.starts_with("EFI") {
                name.to_string()
            } else {
                format!("paritas/{name}")
            };
            sums += &format!("{}  {stick}\n", sha256_file(&dir.join(name)).unwrap());
        }
        std::fs::write(dir.join(SUMS), &sums).unwrap();
        let (key, sig) = sign(sums.as_bytes(), [3; 8], "paritas 0.2.0");
        std::fs::write(dir.join(SIGNATURE), &sig).unwrap();
        assert_eq!(verify_system(&dir, &key).unwrap(), "0.2.0");
        // Unsigned: the files still have to match their sums, if listed.
        let (stranger, _) = sign(b"", [4; 8], "");
        assert!(verify_system(&dir, &stranger).is_err());
        assert_eq!(verify_unsigned(&dir).unwrap(), "0.2.0");
        std::fs::write(dir.join("initrd.img"), "changed").unwrap();
        assert!(verify_unsigned(&dir).unwrap_err().contains("initrd.img"));
        std::fs::write(dir.join("initrd.img"), "initrd").unwrap();
        // A changed file, an extra one, a missing one, another key.
        std::fs::write(dir.join("vmlinuz"), "kernel!").unwrap();
        assert!(verify_system(&dir, &key).unwrap_err().contains("vmlinuz"));
        std::fs::write(dir.join("vmlinuz"), "kernel").unwrap();
        std::fs::write(dir.join("extra"), "x").unwrap();
        assert!(
            verify_system(&dir, &key)
                .unwrap_err()
                .contains("not in the signed list")
        );
        std::fs::remove_file(dir.join("extra")).unwrap();
        let (stranger, _) = sign(b"", [4; 8], "");
        assert!(verify_system(&dir, &stranger).is_err());
        std::fs::remove_file(dir.join(SIGNATURE)).unwrap();
        assert!(
            verify_system(&dir, &key)
                .unwrap_err()
                .contains("not a signed")
        );
        std::fs::remove_dir_all(&dir).unwrap();

        assert!(parse_sums(&format!("{}  ../etc/passwd\n", "0".repeat(64))).is_err());
        assert!(parse_sums(&format!("{}  config/x\n", "0".repeat(64))).is_err());
        assert!(parse_sums("abc  paritas/vmlinuz\n").is_err());
        let ok = parse_sums(&format!("{} *paritas/vmlinuz\n", "A".repeat(64))).unwrap();
        assert_eq!(ok, [(PathBuf::from("paritas/vmlinuz"), "a".repeat(64))]);
    }

    #[test]
    fn grub_environment() {
        let mut vars = BTreeMap::new();
        vars.insert("paritas_trial".to_string(), "1".to_string());
        let block = env_block(&vars).unwrap();
        assert_eq!(block.len(), 1024);
        assert!(block.starts_with(b"# GRUB Environment Block\nparitas_trial=1\n#"));
        assert_eq!(env_parse(&block), vars);
        assert!(env_parse(&env_block(&BTreeMap::new()).unwrap()).is_empty());
        vars.insert("x".into(), "a\nb".into());
        assert!(env_block(&vars).is_err());
    }

    #[test]
    fn kernel_options_have_one_try() {
        use OptionsState::*;
        let map = |v: &[(&str, &str)]| -> BTreeMap<String, String> {
            v.iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect()
        };
        let opts = "nomodeset usb-storage.quirks=152d:0578:u";
        let with = format!("boot=live quiet {opts} panic=30");
        // Chosen: kept with a try, beside what else is there.
        let start = map(&[("paritas_trial", "1")]);
        let (vars, told) = synced_vars(&start, opts, Some("m"), "boot=live");
        let want = [
            ("paritas_trial", "1"),
            ("paritas_options", opts),
            ("paritas_options_try", "1"),
            ("paritas_machine", "m"),
        ];
        assert_eq!((vars.clone(), told), (map(&want), false));
        assert_eq!(options_state(&vars, opts, "boot=live"), Some(NextStart));
        assert_eq!(synced_vars(&vars, opts, None, "boot=live").0, vars);
        // The menu used them, and the system came up.
        let mut tried = vars.clone();
        tried.insert(OPTIONS_TRY.into(), "2".into());
        let (up, told) = synced_vars(&tried, opts, None, &with);
        assert!(!told && !up.contains_key(OPTIONS_TRY));
        assert_eq!(options_state(&up, opts, &with), Some(InUse));
        // Or it did not: they are left out, told of once.
        assert_eq!(options_state(&tried, opts, "boot=live"), Some(LeftOut));
        let (left, told) = synced_vars(&tried, opts, None, "boot=live");
        assert!(told && left[OPTIONS_TRY] == "3");
        assert_eq!(
            synced_vars(&left, opts, None, "boot=live"),
            (left.clone(), false)
        );
        assert_eq!(options_state(&left, opts, "boot=live"), Some(LeftOut));
        // Changed, others get a try; none, nothing is left of them.
        assert_eq!(synced_vars(&left, "acpi=off", None, "").0[OPTIONS_TRY], "1");
        assert_eq!(synced_vars(&left, "", None, "").0.len(), 2);
        assert_eq!(options_state(&up, "", &with), None);
        // Part of a word is not the word.
        assert_eq!(options_state(&up, "nomode", &with), Some(NextStart));

        assert!(is_machine_id("0123456789abcdef0123456789abcdef"));
        for bad in [
            "",
            "uninitialized",
            &"0".repeat(32),
            &"A".repeat(32),
            &"a".repeat(33),
        ] {
            assert!(!is_machine_id(bad), "{bad}");
        }
    }

    #[test]
    fn after_a_start() {
        use AfterBoot::*;
        assert_eq!(after_boot_action("paritas", Some("2"), false), Started);
        assert_eq!(
            after_boot_action("paritas", Some("1"), false),
            Started,
            "started without GRUB counting"
        );
        assert_eq!(after_boot_action("paritas", None, false), Nothing);
        assert_eq!(after_boot_action("paritas", None, true), RemoveNew);
        assert_eq!(
            after_boot_action("paritas.new", Some("2"), false),
            FinishSwap
        );
        assert_eq!(
            after_boot_action("paritas.previous", Some("3"), false),
            RollBack
        );
        assert_eq!(
            after_boot_action("paritas.previous", None, false),
            Nothing,
            "chosen at boot"
        );
        assert_eq!(
            booted_from(
                "BOOT_IMAGE=/paritas/vmlinuz boot=live live-media-path=/paritas.previous toram"
            ),
            Some("paritas.previous".into())
        );
        assert_eq!(booted_from("quiet"), None);
        assert!(runs_from_ram(
            "boot=live live-media-path=/paritas toram=filesystem.squashfs quiet"
        ));
        assert!(runs_from_ram("boot=live toram"));
        assert!(!runs_from_ram("boot=live live-media-path=/paritas quiet"));
    }
}

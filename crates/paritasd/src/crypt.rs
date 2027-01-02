//! Encrypted disks: LUKS2, the kernel's own (docs/adr/0010-encryption.md).
//!
//! An array's disk is encrypted on the device that the server makes of it
//! (`/dev/ublkb0`), so that parity is made of what is encrypted already:
//! checks and rebuilds need no key, and parity disks give nothing away. What
//! is opened is `/dev/mapper/paritas-disk1`, which has the filesystem.
//!
//! Each disk has a random key of its own in its header, which the passphrase
//! opens, or the recovery key ([`crate::mirror_backup::Key`], the same kind as
//! Mirror Backup's). Either opens the disk in any Linux with `cryptsetup open`.
//!
//! A passphrase is given to `cryptsetup` in a file that is in memory only and
//! has no name: never as an argument, which every program can read, and never
//! on a disk. Nothing of it is in what this module prints or returns.

//!
//! What the stick keeps of it, in a folder beside the settings:
//!
//! - the recovery key, in a [`Vault`]: a header of LUKS that the passphrase
//!   opens, or the recovery key itself. A disk that is added later gets both
//!   keys, and one that was away while the passphrase changed is opened with the
//!   recovery key;
//! - a copy of each disk's header, as a disk whose header is lost is lost whole.

use crate::mirror_backup::Key;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// AES-256: XTS takes two keys of 256 bits.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
const CIPHER: [&str; 4] = ["--cipher", "aes-xts-plain64", "--key-size", "512"];

/// How the passphrase opens a disk's key. The memory is less than cryptsetup
/// would take of a large machine: a server with 4 GB has to open its disks too,
/// and so has the computer that one of them is read in later.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
const SLOW: [&str; 6] = [
    "--pbkdf",
    "argon2id",
    "--pbkdf-memory",
    "262144",
    "--iter-time",
    "2000",
];

/// Room for eight keys. A copy of the header is as large as this, and there is
/// one for each disk on the stick.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
const HEADER: [&str; 4] = [
    "--luks2-metadata-size",
    "16k",
    "--luks2-keyslots-size",
    "2048k",
];

/// Where what is encrypted begins on a disk, in bytes: after the header. What a
/// filesystem calls its first byte is this one of the device.
pub const DATA_OFFSET: u64 = 3 << 20;

/// The fewest characters of a passphrase.
pub const SHORTEST: usize = 12;

/// The longest: cryptsetup reads no more of one that is typed.
const LONGEST: usize = 512;

/// A passphrase, or a recovery key as text.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Secret(String);

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret(…)")
    }
}

impl Secret {
    /// One that is to open something: as it was given.
    pub fn given(text: &str) -> Secret {
        Secret(text.to_string())
    }

    /// A new passphrase, if it is good enough.
    pub fn new(text: &str) -> Result<Secret, String> {
        check(text)?;
        Ok(Secret(text.to_string()))
    }

    /// A recovery key, which is always good enough.
    pub fn of_key(key: &Key) -> Secret {
        Secret(key.text().to_string())
    }

    /// The recovery key that it is, if it is one.
    pub fn read_key(&self) -> Result<Key, String> {
        Key::read(&self.0)
    }

    /// Why it cannot be a new passphrase, if it cannot.
    pub fn check(&self) -> Result<(), String> {
        check(&self.0)
    }

    /// It, and the recovery key in it if it is one that was typed in another way
    /// than it was shown.
    pub fn as_typed(&self) -> Vec<Secret> {
        let mut out = vec![self.clone()];
        out.extend(Key::read(&self.0).ok().map(|key| Secret::of_key(&key)));
        out.dedup();
        out
    }

    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    fn bytes(&self) -> &[u8] {
        self.0.as_bytes()
    }
}

/// What is asked of the server about encryption.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Act {
    /// Random words that make a good passphrase: answered with them, and nothing
    /// is kept.
    Suggest,
    /// Choose the passphrase of a server that has none. Answered with the
    /// recovery key, and nothing is changed yet.
    Prepare {
        /// The passphrase.
        passphrase: Secret,
    },
    /// Take both into use, once the recovery key was written down.
    SetUp {
        /// It, typed in.
        recovery: Secret,
    },
    /// Take another passphrase: the old one opens nothing after it.
    Change {
        /// The passphrase as it is, or the recovery key.
        now: Secret,
        /// The new one.
        new: Secret,
    },
    /// Make another recovery key, as the old one was lost or seen by others.
    /// Answered with it; [`Act::SetUp`] takes it into use.
    RenewKey {
        /// The passphrase.
        now: Secret,
    },
    /// Keep a key on the stick, or none any more: with one, the server starts by
    /// itself, and whoever has the stick and a disk can read it.
    StartAlone {
        /// The passphrase.
        now: Secret,
        /// Whether to.
        on: bool,
    },
    /// Open the disks.
    Unlock {
        /// The passphrase, or the recovery key.
        secret: Secret,
    },
    /// Encrypt an array that has files, one disk after the other (see
    /// [`crate::converting`]).
    Convert {
        /// Its name, if there are several.
        #[serde(default)]
        array: Option<String>,
        /// Overwrite what was on each disk.
        #[serde(default)]
        overwrite: bool,
    },
    /// Go on with that after a problem.
    GoOn,
    /// End it: what is encrypted stays so.
    EndConverting,
    /// Put the copy of its header back on a disk that does not open any more, as
    /// its header is damaged.
    RestoreHeader {
        /// The data disk, by name.
        disk: String,
        /// The passphrase, or the recovery key.
        secret: Secret,
    },
}

/// What is encrypted on this server.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EncryptionInfo {
    /// Whether the server has a passphrase.
    pub set_up: bool,
    /// Whether everything waits for it.
    pub waiting: bool,
    /// Whether it was given since the array started: disks can be formatted
    /// encrypted.
    pub unlocked: bool,
    /// Whether a key on the stick opens them at a start.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub starts_alone: bool,
    /// The encrypted disks.
    pub disks: Vec<EncryptedDisk>,
    /// The array that is being encrypted, if one is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub converting: Option<crate::converting::ConvertingStatus>,
}

/// An encrypted disk.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EncryptedDisk {
    /// Its name.
    pub name: String,
    /// Whether it is open.
    pub open: bool,
    /// Whether the boot drive has a copy of its header.
    pub header_kept: bool,
    /// Why it did not open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
}

/// Where the stick keeps what belongs to encryption: beside the shares' file.
pub fn folder_beside(shares_file: &Path) -> PathBuf {
    shares_file.with_file_name("encryption")
}

/// Whether `dev` begins as an encrypted disk does. Quick, and no more than that.
pub fn has_header(dev: &Path) -> bool {
    use std::io::Read;
    let mut start = [0; 6];
    let read = std::fs::File::open(dev).and_then(|mut f| f.read_exact(&mut start));
    read.is_ok() && start == *b"LUKS\xba\xbe"
}

/// Why `text` cannot be a new passphrase. What is checked is what makes one
/// easy to guess for a program that tries the likely ones first.
pub fn check(text: &str) -> Result<(), String> {
    let chars: Vec<char> = text.chars().collect();
    if text.len() > LONGEST {
        return Err(format!("it is longer than {LONGEST} bytes"));
    }
    if chars.iter().any(|c| c.is_control()) {
        return Err("it has a character that cannot be typed, such as a line break".into());
    }
    if text.trim() != text {
        return Err("it begins or ends with a space, which nobody sees".into());
    }
    if chars.len() < SHORTEST {
        return Err(format!(
            "it is too short: take at least {SHORTEST} characters, or better five words or more"
        ));
    }
    let mut different = chars.clone();
    different.sort_unstable();
    different.dedup();
    if different.len() < 6 {
        return Err("it has too few different characters".into());
    }
    // 123456789012, abcdefghijkl and backwards.
    let steps = |by: i64| {
        let pairs = chars.windows(2);
        pairs
            .filter(|w| i64::from(u32::from(w[1])) - i64::from(u32::from(w[0])) == by)
            .count()
    };
    if [1, -1].iter().any(|by| steps(*by) * 2 > chars.len()) {
        return Err("it is mostly characters in a row, such as 12345".into());
    }
    // The same again and again: passwordpassword.
    let repeats =
        |n: usize| chars.len() % n == 0 && chars.chunks(n).all(|part| part == &chars[..n]);
    if (1..=chars.len() / 2).any(repeats) {
        return Err("it is the same piece again and again".into());
    }
    if chars.iter().all(|c| c.is_ascii_digit()) && chars.len() < 24 {
        return Err("it has digits only: add words".into());
    }
    Ok(())
}

/// What a disk that is opened is called in `/dev/mapper`: `disk1`, `cache`.
pub fn mapper_name(of: &str) -> String {
    format!("paritas-{}", of.replace(' ', ""))
}

/// What data slot `slot` is called here: `disk1`.
pub fn disk_name(slot: usize) -> String {
    format!("disk{}", slot + 1)
}

/// What the partition with the UUID `part` is called here, which the cache or a
/// pool is on: `fast-6a0c…`.
pub fn part_name(part: &str) -> String {
    format!("fast-{part}")
}

/// The UUID of the partition whose opened device `path` is, if it is one that
/// [`part_name`] names. Its name has a number at the end if what was opened of
/// it before, and is gone, is still held.
pub fn part_of(path: &Path) -> Option<String> {
    let name = path.strip_prefix("/dev/mapper").ok()?.to_str()?;
    let part = name.strip_prefix("paritas-fast-")?.get(..36)?;
    Some(part.to_owned())
}

/// The device `path` by the name that it was opened with, `/dev/mapper/paritas-…`.
/// The kernel, and what asks it, also say `/dev/dm-2`, which tells nothing.
pub fn named(path: &Path) -> PathBuf {
    let dm = path.strip_prefix("/dev").ok().and_then(Path::to_str);
    let called = dm.filter(|dm| dm.starts_with("dm-")).and_then(|dm| {
        std::fs::read_to_string(Path::new("/sys/class/block").join(dm).join("dm/name")).ok()
    });
    match called.as_deref().map(str::trim).filter(|n| is_ours(n)) {
        Some(called) => Path::new("/dev/mapper").join(called),
        None => path.to_path_buf(),
    }
}

/// The partition with the UUID `part`, if it is there.
pub fn partition(part: &str) -> Option<PathBuf> {
    std::fs::canonicalize(Path::new("/dev/disk/by-partuuid").join(part)).ok()
}

/// Whether a name in `/dev/mapper` is one that [`mapper_name`] gives.
pub fn is_ours(mapper: &str) -> bool {
    mapper.starts_with("paritas-")
}

/// The data slot whose opened device `mapper` names.
pub fn slot_of(mapper: &str) -> Option<usize> {
    let number = mapper.strip_prefix("paritas-disk")?;
    let digits = number.bytes().all(|b| b.is_ascii_digit());
    number
        .parse::<usize>()
        .ok()
        .filter(|_| digits)?
        .checked_sub(1)
}

/// The recovery key as the key of a [`Vault`], of 64 bytes: its text, and
/// random ones.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn to_vault(key: &Key) -> Vec<u8> {
    let mut out = key.text().as_bytes().to_vec();
    // Another key's bytes are as random as any.
    while out.len() < 64 {
        out.extend(Key::new().text().bytes().filter(|b| *b != b'-'));
    }
    out.truncate(64);
    out
}

/// The 64 bytes of a header's own key, in what `cryptsetup` writes of it.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn volume_key_in(dump: &str) -> Option<Vec<u8>> {
    let (_, hex) = dump.split_once("MK dump:")?;
    let digits: Vec<u8> = hex
        .chars()
        .filter(|c| !c.is_whitespace())
        .map_while(|c| c.to_digit(16))
        .map(|d| d as u8)
        .collect();
    let bytes: Vec<u8> = digits.chunks_exact(2).map(|d| d[0] << 4 | d[1]).collect();
    (bytes.len() == 64).then_some(bytes)
}

/// Reads it back, from what `cryptsetup` writes of it.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn from_vault(dump: &str) -> Option<Key> {
    let bytes = volume_key_in(dump)?;
    let text = std::str::from_utf8(bytes.get(..34)?).ok()?;
    Key::read(text).ok()
}

/// What the file with the key for a start is called, beside the [`Vault`].
pub const START_KEY: &str = "start.key";

/// The file on the stick that has the recovery key.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub struct Vault(PathBuf);

impl Vault {
    /// That in `folder`.
    pub fn beside(folder: &Path) -> Vault {
        Vault(folder.join("recovery.luks"))
    }

    /// The key beside it that opens it at a start, if the server is to start by
    /// itself. Not in the backups of the settings: those are kept elsewhere.
    pub fn start_key(&self) -> Option<Secret> {
        let text = std::fs::read_to_string(self.0.with_file_name(START_KEY)).ok()?;
        Key::read(&text).ok().map(|key| Secret::of_key(&key))
    }

    /// Whether there is one: then this server has a passphrase.
    pub fn is_there(&self) -> bool {
        self.0.is_file()
    }
}

/// Where a disk that is opened is.
pub fn mapper_path(of: &str) -> PathBuf {
    PathBuf::from("/dev/mapper").join(mapper_name(of))
}

/// Why `cryptsetup` did not do it, by the number it ended with.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn why(code: Option<i32>, said: &str) -> Refused {
    match code {
        Some(2) => Refused::Wrong,
        Some(3) => Refused::Other("there is not enough memory to open it now".into()),
        Some(5) => Refused::Other("it is open already, or in use".into()),
        _ => {
            let line = said.lines().rev().find(|l| !l.trim().is_empty());
            let line = line.unwrap_or("cryptsetup failed").trim();
            Refused::Other(line.trim_end_matches('.').to_string())
        }
    }
}

/// The number in `Key slot 1 unlocked.`
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn key_number(said: &str) -> Option<u32> {
    let (_, after) = said.split_once("Key slot ")?;
    after.split(' ').next()?.parse().ok()
}

/// The numbers of the keys in a header, from what `cryptsetup` says of it.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn key_numbers(json: &str) -> Vec<u32> {
    let all: serde_json::Value = serde_json::from_str(json).unwrap_or_default();
    let slots = all["keyslots"].as_object();
    let names = slots.into_iter().flat_map(|s| s.keys());
    names.filter_map(|n| n.parse().ok()).collect()
}

/// Why a disk was not opened.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refused {
    /// Neither the passphrase nor the recovery key.
    Wrong,
    /// Something else, in words.
    Other(String),
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refused::Wrong => f.write_str("this is neither its passphrase nor its recovery key"),
            Refused::Other(why) => f.write_str(why),
        }
    }
}

#[cfg(target_os = "linux")]
pub use sys::*;

#[cfg(target_os = "linux")]
mod sys {
    use super::*;
    use std::fs::File;
    use std::io::Write;
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::process::{Command, Stdio};

    /// A file in memory with a secret in it, which has no name anywhere.
    /// `cryptsetup` opens it by this process's own table of open files, which
    /// only root can look into.
    struct Held(File);

    impl Held {
        fn new(secret: &Secret) -> Result<Held, Refused> {
            let failed = |e| Refused::Other(format!("no room in memory for the key: {e}"));
            // SAFETY: a name that is a C string, and flags that exist.
            let fd = unsafe { libc::memfd_create(c"key".as_ptr(), libc::MFD_CLOEXEC) };
            if fd < 0 {
                return Err(failed(std::io::Error::last_os_error()));
            }
            // SAFETY: just made, and nobody else's.
            let mut file = unsafe { File::from_raw_fd(fd) };
            file.write_all(secret.bytes()).map_err(failed)?;
            Ok(Held(file))
        }

        /// Opened anew by each who reads it, so from its beginning.
        fn path(&self) -> String {
            format!("/proc/{}/fd/{}", std::process::id(), self.0.as_raw_fd())
        }
    }

    fn cryptsetup(args: &[&str]) -> Result<(), Refused> {
        output(args).map(drop)
    }

    fn output(args: &[&str]) -> Result<String, Refused> {
        let out = Command::new("cryptsetup")
            .args(["--batch-mode"])
            .args(args)
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .output()
            .map_err(|e| Refused::Other(format!("cryptsetup: {e}")))?;
        if out.status.success() {
            return Ok(String::from_utf8_lossy(&out.stdout).into_owned());
        }
        Err(why(
            out.status.code(),
            &String::from_utf8_lossy(&out.stderr),
        ))
    }

    /// Whether `dev` has a header of LUKS.
    pub fn is_encrypted(dev: &Path) -> bool {
        cryptsetup(&["isLuks", "--type", "luks2", &dev.to_string_lossy()]).is_ok()
    }

    /// A header that `passphrase` opens, with a key of its own, or `volume`.
    fn format(
        dev: &Path,
        label: &str,
        passphrase: &Secret,
        volume: Option<&Held>,
    ) -> Result<(), Refused> {
        let at = dev.to_string_lossy();
        let key = Held::new(passphrase)?;
        let key = (key.path(), key);
        let mut args = vec!["luksFormat", "--type", "luks2", "--hash", "sha256"];
        let offset = (DATA_OFFSET / 512).to_string();
        args.extend(["--sector-size", "4096", "--label", label]);
        args.extend(["--offset", &offset]);
        args.extend(CIPHER);
        args.extend(SLOW);
        args.extend(HEADER);
        let volume = volume.map(Held::path);
        if let Some(volume) = &volume {
            args.extend(["--volume-key-file", volume]);
        }
        args.extend(["--key-file", &key.0, &at]);
        cryptsetup(&args)
    }

    /// Makes `dev` an encrypted disk that `passphrase` and `recovery` open. All
    /// that was on it is lost.
    pub fn make(
        dev: &Path,
        label: &str,
        passphrase: &Secret,
        recovery: &Secret,
    ) -> Result<(), Refused> {
        format(dev, label, passphrase, None)?;
        add_key(dev, passphrase, recovery)
    }

    /// Has `new` open `dev` too, which `known` does.
    pub fn add_key(dev: &Path, known: &Secret, new: &Secret) -> Result<(), Refused> {
        let (known, new) = (Held::new(known)?, Held::new(new)?);
        let (old, more) = (known.path(), new.path());
        let at = dev.to_string_lossy();
        let mut args = vec!["luksAddKey", "--key-file", &old];
        args.extend(SLOW);
        args.extend([&*at, &more]);
        cryptsetup(&args)
    }

    /// The number of the key of `dev` that `secret` opens.
    fn number_of(dev: &Path, secret: &Secret) -> Result<u32, Refused> {
        let key = Held::new(secret)?;
        let at = dev.to_string_lossy();
        let args = ["open", "--test-passphrase", "--verbose", "--key-file"];
        let said = output(&[&args[..], &[&key.path(), &at]].concat())?;
        key_number(&said)
            .ok_or_else(|| Refused::Other("cryptsetup does not say which key it was".into()))
    }

    /// Has `passphrase` and `recovery` open `dev`, and nothing else: one of the
    /// two, or `known`, does now. Cut short, it is done again from the start.
    pub fn settle(
        dev: &Path,
        known: &Secret,
        passphrase: &Secret,
        recovery: &Secret,
    ) -> Result<(), Refused> {
        let mut keep = Vec::new();
        for wanted in [passphrase, recovery] {
            let number = match number_of(dev, wanted) {
                Err(Refused::Wrong) => {
                    add_key(dev, known, wanted)?;
                    number_of(dev, wanted)
                }
                other => other,
            };
            keep.push(number?);
        }
        let at = dev.to_string_lossy();
        let dump = output(&["luksDump", "--dump-json-metadata", &at])?;
        let held = Held::new(passphrase)?;
        for other in key_numbers(&dump).into_iter().filter(|n| !keep.contains(n)) {
            let number = other.to_string();
            cryptsetup(&["luksKillSlot", "--key-file", &held.path(), &at, &number])?;
        }
        Ok(())
    }

    /// Has `old` not open `dev` any more. Never the last one: what opens it
    /// otherwise, `other`, is tried first.
    pub fn remove_key(dev: &Path, old: &Secret, other: &Secret) -> Result<(), Refused> {
        if old == other {
            return Err(Refused::Other("nothing else would open it".into()));
        }
        opens(dev, other)?;
        let old = Held::new(old)?;
        cryptsetup(&["luksRemoveKey", &dev.to_string_lossy(), &old.path()])
    }

    /// Whether `secret` opens `dev`, without opening it.
    pub fn opens(dev: &Path, secret: &Secret) -> Result<(), Refused> {
        let key = Held::new(secret)?;
        let at = dev.to_string_lossy();
        cryptsetup(&["open", "--test-passphrase", "--key-file", &key.path(), &at])
    }

    /// What decrypts what is read of `dev` itself, if `secret` opens it.
    pub fn reader(dev: &Path, secret: &Secret) -> Result<crate::xts::Xts, Refused> {
        let held = Held::new(secret)?;
        let at = dev.to_string_lossy();
        let args = ["luksDump", "--dump-volume-key", "--key-file", &held.path()];
        let said = output(&[&args[..], &[&at]].concat())?;
        let key = volume_key_in(&said);
        let key = key.ok_or_else(|| Refused::Other("cryptsetup does not give its key".into()))?;
        crate::xts::Xts::new(&key).map_err(Refused::Other)
    }

    /// Opens `dev` as [`mapper_path`] of `name`. `trim`: what is unused on it may
    /// be told to the disk, which then shows how much that is.
    pub fn open(dev: &Path, name: &str, secret: &Secret, trim: bool) -> Result<PathBuf, Refused> {
        let key = Held::new(secret)?;
        let (at, mapper) = (dev.to_string_lossy(), mapper_name(name));
        // Kept out of the kernel's keyring: a server that ends leaves it open,
        // and the next one has to be able to go on with it.
        let args = ["open", "--type", "luks2", "--disable-keyring"];
        let trim: &[&str] = if trim { &["--allow-discards"] } else { &[] };
        let of = ["--key-file", &key.path(), &at, &mapper];
        cryptsetup(&[&args[..], trim, &of[..]].concat())?;
        Ok(mapper_path(name))
    }

    /// Closes it: what was opened is gone, and its key with it.
    pub fn close(name: &str) -> Result<(), Refused> {
        cryptsetup(&["close", &mapper_name(name)])
    }

    /// The names of what is open of the cache's and the pools' partitions.
    pub fn open_parts() -> Vec<String> {
        let all = std::fs::read_dir("/sys/block")
            .into_iter()
            .flatten()
            .flatten();
        all.filter_map(|dm| std::fs::read_to_string(dm.path().join("dm/name")).ok())
            .filter_map(|name| Some(name.trim().strip_prefix("paritas-")?.to_owned()))
            .filter(|name| name.starts_with("fast-"))
            .collect()
    }

    /// Closes what is still open of disks whose device is gone, as a server that
    /// died leaves it. What a program still holds goes with that.
    pub fn close_dead() {
        for dm in std::fs::read_dir("/sys/block")
            .into_iter()
            .flatten()
            .flatten()
        {
            let Ok(name) = std::fs::read_to_string(dm.path().join("dm/name")) else {
                continue;
            };
            let name = name.trim();
            let Some(slot) = slot_of(name) else {
                continue;
            };
            if Path::new(&format!("/sys/block/ublkb{slot}")).exists() {
                continue;
            }
            match cryptsetup(&["close", "--deferred", name]) {
                Ok(()) => eprintln!("paritasd: {name}, whose disk is gone, is closed"),
                Err(e) => eprintln!("paritasd: {name}, whose disk is gone, was not closed: {e}"),
            }
        }
    }

    /// Puts a copy of the header of `dev` at `to`, in the place of the one that
    /// was there once the new one is whole.
    pub fn copy_header(dev: &Path, to: &Path) -> Result<(), Refused> {
        let failed = |e: std::io::Error| Refused::Other(format!("{}: {e}", to.display()));
        if let Some(folder) = to.parent() {
            std::fs::create_dir_all(folder).map_err(failed)?;
        }
        let new = to.with_extension("new");
        // What a power cut left: cryptsetup writes over nothing.
        let _ = std::fs::remove_file(&new);
        let (at, name) = (dev.to_string_lossy(), new.to_string_lossy());
        cryptsetup(&["luksHeaderBackup", &at, "--header-backup-file", &name])?;
        let synced = File::open(&new).and_then(|f| f.sync_all());
        synced.map_err(failed)?;
        crate::record::rename(&new, to).map_err(failed)
    }

    impl Vault {
        /// Makes it, with `key` in it, for `passphrase`.
        pub fn make(&self, passphrase: &Secret, key: &Key) -> Result<(), Refused> {
            let at = &self.0;
            let failed = |e: std::io::Error| Refused::Other(format!("{}: {e}", at.display()));
            if let Some(folder) = at.parent() {
                std::fs::create_dir_all(folder).map_err(failed)?;
            }
            let new = at.with_extension("new");
            let file = File::create(&new).map_err(failed)?;
            file.set_len(DATA_OFFSET + (1 << 20)).map_err(failed)?;
            let inside = Secret(String::from_utf8(to_vault(key)).expect("ASCII"));
            let volume = Held::new(&inside)?;
            format(&new, "recovery", passphrase, Some(&volume))?;
            add_key(&new, passphrase, &Secret::of_key(key))?;
            file.sync_all().map_err(failed)?;
            crate::record::rename(&new, at).map_err(failed)
        }

        /// Has a key beside it open it too, which is made if there is none;
        /// `passphrase` opens it now.
        pub fn let_start_alone(&self, passphrase: &Secret) -> Result<(), Refused> {
            let key = match self.start_key() {
                Some(key) if opens(&self.0, &key).is_ok() => return Ok(()),
                Some(key) => key,
                None => {
                    let new = Key::new();
                    let at = self.0.with_file_name(START_KEY);
                    let failed = |e| Refused::Other(format!("{}: {e}", at.display()));
                    crate::record::save(&at, new.text().as_bytes()).map_err(failed)?;
                    Secret::of_key(&new)
                }
            };
            add_key(&self.0, passphrase, &key)?;
            let synced = File::open(&self.0).and_then(|f| f.sync_all());
            synced.map_err(|e| Refused::Other(format!("{}: {e}", self.0.display())))
        }

        /// Removes that key. What it opens has to be made anew after it, as the
        /// file may be found on the stick all the same.
        pub fn forget_start_key(&self) -> Result<(), Refused> {
            let at = self.0.with_file_name(START_KEY);
            let gone = crate::record::remove(&at).map(drop);
            gone.map_err(|e| Refused::Other(format!("{}: {e}", at.display())))
        }

        /// The recovery key, if `secret` opens it.
        pub fn open(&self, secret: &Secret) -> Result<Key, Refused> {
            let held = Held::new(secret)?;
            let at = self.0.to_string_lossy();
            let args = ["luksDump", "--dump-volume-key", "--key-file", &held.path()];
            let said = output(&[&args[..], &[&at]].concat())?;
            from_vault(&said).ok_or_else(|| {
                Refused::Other("what the boot drive keeps of the recovery key is damaged".into())
            })
        }
    }

    /// Puts a copy of its header back on `dev`, if `secret` opens that copy.
    pub fn restore_header(dev: &Path, from: &Path, secret: &Secret) -> Result<(), Refused> {
        opens(from, secret)?;
        let (at, from) = (dev.to_string_lossy(), from.to_string_lossy());
        cryptsetup(&["luksHeaderRestore", &at, "--header-backup-file", &from])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weak_passphrases_are_refused() {
        for (weak, says) in [
            ("short", "too short"),
            ("aaaaaaaaaaaaaaaa", "too few different"),
            ("1234567890123", "in a row"),
            ("zyxwvutsrqponm", "in a row"),
            ("passwordpassword", "again and again"),
            ("19840523198405", "digits only"),
            (" five words of no meaning", "space"),
            ("one line\nand another", "cannot be typed"),
        ] {
            let why = check(weak).expect_err(weak);
            assert!(why.contains(says), "{weak:?}: {why}");
        }
        for good in [
            "correct horse battery staple",
            "Zwölf-Boxkämpfer!",
            "q7#Lm2v!Xe9p",
        ] {
            assert_eq!(check(good), Ok(()), "{good}");
        }
        assert!(check(&"word ".repeat(200)).is_err());
    }

    #[test]
    fn the_recovery_key_is_good_enough() {
        let key = crate::mirror_backup::Key::new();
        assert_eq!(check(key.text()), Ok(()));
    }

    #[test]
    fn a_secret_is_not_printed() {
        let secret = Secret::given("correct horse battery staple");
        assert_eq!(format!("{secret:?}"), "Secret(…)");
    }

    #[test]
    fn a_wrong_passphrase_is_told_from_a_fault() {
        assert_eq!(why(Some(2), "No key available."), Refused::Wrong);
        let other = why(Some(1), "Device x is not a valid LUKS device.\n");
        assert_eq!(
            other,
            Refused::Other("Device x is not a valid LUKS device".into())
        );
    }

    #[test]
    fn keys_by_number() {
        assert_eq!(
            key_number("Key slot 3 unlocked.\nCommand successful.\n"),
            Some(3)
        );
        assert_eq!(key_number("Command successful.\n"), None);
        let json = r#"{"keyslots":{"0":{"type":"luks2"},"2":{"type":"luks2"}},"tokens":{}}"#;
        assert_eq!(key_numbers(json), [0, 2]);
        assert!(key_numbers("no header").is_empty());
    }

    #[test]
    fn names_in_the_mapper() {
        let part = "6a0c1f0e-1111-4222-8333-444455556666";
        let at = mapper_path(&part_name(part));
        assert_eq!(part_of(&at).as_deref(), Some(part));
        let again = mapper_path(&format!("{}-2", part_name(part)));
        assert_eq!(part_of(&again).as_deref(), Some(part));
        assert_eq!(part_of(Path::new("/dev/sdb1")), None);
        assert_eq!(part_of(&mapper_path("disk1")), None);
        assert_eq!(slot_of(&mapper_name(&disk_name(11))), Some(11));
        for other in [
            "paritas-cache",
            "paritas-disk",
            "paritas-disk0",
            "paritas-disk+1",
            "disk1",
        ] {
            assert_eq!(slot_of(other), None, "{other}");
        }
        assert!(is_ours("paritas-cache") && !is_ours("vg-root"));
        assert_eq!(
            mapper_path("disk 12"),
            PathBuf::from("/dev/mapper/paritas-disk12")
        );
    }

    #[test]
    fn the_recovery_key_comes_back_out_of_the_vault() {
        let key = Key::new();
        let bytes = to_vault(&key);
        assert_eq!(bytes.len(), 64);
        // Two halves that are the same are no key for XTS.
        assert_ne!(bytes[..32], bytes[32..]);
        let hex: Vec<String> = bytes.iter().map(|b| format!("{b:02x}")).collect();
        let lines: Vec<String> = hex.chunks(16).map(|l| l.join(" ")).collect();
        let said = format!(
            "LUKS header\nMK bits:\t512\nMK dump:\t{}\n",
            lines.join("\n\t\t")
        );
        assert_eq!(
            from_vault(&said).map(|k| k.text().to_owned()),
            Some(key.text().to_owned())
        );
        assert!(from_vault("MK dump:\t00 11").is_none());
    }

    /// What is decrypted here is what the kernel decrypts. Needs root, and
    /// `cryptsetup`, which takes a loop device for it.
    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "needs root and cryptsetup"]
    fn it_reads_what_the_kernel_wrote() {
        use std::os::unix::fs::FileExt;
        let disk = std::env::temp_dir().join(format!("paritas-xts-{}", std::process::id()));
        std::fs::File::create(&disk)
            .unwrap()
            .set_len(32 << 20)
            .unwrap();
        let pass = Secret::new("correct horse battery staple").unwrap();
        make(&disk, "xts", &pass, &Secret::of_key(&Key::new())).unwrap();
        let name = format!("xts-test-{}", std::process::id());
        let at = open(&disk, &name, &pass, false).unwrap();
        let clear: Vec<u8> = (0..1 << 20).map(|i: u32| (i % 253) as u8).collect();
        let opened = std::fs::OpenOptions::new().write(true).open(&at).unwrap();
        opened.write_all_at(&clear, 9 << 20).unwrap();
        opened.sync_all().unwrap();
        drop(opened);
        close(&name).unwrap();
        let file = std::fs::File::open(&disk).unwrap();
        let mut held = vec![0; 1 << 20];
        file.read_exact_at(&mut held, DATA_OFFSET + (9 << 20))
            .unwrap();
        assert_ne!(held, clear);
        let reader = reader(&disk, &pass).unwrap();
        let was = held.clone();
        reader.open(9 << 20, &mut held).unwrap();
        assert!(held == clear);
        reader.seal(9 << 20, &mut held).unwrap();
        assert!(held == was);
        std::fs::remove_file(&disk).unwrap();
    }

    /// Needs `cryptsetup`, but neither root nor a disk.
    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "needs cryptsetup, and takes half a minute"]
    fn keys_are_added_changed_and_the_header_put_back() {
        let dir = std::env::temp_dir().join(format!("paritas-crypt-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (disk, copy) = (dir.join("disk"), dir.join("header"));
        let file = std::fs::File::create(&disk).unwrap();
        file.set_len(64 << 20).unwrap();
        assert!(!is_encrypted(&disk));
        let first = Secret::new("correct horse battery staple").unwrap();
        let second = Secret::new("another set of five words").unwrap();
        let key = Secret::of_key(&crate::mirror_backup::Key::new());
        make(&disk, "disk1", &first, &key).unwrap();
        assert!(is_encrypted(&disk) && has_header(&disk));
        assert_eq!(opens(&disk, &first), Ok(()));
        assert_eq!(opens(&disk, &key), Ok(()));
        assert_eq!(opens(&disk, &second), Err(Refused::Wrong));
        // What is in the header: as it was asked for.
        let dump = std::process::Command::new("cryptsetup")
            .arg("luksDump")
            .arg(&disk)
            .output()
            .unwrap();
        let dump = String::from_utf8_lossy(&dump.stdout).into_owned();
        for has in [
            "cipher: aes-xts-plain64",
            "Key:        512 bits",
            "argon2id",
        ] {
            assert!(dump.contains(has), "{has} is not in {dump}");
        }
        // A new passphrase, and the old one opens nothing any more.
        add_key(&disk, &first, &second).unwrap();
        assert!(remove_key(&disk, &first, &first).is_err());
        let unknown = Secret::given("never heard of this");
        assert_eq!(remove_key(&disk, &first, &unknown), Err(Refused::Wrong));
        remove_key(&disk, &first, &second).unwrap();
        assert_eq!(opens(&disk, &first), Err(Refused::Wrong));
        assert_eq!(opens(&disk, &second), Ok(()));
        // Both keys of a disk exchanged at once, and nothing else opens it.
        let (third, renewed) = (
            Secret::given("five words that are new"),
            Secret::of_key(&Key::new()),
        );
        add_key(&disk, &second, &Secret::given("one left by a power cut")).unwrap();
        for _ in 0..2 {
            settle(&disk, &key, &third, &renewed).unwrap();
            for (secret, opened) in [
                (&third, true),
                (&renewed, true),
                (&second, false),
                (&key, false),
            ] {
                assert_eq!(opens(&disk, secret).is_ok(), opened);
            }
        }
        settle(&disk, &third, &second, &key).unwrap();
        // The header is lost, and put back.
        copy_header(&disk, &copy).unwrap();
        assert!(std::fs::metadata(&copy).unwrap().len() < 4 << 20);
        use std::os::unix::fs::FileExt;
        file.write_all_at(&vec![0; 4 << 20], 0).unwrap();
        assert!(!is_encrypted(&disk));
        assert_eq!(restore_header(&disk, &copy, &first), Err(Refused::Wrong));
        restore_header(&disk, &copy, &second).unwrap();
        assert_eq!(opens(&disk, &key), Ok(()));
        // The recovery key, with either key, and by nobody else.
        let vault = Vault::beside(&dir.join("new folder"));
        assert!(!vault.is_there());
        let key = Key::new();
        vault.make(&first, &key).unwrap();
        assert!(vault.is_there());
        for opens in [&first, &Secret::of_key(&key)] {
            assert_eq!(vault.open(opens).unwrap().text(), key.text());
        }
        assert!(matches!(vault.open(&second), Err(Refused::Wrong)));
        // A key for a start, which goes, and opens nothing that is made after it.
        assert!(vault.start_key().is_none());
        vault.let_start_alone(&first).unwrap();
        vault.let_start_alone(&first).unwrap();
        let start = vault.start_key().unwrap();
        assert_eq!(vault.open(&start).unwrap().text(), key.text());
        vault.forget_start_key().unwrap();
        vault.make(&first, &key).unwrap();
        assert!(vault.start_key().is_none());
        assert!(matches!(vault.open(&start), Err(Refused::Wrong)));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

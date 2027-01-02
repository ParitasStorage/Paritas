//! Encrypted disks (see [`crate::crypt`]), those of the arrays and the partitions
//! of the cache and the pools: opening them with the passphrase, and closing them
//! again.
//!
//! If there is any, the server is not in use after a start until the passphrase
//! was given: the web page, its health, checks and rebuilds run, while shares, the
//! cache, pools, Docker and virtual machines wait ([`Shared::waiting`]). The
//! passphrase is in the server's memory from then on, until the array stops, so
//! that a disk which comes back or is added is opened too.
//!
//! What is opened stays so while the filesystem on it is checked or mounted
//! anew. A server that dies leaves it open for the next one, which goes on
//! without the passphrase.

use super::*;
use crate::crypt::{self, Act, EncryptedDisk, EncryptionInfo, Refused, Secret, Vault};
use crate::mirror_backup::Key;
use crate::notify::Level;

type Done<T> = std::result::Result<T, String>;

/// What opening one disk takes of the memory, with room to spare.
const MEMORY_FOR_ONE: u64 = 512 << 20;
/// How many are opened at once at most.
const AT_ONCE: u64 = 4;

/// Said of a disk whose start is not what it was.
pub(super) const DAMAGED: &str = "it was encrypted, and its header is damaged: put back the copy \
                                  that the boot drive has (Storage › Encryption)";

/// What opens the disks.
#[derive(Clone, Debug)]
struct Keys {
    /// Not there if they were opened with the recovery key.
    passphrase: Option<Secret>,
    /// Not there if the stick has lost it.
    recovery: Option<Secret>,
}

/// A disk that is encrypted: a data disk of an array, or a partition of the cache
/// or of a pool.
#[derive(Clone, Debug)]
struct Disk {
    /// Its slot in the array.
    slot: Option<usize>,
    /// What people call it: `disk 1`, `Fast 2`.
    called: String,
    path: PathBuf,
    /// What is opened of it is called so, and the copy of its header.
    name: String,
}

impl Disk {
    fn of_slot(slot: usize, path: &Path) -> Disk {
        Disk {
            slot: Some(slot),
            called: member_name(Member::Data(slot)),
            path: path.into(),
            name: crypt::disk_name(slot),
        }
    }
}

/// How much smaller an encrypted partition is inside.
pub(super) fn header_of(encrypted: bool) -> u64 {
    match encrypted {
        true => crypt::DATA_OFFSET,
        false => 0,
    }
}

/// What is known of encryption while the array is served.
#[derive(Default)]
pub(super) struct Locking {
    keys: Mutex<Option<Keys>>,
    /// A passphrase that was chosen, and the recovery key that was made for it
    /// and has yet to be typed in.
    prepared: Mutex<Option<(Secret, Key)>>,
    /// Whether everything waits for the passphrase.
    waiting: AtomicBool,
    /// Set once it was given: the main thread mounts what there is.
    opened: AtomicBool,
    /// Held while the keys are exchanged, or a disk gets them.
    turn: Mutex<()>,
    /// Partitions that did not open: trying takes seconds, so it is done again
    /// once a passphrase was given.
    refused: Mutex<std::collections::BTreeSet<String>>,
}

/// Where the filesystem of the disk at `path` is: what is opened of it, if it is
/// encrypted, or the disk.
pub(super) fn inner(path: &Path) -> PathBuf {
    crate::fs::opened(&device_name(path)).map_or_else(|| path.to_path_buf(), |(_, at)| at)
}

/// What the kernel calls that device: `dm-0`, or `ublkb0`.
pub(super) fn inner_name(path: &Path) -> String {
    let name = device_name(path);
    crate::fs::opened(&name).map_or(name, |(dm, _)| dm)
}

fn is_open(path: &Path) -> bool {
    crate::fs::opened(&device_name(path)).is_some()
}

/// Does `each` with all there is, several at once, as each takes seconds.
fn several<T: Sync, R: Send>(all: &[T], at_once: usize, each: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let mut done = Vec::new();
    for some in all.chunks(at_once.max(1)) {
        thread::scope(|s| {
            let each = &each;
            let threads: Vec<_> = some.iter().map(|t| s.spawn(move || each(t))).collect();
            done.extend(threads.into_iter().map(|t| t.join().expect("no panic")));
        });
    }
    done
}

fn at_once() -> usize {
    let free = std::fs::read_to_string("/proc/meminfo").unwrap_or_default();
    let free = crate::hardware::parse_meminfo(&free).1.unwrap_or(0);
    (free / MEMORY_FOR_ONE).clamp(1, AT_ONCE) as usize
}

fn no_copy(disk: &Disk, why: &Refused) -> String {
    format!(
        "no copy of the header of {} was put on the boot drive: {why}",
        disk.called
    )
}

impl Shared<'_> {
    fn encryption_folder(&self) -> PathBuf {
        crypt::folder_beside(&self.shares_file)
    }

    fn vault(&self) -> Vault {
        Vault::beside(&self.encryption_folder())
    }

    fn header_copy(&self, disk: &Disk) -> PathBuf {
        self.encryption_folder().join(format!("{}.luks", disk.name))
    }

    /// The partitions of the cache and the pools that are encrypted, by UUID, each
    /// with what it is called.
    fn known_parts(&self) -> Vec<(String, String)> {
        let cache = self.cache_config().map(|c| c.encrypted).unwrap_or_default();
        let cache = cache.into_iter().enumerate();
        let mut all: Vec<(String, String)> = cache
            .map(|(i, part)| match i {
                0 => ("cache".to_string(), part),
                i => (format!("cache {}", i + 1), part),
            })
            .collect();
        for pool in self.pools_kept().pools {
            for part in pool.encrypted_parts() {
                let its = pool.disks.iter().find(|d| d.part.as_ref() == Some(&part));
                let number = its.map_or("(new)".to_string(), |d| d.number.to_string());
                all.push((format!("{} {number}", pool.name), part));
            }
        }
        all
    }

    /// Those that are there, open or not.
    fn parts_there(&self) -> Vec<Disk> {
        let known = self.known_parts().into_iter();
        known
            .filter_map(|(called, part)| {
                Some(Disk {
                    slot: None,
                    called,
                    path: crypt::partition(&part)?,
                    name: crypt::part_name(&part),
                })
            })
            .collect()
    }

    /// Opens those of `parts`, partitions by UUID, that are there and closed, if
    /// the passphrase is known.
    pub(super) fn open_parts(&self, parts: &[String]) {
        if parts.is_empty() || self.locking.keys.lock().unwrap().is_none() {
            return;
        }
        let mut closed = self.parts_there();
        closed.retain(|d| {
            let its = |p: &String| crypt::part_name(p) == d.name;
            parts.iter().any(its)
                && !is_open(&d.path)
                && !self.locking.refused.lock().unwrap().contains(&d.name)
                && crypt::has_header(&d.path)
        });
        several(&closed, at_once(), |disk| {
            if let Some(Err(e)) = self.open_disk(disk)
                && !is_open(&disk.path)
            {
                eprintln!("paritasd: {}: it does not open: {e}", disk.called);
                let mut refused = self.locking.refused.lock().unwrap();
                refused.insert(disk.name.clone());
            }
        });
    }

    /// Whether one of `parts` is there and closed.
    pub(super) fn is_locked(&self, parts: &[String]) -> bool {
        let there = parts.iter().filter_map(|p| crypt::partition(p));
        there.into_iter().any(|p| !is_open(&p))
    }

    /// Held while disks are made that get the keys: they are not exchanged
    /// meanwhile, and nothing that was just opened is closed.
    pub(super) fn keys_stay(&self) -> std::sync::MutexGuard<'_, ()> {
        self.locking.turn.lock().unwrap()
    }

    /// Makes an encrypted disk of the partition `part`, if `encrypt`, and opens
    /// it: where its filesystem goes.
    pub(super) fn encrypted_if(&self, encrypt: bool, part: PathBuf) -> Done<PathBuf> {
        if !encrypt {
            return Ok(part);
        }
        let uuid = crate::pools::part_uuid(&part);
        let uuid = uuid.ok_or_else(|| format!("{} has no UUID", part.display()))?;
        self.encrypt(&Disk {
            slot: None,
            called: part.display().to_string(),
            path: part,
            name: crypt::part_name(&uuid),
        })
    }

    /// Closes the partition that `part` was opened of, and says which that is;
    /// `None` if it is not encrypted.
    pub(super) fn close_part(&self, part: &Path) -> Done<Option<PathBuf>> {
        let Some(uuid) = crypt::part_of(part) else {
            return Ok(None);
        };
        let name = part.file_name().unwrap_or_default().to_string_lossy();
        let name = name.strip_prefix("paritas-").unwrap_or(&name).to_owned();
        crypt::close(&name).map_err(|e| format!("{}: {e}", part.display()))?;
        Ok(crypt::partition(&uuid))
    }

    /// Closes what is open of partitions that are gone, or that are neither the
    /// cache's nor a pool's any more. One that is still held stays.
    pub(super) fn close_what_is_over(&self) {
        let open = crypt::open_parts();
        if open.is_empty() {
            return;
        }
        let Ok(_turn) = self.locking.turn.try_lock() else {
            return;
        };
        let known = self.known_parts();
        for name in open {
            let at = crypt::mapper_path(&name);
            let uuid = crypt::part_of(&at).unwrap_or_default();
            let its = known.iter().any(|(_, part)| *part == uuid);
            if (!its || !crate::cache::present(&at)) && crypt::close(&name).is_ok() {
                eprintln!("paritasd: {} is closed: it is not used", at.display());
            }
        }
    }

    /// Whether any data disk is encrypted.
    fn arrays_encrypted(&self) -> bool {
        let known = self.filesystems.lock().unwrap();
        known.values().any(|f| f.encrypted)
    }

    /// Whether a new cache is to be encrypted: beside an encrypted array it has to
    /// be, as its files wait there.
    pub(super) fn cache_to_encrypt(&self, asked: Option<bool>) -> Done<bool> {
        // Also of an array that is going to be.
        let needed = self.arrays_encrypted() || self.conversion().is_some();
        let wanted = asked.unwrap_or(needed);
        if needed && !wanted {
            return Err(
                "the array is encrypted, so its cache has to be, too: its new files wait there"
                    .into(),
            );
        }
        if wanted {
            self.can_encrypt()?;
        }
        Ok(wanted)
    }

    /// Why no disk can be encrypted now, before anything is erased for it.
    pub(super) fn can_encrypt(&self) -> Done<()> {
        self.both_keys().map(drop)
    }

    fn both_keys(&self) -> Done<(Secret, Secret)> {
        let keys = self.locking.keys.lock().unwrap().clone();
        match keys {
            Some(Keys {
                passphrase: Some(passphrase),
                recovery: Some(recovery),
            }) => Ok((passphrase, recovery)),
            _ if self.vault().is_there() => {
                Err("the passphrase has to be given for that first (paritas unlock)".into())
            }
            _ => Err("encryption is not set up yet: choose a passphrase first \
                      (paritas encryption setup)"
                .into()),
        }
    }

    /// Whether everything waits for the passphrase.
    pub(super) fn waiting(&self) -> bool {
        self.locking.waiting.load(Ordering::SeqCst)
    }

    /// Why nothing can be done with the disks yet.
    pub(super) fn not_ready(&self) -> String {
        match self.waiting() {
            true => "the server waits for its passphrase: unlock it first".into(),
            false => "the disks are still being mounted: try again in a moment".into(),
        }
    }

    /// At the start: whether there are encrypted disks that are closed. Then it is
    /// told, and nothing is mounted.
    pub(super) fn waits_for_passphrase(&self) -> bool {
        if self.mount_root.is_none() || self.locked_disks().is_empty() {
            return false;
        }
        if self.opens_alone() {
            return false;
        }
        self.locking.waiting.store(true, Ordering::SeqCst);
        // So that they are not taken for empty ones meanwhile.
        for (slot, path) in self.devices() {
            self.look_only(slot, &path);
        }
        // What was shared before is not there.
        self.sync_shares_quietly();
        self.options.notifier.notify(
            Level::Alert,
            "The server waits for its passphrase",
            "It has encrypted disks. Shares, Docker and virtual machines start once it is \
             unlocked: on the web page, or with `paritas unlock`.",
        );
        true
    }

    /// Opens the disks with the key on the stick, if there is one. Without it, or
    /// if none opens, the passphrase is waited for.
    fn opens_alone(&self) -> bool {
        let vault = self.vault();
        let Some(key) = vault.start_key() else {
            return false;
        };
        let recovery = match vault.open(&key) {
            Ok(recovery) => Secret::of_key(&recovery),
            Err(e) => {
                eprintln!("paritasd: the key on the boot drive opens nothing: {e}");
                return false;
            }
        };
        *self.locking.keys.lock().unwrap() = Some(Keys {
            passphrase: None,
            recovery: Some(recovery),
        });
        let locked = self.locked_disks();
        let opened = several(&locked, at_once(), |disk| {
            self.open_disk(disk).is_some_and(|r| r.is_ok())
        });
        let any = opened.contains(&true);
        if any {
            eprintln!("paritasd: the disks are opened with the key on the boot drive");
        } else {
            *self.locking.keys.lock().unwrap() = None;
        }
        any
    }

    /// After the passphrase was given, or changed: the key on the stick, if there
    /// is one, has to open what was made anew.
    fn keep_starting_alone(&self, passphrase: &Secret) {
        let vault = self.vault();
        if vault.start_key().is_some()
            && let Err(e) = vault.let_start_alone(passphrase)
        {
            eprintln!("paritasd: the server will not start by itself: {e}");
        }
    }

    /// Has the server start by itself from now on, or not any more.
    fn start_alone(&self, now: &Secret, on: bool) -> Done<String> {
        let _turn = self.locking.turn.lock().unwrap();
        let keys = self.keys_from(now, &[])?;
        let (Some(passphrase), Some(recovery)) = (keys.passphrase, keys.recovery) else {
            return Err("this takes the passphrase, not the recovery key".into());
        };
        let vault = self.vault();
        let failed = |e: Refused| format!("the boot drive did not take it: {e}");
        if on {
            vault.let_start_alone(&passphrase).map_err(failed)?;
            return Ok(
                "the server starts by itself from now on: whoever has its boot drive and a disk \
                 can read that disk"
                    .into(),
            );
        }
        vault.forget_start_key().map_err(failed)?;
        // The key may be found on the drive all the same: it opens nothing then.
        let made = vault.make(&passphrase, &recovery.read_key()?);
        made.map_err(failed)?;
        Ok("the server waits for its passphrase at each start from now on".into())
    }

    /// Whether the disks were opened just now, and have to be mounted.
    pub(super) fn opened_now(&self) -> bool {
        self.locking.opened.swap(false, Ordering::SeqCst)
    }

    /// From here on, nothing waits any more.
    pub(super) fn end_waiting(&self) {
        self.locking.waiting.store(false, Ordering::SeqCst);
    }

    /// Whether the disk in `slot` was encrypted, and does not look so any more:
    /// the stick has a copy of its header, which is the one way back to its files.
    pub(super) fn lost_header(&self, slot: usize, path: &Path) -> bool {
        let disk = Disk::of_slot(slot, path);
        !is_open(path) && !crypt::has_header(path) && self.header_copy(&disk).exists()
    }

    /// The encrypted disks that are there, open or not.
    fn encrypted(&self) -> Vec<Disk> {
        let mut disks: Vec<Disk> = self
            .devices()
            .iter()
            .filter(|(slot, _)| self.has_slot(*slot))
            .map(|(slot, path)| Disk::of_slot(*slot, path))
            .collect();
        disks.extend(self.parts_there());
        disks.retain(|d| is_open(&d.path) || crypt::has_header(&d.path));
        disks
    }

    /// Those that are not open.
    fn locked_disks(&self) -> Vec<Disk> {
        let mut disks = self.encrypted();
        disks.retain(|d| !is_open(&d.path));
        disks
    }

    /// The disks whose filesystem can be read, and where that is: encrypted ones
    /// are opened, if the passphrase is known.
    pub(super) fn readable(&self, devices: &[(usize, PathBuf)]) -> Vec<(usize, PathBuf)> {
        let can = |(slot, path): &&(usize, PathBuf)| {
            is_open(path)
                || !crypt::has_header(path)
                || self.open_slot(*slot, path).is_some_and(|r| r.is_ok())
        };
        let found = devices.iter().filter(can);
        found.map(|(slot, path)| (*slot, inner(path))).collect()
    }

    /// Opens the encrypted disk in `slot` with what is known; `None` if nothing
    /// is.
    pub(super) fn open_slot(
        &self,
        slot: usize,
        path: &Path,
    ) -> Option<std::result::Result<(), Refused>> {
        self.open_disk(&Disk::of_slot(slot, path))
    }

    fn open_disk(&self, disk: &Disk) -> Option<std::result::Result<(), Refused>> {
        let keys = self.locking.keys.lock().unwrap().clone()?;
        let (passphrase, recovery) = (keys.passphrase, keys.recovery);
        for secret in [&passphrase, &recovery].into_iter().flatten() {
            match self.open_with(disk, secret) {
                Err(Refused::Wrong) => {}
                Ok(()) => {
                    // The passphrase was changed without this one: a power cut, or
                    // it was away.
                    if let (Some(p), Some(r)) = (&passphrase, &recovery)
                        && secret == r
                    {
                        self.settle(disk, r, p, r);
                    }
                    return Some(Ok(()));
                }
                failed => return Some(failed),
            }
        }
        Some(Err(Refused::Wrong))
    }

    /// Has `disk` opened by these two and nothing else, which `known` opens now;
    /// and its copy on the stick. Whether that was done.
    fn settle(&self, disk: &Disk, known: &Secret, passphrase: &Secret, recovery: &Secret) -> bool {
        let settled = crypt::settle(&disk.path, known, passphrase, recovery)
            .and_then(|()| crypt::copy_header(&disk.path, &self.header_copy(disk)));
        if let Err(e) = &settled {
            eprintln!(
                "paritasd: {}: its keys were not exchanged: {e}",
                disk.called
            );
        }
        settled.is_ok()
    }

    fn open_with(&self, disk: &Disk, secret: &Secret) -> std::result::Result<(), Refused> {
        // What was opened of it before it was pulled out may still be held.
        let mut names = (1..10).map(|n| match n {
            1 => disk.name.clone(),
            n => format!("{}-{n}", disk.name),
        });
        let free = |name: &String| !crypt::mapper_path(name).exists();
        let name = names.find(free).unwrap_or(disk.name.clone());
        // Parity has to know what every block holds: only the others are told.
        crypt::open(&disk.path, &name, secret, disk.slot.is_none())?;
        // One whose copy was lost, with the stick or a folder on it.
        let copy = self.header_copy(disk);
        if !copy.exists() {
            if let Err(e) = crypt::copy_header(&disk.path, &copy) {
                eprintln!("paritasd: {}", no_copy(disk, &e));
            }
        }
        Ok(())
    }

    /// What decrypts what the encrypted disk in `slot` holds.
    pub(super) fn reader_of(&self, slot: usize) -> Done<crate::xts::Xts> {
        let keys = self.locking.keys.lock().unwrap().clone();
        let keys = keys.ok_or("the passphrase has to be given first (Storage › Encryption)")?;
        let devices = self.devices();
        let path = devices.iter().find(|(s, _)| *s == slot);
        let (_, path) = path.ok_or("its disk is not served")?;
        let mut why = Refused::Wrong;
        for secret in [keys.passphrase, keys.recovery].into_iter().flatten() {
            match crypt::reader(path, &secret) {
                Ok(reader) => return Ok(reader),
                Err(e) => why = e,
            }
        }
        Err(why.to_string())
    }

    /// Closes the disk in `slot`, if it is open, whose filesystem is not mounted
    /// any more; and says why if something holds it.
    pub(super) fn let_go(&self, slot: usize, path: &Path) -> Done<()> {
        let name = member_name(Member::Data(slot));
        if is_open(path) {
            crypt::close(&crypt::disk_name(slot)).map_err(|e| format!("{name}: {e}"))?;
        }
        match held_exclusively(path) {
            true => Err(format!("{name} ({}) is held open", path.display())),
            false => Ok(()),
        }
    }

    /// Closes every encrypted disk, before the array stops: why those could not
    /// be that are still open.
    pub(super) fn close_all(&self) -> Vec<String> {
        let mut left = Vec::new();
        for name in crypt::open_parts() {
            if let Err(e) = crypt::close(&name) {
                left.push(format!("{}: {e}", crypt::mapper_path(&name).display()));
            }
        }
        if !left.is_empty() {
            // The array's stay open: after a crash nobody here could open them.
            return left;
        }
        let mut disks = self.devices();
        disks.retain(|(_, path)| is_open(path));
        let closed = disks.iter().map(|(slot, path)| self.let_go(*slot, path));
        left.extend(closed.filter_map(std::result::Result::err));
        left
    }

    /// Before the filesystem of a disk that was away is mounted anew: what is
    /// open may be of what was there before. Only if it can be opened again.
    pub(super) fn close_to_open_anew(&self, slot: usize, path: &Path) {
        if self.locking.keys.lock().unwrap().is_some() && is_open(path) {
            if let Err(e) = crypt::close(&crypt::disk_name(slot)) {
                eprintln!("paritasd: {}: {e}", member_name(Member::Data(slot)));
            }
        }
    }

    /// Whether the disk in `slot` is to be encrypted when it is formatted: all
    /// of an array's disks are, or none.
    pub(super) fn to_encrypt(&self, slot: usize, asked: Option<bool>) -> Done<bool> {
        let its = crate::arrays::slots(&self.whose(slot).array.superblock());
        let known = self.filesystems.lock().unwrap();
        let (mut encrypted, mut plain) = (false, None);
        for (s, f) in known.iter().filter(|(s, _)| **s != slot && its.contains(s)) {
            if f.encrypted {
                encrypted = true;
            } else if f.contents.is_some() || f.unknown {
                plain.get_or_insert(*s);
            }
        }
        let cache = self.cache_config().filter(|c| c.encrypted.is_empty());
        if asked.unwrap_or(encrypted) && cache.is_some() {
            return Err(
                "the cache is not encrypted, and files of this array would wait there: stop using \
                 it, and make it anew once the array is encrypted"
                    .into(),
            );
        }
        match (asked.unwrap_or(encrypted), plain) {
            // Beside both, an array is being encrypted, or that was ended.
            (true, Some(s)) if !encrypted => Err(format!(
                "{} is not encrypted: an array has all of its disks encrypted, or none",
                member_name(Member::Data(s))
            )),
            (false, _) if encrypted => {
                Err("the other disks of its array are encrypted, so this one has to be, too".into())
            }
            (wanted, _) => Ok(wanted),
        }
    }

    /// Makes an encrypted disk of the one in `slot` and opens it. All on it is
    /// lost.
    pub(super) fn encrypt_disk(&self, slot: usize, path: &Path) -> Done<PathBuf> {
        let _turn = self.keys_stay();
        self.can_encrypt()?;
        self.let_go(slot, path)?;
        self.encrypt(&Disk::of_slot(slot, path))
    }

    fn encrypt(&self, disk: &Disk) -> Done<PathBuf> {
        let (passphrase, recovery) = self.both_keys()?;
        let said = |e: Refused| format!("{}: {e}", disk.called);
        crypt::make(&disk.path, &disk.name, &passphrase, &recovery).map_err(said)?;
        // Before there is anything on it that could be lost with the header.
        crypt::copy_header(&disk.path, &self.header_copy(disk)).map_err(|e| no_copy(disk, &e))?;
        self.open_with(disk, &passphrase).map_err(said)?;
        Ok(inner(&disk.path))
    }

    /// The disk in `slot` was erased: nobody needs its keys any more.
    pub(super) fn forget_header(&self, slot: usize) {
        let disk = Disk::of_slot(slot, Path::new(""));
        let _ = std::fs::remove_file(self.header_copy(&disk));
    }

    /// Answers [`Request::Encryption`].
    pub(super) fn encryption(&self) -> EncryptionInfo {
        let known = self.filesystems.lock().unwrap().clone();
        let mut disks = self.encrypted();
        for (slot, path) in self.devices() {
            if self.has_slot(slot) && known.get(&slot).is_some_and(|s| s.encrypted) {
                let there = disks.iter().any(|d| d.slot == Some(slot));
                if !there {
                    disks.push(Disk::of_slot(slot, &path));
                }
            }
        }
        for part in self.parts_there() {
            if !disks.iter().any(|d| d.name == part.name) {
                disks.push(part);
            }
        }
        let disks = disks.into_iter().map(|d| {
            let open = is_open(&d.path);
            let refused = self.locking.refused.lock().unwrap().contains(&d.name);
            let problem = if !open && !crypt::has_header(&d.path) {
                Some(DAMAGED.to_owned())
            } else if refused {
                Some("it does not open with the passphrase".to_owned())
            } else {
                let slot = d.slot.and_then(|slot| known.get(&slot));
                slot.and_then(|s| s.error.clone())
            };
            EncryptedDisk {
                open,
                header_kept: self.header_copy(&d).exists(),
                problem: problem.filter(|_| !open),
                name: d.called,
            }
        });
        let keys = self.locking.keys.lock().unwrap().clone();
        EncryptionInfo {
            set_up: self.vault().is_there(),
            waiting: self.waiting(),
            unlocked: keys.is_some_and(|k| k.passphrase.is_some() && k.recovery.is_some()),
            disks: disks.collect(),
            converting: self.converting_status(),
            starts_alone: self.vault().start_key().is_some(),
        }
    }

    /// Answers [`Request::ActOnEncryption`].
    pub(super) fn act_on_encryption(&self, act: Act) -> Response {
        let done = match act {
            // Not logged, as what is done is.
            Act::Suggest => return Response::Done(crate::words::passphrase()),
            Act::Prepare { passphrase } => match self.prepare(&passphrase) {
                Ok(key) => return Response::RecoveryKey(key),
                Err(why) => Err(why),
            },
            Act::RenewKey { now } => match self.renew_key(&now) {
                Ok(key) => return Response::RecoveryKey(key),
                Err(why) => Err(why),
            },
            Act::SetUp { recovery } => self.set_up(&recovery),
            Act::StartAlone { now, on } => self.start_alone(&now, on),
            Act::Change { now, new } => self.change_passphrase(&now, &new),
            Act::Convert { array, overwrite } => self.start_converting(array.as_deref(), overwrite),
            Act::GoOn => self.go_on_converting(),
            Act::EndConverting => self.stop_converting(),
            Act::Unlock { secret } => self.unlock(&secret),
            Act::RestoreHeader { disk, secret } => self.restore_header(&disk, &secret),
        };
        match done {
            Ok(said) => {
                eprintln!("paritasd: {said}");
                Response::Done(said)
            }
            Err(why) => Response::Error(why),
        }
    }

    /// A new passphrase, for a server that has none: the recovery key for it,
    /// which has to be typed in before either is used.
    fn prepare(&self, passphrase: &Secret) -> Done<String> {
        self.none_yet()?;
        let good = passphrase.check();
        good.map_err(|e| format!("not a good passphrase: {e}"))?;
        let key = Key::new();
        let text = key.text().to_owned();
        *self.locking.prepared.lock().unwrap() = Some((passphrase.clone(), key));
        Ok(text)
    }

    fn none_yet(&self) -> Done<()> {
        match self.arrays_encrypted() || self.vault().is_there() || self.waiting() {
            true => Err("this server has a passphrase already".into()),
            false => Ok(()),
        }
    }

    /// Another recovery key, which has to be typed in before it takes the place
    /// of the old one.
    fn renew_key(&self, now: &Secret) -> Done<String> {
        let _turn = self.locking.turn.lock().unwrap();
        let passphrase = self.proven(now)?;
        let key = Key::new();
        let text = key.text().to_owned();
        *self.locking.prepared.lock().unwrap() = Some((passphrase, key));
        Ok(text)
    }

    /// The passphrase, if `now` is the one in use and every disk is open: what is
    /// done with the keys is done with all of them.
    fn proven(&self, now: &Secret) -> Done<Secret> {
        if self.waiting() || !self.ready.load(Ordering::SeqCst) {
            return Err(self.not_ready());
        }
        if let Some(disk) = self.locked_disks().first() {
            return Err(format!(
                "{} is locked: open it first, or erase it, as its keys are exchanged with the \
                 others'",
                disk.called
            ));
        }
        let keys = self.keys_from(now, &self.encrypted())?;
        keys.passphrase
            .ok_or_else(|| "this takes the passphrase, not the recovery key".into())
    }

    fn set_up(&self, recovery: &Secret) -> Done<String> {
        let _turn = self.locking.turn.lock().unwrap();
        let prepared = self.locking.prepared.lock().unwrap().clone();
        let (passphrase, key) = prepared.ok_or("choose a passphrase first")?;
        if *recovery.read_key()?.text() != *key.text() {
            return Err("this is not the recovery key that was shown: compare them".into());
        }
        let first = self.none_yet().is_ok();
        let said = self.exchange(&passphrase, &passphrase, &key)?;
        *self.locking.prepared.lock().unwrap() = None;
        Ok(match first {
            true => "the server has a passphrase now: disks can be formatted encrypted".into(),
            false => {
                format!("the new recovery key is in use, and the old one opens nothing {said}")
            }
        })
    }

    fn change_passphrase(&self, now: &Secret, new: &Secret) -> Done<String> {
        new.check()
            .map_err(|e| format!("not a good passphrase: {e}"))?;
        let _turn = self.locking.turn.lock().unwrap();
        if self.waiting() || !self.ready.load(Ordering::SeqCst) {
            return Err(self.not_ready());
        }
        let keys = self.keys_from(now, &self.encrypted())?;
        let recovery = keys.recovery.ok_or(
            "the boot drive does not have the recovery key: make another one first \
             (paritas encryption renew-key)",
        )?;
        let known = keys.passphrase.unwrap_or_else(|| recovery.clone());
        let said = self.exchange(&known, new, &recovery.read_key()?)?;
        Ok(format!(
            "the passphrase is changed, and the old one opens nothing {said}"
        ))
    }

    /// Has the stick and every disk, which `known` opens, opened by `passphrase`
    /// and `key` and nothing else. First the stick, in one step: from then on
    /// the new ones are right, and a disk that was not reached is opened with
    /// what it has of them.
    fn exchange(&self, known: &Secret, passphrase: &Secret, key: &Key) -> Done<String> {
        let recovery = Secret::of_key(key);
        let made = self.vault().make(passphrase, key);
        made.map_err(|e| format!("the boot drive did not take it: {e}"))?;
        self.keep_starting_alone(passphrase);
        *self.locking.keys.lock().unwrap() = Some(Keys {
            passphrase: Some(passphrase.clone()),
            recovery: Some(recovery.clone()),
        });
        let disks = self.encrypted();
        let done = several(&disks, at_once(), |disk| {
            self.settle(disk, known, passphrase, &recovery)
        });
        let left: Vec<String> = disks
            .iter()
            .zip(done)
            .filter(|(_, done)| !done)
            .map(|(disk, _)| disk.called.clone())
            .collect();
        Ok(match left.is_empty() {
            true => "any more".into(),
            false => format!(
                "any more, but for {}: change it once more, which reaches those",
                crate::names::list(&left)
            ),
        })
    }

    /// What `given` is, if it opens anything here.
    fn keys_from(&self, given: &Secret, locked: &[Disk]) -> Done<Keys> {
        let vault = self.vault();
        let mut trouble = None;
        for secret in given.as_typed() {
            // What the stick has of it may be older than the disks, or gone.
            let mut recovery = None;
            if vault.is_there() {
                match vault.open(&secret) {
                    Ok(key) => recovery = Some(Secret::of_key(&key)),
                    Err(Refused::Wrong) => {}
                    Err(Refused::Other(why)) => trouble = Some(why),
                }
            }
            let opens = |disk: &Disk| crypt::opens(&disk.path, &secret).is_ok();
            if recovery.is_some() || locked.iter().any(opens) {
                let is_key = recovery.as_ref() == Some(&secret);
                return Ok(Keys {
                    passphrase: (!is_key).then_some(secret),
                    recovery,
                });
            }
        }
        Err(trouble
            .unwrap_or_else(|| "this is neither the passphrase nor the recovery key".to_owned()))
    }

    /// Opens every encrypted disk with the passphrase, or the recovery key.
    fn unlock(&self, given: &Secret) -> Done<String> {
        let _turn = self.locking.turn.lock().unwrap();
        if self.stopping() {
            return Err("the array is stopping".into());
        }
        let locked = self.locked_disks();
        if locked.is_empty() && !self.vault().is_there() {
            return Err("nothing is encrypted on this server".into());
        }
        let keys = self.keys_from(given, &locked)?;
        let held = self.locking.keys.lock().unwrap().clone();
        if let Some(Keys {
            passphrase: Some(p),
            recovery: Some(r),
        }) = held.clone().filter(|_| keys.recovery.is_none())
        {
            // One that was away while the keys were exchanged: it gets the new
            // ones, and the server keeps them.
            for disk in &locked {
                let opens = |secret: &Secret| crypt::opens(&disk.path, secret).is_ok();
                if let Some(old) = given.as_typed().into_iter().find(opens) {
                    self.settle(disk, &old, &p, &r);
                }
            }
        } else {
            *self.locking.keys.lock().unwrap() = Some(keys);
        }
        self.locking.refused.lock().unwrap().clear();
        let opened = several(&locked, at_once(), |disk| {
            self.open_disk(disk).unwrap_or(Err(Refused::Wrong))
        });
        let passphrase = self.locking.keys.lock().unwrap().clone();
        if let Some(passphrase) = passphrase.and_then(|k| k.passphrase) {
            self.keep_starting_alone(&passphrase);
        }
        let why = opened.iter().find_map(|o| o.as_ref().err());
        if let Some(why) = why.filter(|_| opened.iter().all(|o| o.is_err())) {
            // Docker and the rest do not start with no disk at all.
            let mut refused = self.locking.refused.lock().unwrap();
            refused.extend(locked.iter().map(|d| d.name.clone()));
            drop(refused);
            *self.locking.keys.lock().unwrap() = held;
            return Err(format!(
                "this is right, but no disk opens with it: {why}. The boot drive has copies of \
                 their headers (Storage › Encryption)"
            ));
        }
        let waited = self.waiting();
        if waited {
            // Mounted by the thread that does so at a start, once.
            self.locking.opened.store(true, Ordering::SeqCst);
        } else if !locked.is_empty() {
            for disk in &locked {
                if let Some(slot) = disk.slot {
                    // Told in its status if it does not.
                    let _ = self.probe_and_mount(slot, &disk.path);
                }
            }
            self.mount_cache(&mut |_| {});
            self.mount_pools(&mut |_| {});
            self.sync_shares_quietly();
        }
        if locked.is_empty() {
            return Ok("unlocked: disks can be formatted encrypted".into());
        }
        let closed: Vec<String> = locked
            .iter()
            .zip(&opened)
            .filter(|(_, opened)| opened.is_err())
            .map(|(disk, _)| disk.called.clone())
            .collect();
        Ok(match closed.is_empty() {
            true if waited => "unlocked: the shares, Docker and virtual machines start".into(),
            true => "unlocked: everything encrypted is open".into(),
            false => format!(
                "unlocked, but for {}: see Storage › Encryption",
                crate::names::list(&closed)
            ),
        })
    }

    /// Puts the copy of its header back on a disk that is damaged there.
    fn restore_header(&self, called: &str, given: &Secret) -> Done<String> {
        let _turn = self.locking.turn.lock().unwrap();
        let disk = match parse_member(called) {
            Ok(Member::Data(slot)) => Disk::of_slot(slot, &self.free_data_disk(slot)?.0),
            _ => {
                let mut parts = self.parts_there().into_iter();
                let its = parts.find(|d| d.called.eq_ignore_ascii_case(called));
                its.ok_or_else(|| format!("there is no encrypted disk {called}"))?
            }
        };
        let (path, name) = (&disk.path, &disk.called);
        if is_open(path) {
            return Err(format!("{name} is open: its header is in order"));
        }
        let copy = self.header_copy(&disk);
        if !copy.exists() {
            return Err(format!(
                "the boot drive has no copy of the header of {name}"
            ));
        }
        let secrets = given.as_typed();
        if secrets.iter().any(|s| crypt::opens(path, s).is_ok()) {
            return Err(format!("{name} can be opened as it is: unlock it"));
        }
        let secret = secrets.iter().find(|s| crypt::opens(&copy, s).is_ok());
        let secret = secret.ok_or("neither the passphrase nor the recovery key of that copy")?;
        // What is there now may be another disk's, or a filesystem.
        let there = match disk.slot {
            Some(slot) => self.probe(slot, path)?,
            None => crate::fs::probe(path)?,
        };
        if let crate::fs::Contents::Filesystem(t) = there {
            return Err(format!("{name} holds a {t} filesystem: that would be lost"));
        }
        crypt::restore_header(path, &copy, secret).map_err(|e| e.to_string())?;
        self.open_with(&disk, secret)
            .map_err(|e| format!("its header is back, but it does not open: {e}"))?;
        self.locking.refused.lock().unwrap().remove(&disk.name);
        if !self.waiting() {
            match disk.slot {
                Some(slot) => self.back_in_use(slot, path),
                // A pool's is filled anew by who looks after it.
                None => {
                    self.mount_cache(&mut |_| {});
                    self.sync_shares_quietly();
                }
            }
        }
        Ok(format!("the header of {name} is back, and it is open"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_few_at_once_and_all_in_order() {
        let (now, most) = (AtomicUsize::new(0), AtomicUsize::new(0));
        let done = several(&[1, 2, 3, 4, 5], 2, |n| {
            most.fetch_max(now.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
            thread::sleep(Duration::from_millis(20));
            now.fetch_sub(1, Ordering::SeqCst);
            n * 2
        });
        assert_eq!(done, [2, 4, 6, 8, 10]);
        assert!(most.load(Ordering::SeqCst) <= 2);
    }
}

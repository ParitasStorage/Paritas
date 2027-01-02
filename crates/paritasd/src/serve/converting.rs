//! Encrypting an array that has files, one disk after the other (see
//! [`crate::converting`]): a thread of its own has a disk emptied, looks that it
//! is, encrypts it and has it used again, and goes on to the next.

use super::*;
use crate::converting::{
    self, Candidate, Converting, ConvertingStatus, Current, Step, file_in, load, save,
};
use crate::empty::Phase;
use crate::notify::{Level, human_bytes};
use crate::shares::host_path;

type Done<T = ()> = std::result::Result<T, String>;

/// How much is overwritten in one go, and how often it is kept how far it is.
const PIECE: u64 = 16 << 20;
const KEEP_EVERY: Duration = Duration::from_secs(30);

/// What is known of it beyond what is kept.
#[derive(Default)]
pub(super) struct Live {
    /// Held while the kept state is read and changed.
    file: Mutex<()>,
    /// What is waited for.
    waits: Mutex<Option<String>>,
    /// Set while a disk is written to.
    busy: AtomicBool,
}

/// Goes on with what is under way until the array stops.
pub(super) fn run(shared: &Shared<'_>) {
    while !shared.finished.load(Ordering::SeqCst) {
        thread::sleep(Duration::from_millis(500));
        if shared.stopping() || !shared.ready.load(Ordering::SeqCst) {
            continue;
        }
        let Some(now) = shared.conversion().filter(|c| c.problem.is_none()) else {
            continue;
        };
        let Some(one) = shared
            .arrays()
            .into_iter()
            .find(|o| o.array.uuid() == now.array)
        else {
            shared.conversion_waits(Some("its array is not in use".into()));
            continue;
        };
        let waits = shared.conversion_has_to_wait(&one);
        let go = waits.is_none();
        shared.conversion_waits(waits);
        if !go {
            continue;
        }
        shared.converting.busy.store(true, Ordering::SeqCst);
        let done = shared.convert(&now, &one);
        shared.converting.busy.store(false, Ordering::SeqCst);
        if let Err(why) = done {
            shared.conversion_problem(&why);
        }
    }
}

/// What is in the folder `top` of a data disk that would be lost with it: at most
/// a few. What cannot be read counts as lost, too.
fn still_there(top: &Path) -> Done<Vec<String>> {
    /// What belongs to the disk itself, and is made anew or is old.
    fn own(rel: &Path) -> bool {
        let backups = Path::new(crate::stick::BACKUP_DIR);
        [
            Path::new("lost+found"),
            Path::new(crate::files::TRASH_DIR),
            Path::new(crate::snapshots::DIR),
            Path::new(crate::cache::TEMP_DIR),
            backups,
            // Of files that are somewhere else now, each with its own there.
            Path::new(".paritas/checksums"),
            Path::new(".paritas/checksums.new"),
            Path::new(super::sending::CACHE),
        ]
        .contains(&rel)
    }
    let mut found = Vec::new();
    let mut folders = vec![PathBuf::new()];
    while let Some(folder) = folders.pop() {
        let failed = |e: std::io::Error| format!("{}: {e}", top.join(&folder).display());
        for entry in std::fs::read_dir(top.join(&folder)).map_err(failed)? {
            let entry = entry.map_err(failed)?;
            let rel = folder.join(entry.file_name());
            if own(&rel) {
                continue;
            }
            // A link is a file here: what it leads to is somewhere else.
            if entry.file_type().map_err(failed)?.is_dir() {
                folders.push(rel);
                continue;
            }
            found.push(rel.display().to_string());
            if found.len() == 5 {
                return Ok(found);
            }
        }
    }
    Ok(found)
}

impl Shared<'_> {
    fn conversion_file(&self) -> PathBuf {
        file_in(&crate::crypt::folder_beside(&self.shares_file))
    }

    /// What is under way, if anything.
    pub(super) fn conversion(&self) -> Option<Converting> {
        let _one = self.converting.file.lock().unwrap();
        load(&self.conversion_file())
    }

    /// Changes what is kept, unless it was ended meanwhile.
    fn keep_conversion(&self, change: impl FnOnce(&mut Converting)) -> Done<Converting> {
        let _one = self.converting.file.lock().unwrap();
        let file = self.conversion_file();
        let mut now = load(&file).ok_or("it was ended")?;
        change(&mut now);
        save(&file, Some(&now))?;
        Ok(now)
    }

    fn conversion_waits(&self, why: Option<String>) {
        *self.converting.waits.lock().unwrap() = why;
    }

    /// Whether a disk is written to for it: an array that stops waits for that.
    pub(super) fn conversion_busy(&self) -> bool {
        self.converting.busy.load(Ordering::SeqCst)
    }

    /// Whether the array of `slot` is being encrypted.
    pub(super) fn is_converting(&self, slot: usize) -> bool {
        let uuid = self.whose(slot).array.uuid();
        self.conversion().is_some_and(|c| c.array == uuid)
    }

    /// Whether the disk in `slot` is under way, past being emptied.
    pub(super) fn is_being_converted(&self, slot: usize) -> bool {
        let current = self.conversion().and_then(|c| c.current);
        current.is_some_and(|c| c.slot == slot && c.step != Step::Emptying)
    }

    fn conversion_problem(&self, why: &str) {
        eprintln!("paritasd: encrypting the array: {why}");
        if self
            .keep_conversion(|c| c.problem = Some(why.to_owned()))
            .is_ok()
        {
            self.options.notifier.notify(
                Level::Warning,
                "Encrypting the array does not go on",
                format!(
                    "{}. No file is lost by it. See to that, then go on, or end it, on Storage › \
                     Encryption.",
                    capitalise_first(why)
                ),
            );
        }
    }

    /// What has to be over before a disk is taken on.
    fn conversion_has_to_wait(&self, one: &whose::One) -> Option<String> {
        if self.can_encrypt().is_err() {
            return Some("the passphrase has to be given first (Storage › Encryption)".into());
        }
        let sb = one.array.superblock();
        if let Some(m) = sb.members.iter().find(|m| m.state.is_missing()) {
            return Some(format!("{} is missing", one.name_of(m.member)));
        }
        if self.has_operations() {
            return Some("a rebuild is running".into());
        }
        if let Some((slot, _)) = self.fs_check_running() {
            return Some(format!(
                "{} is being checked",
                member_name(Member::Data(slot))
            ));
        }
        None
    }

    fn its_slots(&self, one: &whose::One) -> Vec<usize> {
        let slots = crate::arrays::slots(&one.array.superblock());
        let served = self.devices().into_iter().map(|(s, _)| s);
        served.filter(|s| slots.contains(s)).collect()
    }

    /// Takes the next step.
    fn convert(&self, now: &Converting, one: &whose::One) -> Done {
        let Some(current) = now.current.clone() else {
            return self.next_to_convert(now, one);
        };
        match current.step {
            Step::Emptying => self.empty_to_convert(&current),
            _ => self.encrypt_emptied(now, &current),
        }
    }

    fn next_to_convert(&self, now: &Converting, one: &whose::One) -> Done {
        let slots = self.its_slots(one);
        let states = self.filesystems.lock().unwrap().clone();
        let mounted = self.mounted_disks();
        let mut disks = Vec::new();
        for slot in slots {
            let name = member_name(Member::Data(slot));
            let state = states.get(&slot).cloned().unwrap_or_default();
            let empty = state.contents.is_none() && !state.unknown && state.error.is_none();
            if empty {
                // Without a filesystem: whoever formats it has it encrypted.
                continue;
            }
            let point = mounted.iter().find(|(s, _)| *s == slot);
            let space = point.and_then(|(_, at)| crate::fs::space(at));
            let space = space.ok_or_else(|| format!("{name} is not mounted"))?;
            disks.push(Candidate {
                slot,
                used: space.used,
                free: space.free,
                bytes: space.bytes,
                encrypted: state.encrypted,
            });
        }
        let Some((slot, to)) = converting::next(&disks) else {
            save(&self.conversion_file(), None)?;
            self.options.notifier.notify(
                Level::Info,
                "The array is encrypted",
                match now.overwrite {
                    true => "All its data disks are, and what was on them before is overwritten.",
                    false => {
                        "All its data disks are. What was on them before was not overwritten: parts of \
                         it can still be found on them until new files take its place."
                    }
                },
            );
            return Ok(());
        };
        if let Some(s) = self.emptying().filter(|s| s.accepted()) {
            return Err(format!(
                "{} is emptied, or was: end the encrypting, then that, and begin again",
                s.disk
            ));
        }
        let filesystem = states.get(&slot).and_then(|s| s.mountable.clone());
        let filesystem = filesystem.unwrap_or(crate::fs::DEFAULT_FILESYSTEM.into());
        self.keep_conversion(|c| {
            c.current = Some(Current {
                slot,
                filesystem,
                step: Step::Emptying,
            });
        })?;
        self.plan_to_convert(slot, &to)
    }

    fn plan_to_convert(&self, slot: usize, to: &[usize]) -> Done {
        let name = |s: usize| crate::crypt::disk_name(s);
        let to: Vec<String> = to.iter().map(|s| name(*s)).collect();
        self.empty("plan", Some(&name(slot)), &to, None, None)
            .map(drop)
    }

    /// Has the files of a disk moved to the others, and follows it.
    fn empty_to_convert(&self, current: &Current) -> Done {
        let slot = current.slot;
        let name = member_name(Member::Data(slot));
        let state = self.filesystems.lock().unwrap().get(&slot).cloned();
        if state.is_some_and(|s| s.encrypted) {
            // Someone did it by hand.
            return self.keep_conversion(|c| c.current = None).map(drop);
        }
        let Some(s) = self.emptying().filter(|s| s.slot == slot) else {
            // After a restart before it was begun; or someone ended it.
            return self.plan_to_convert(slot, &[]);
        };
        match s.phase {
            Phase::Planning | Phase::Moving => Ok(()),
            Phase::Planned if s.plan.problems.is_empty() => {
                self.empty("start", None, &[], None, None).map(drop)
            }
            // A share may not use the encrypted ones, or there is no room: all.
            Phase::Planned if !s.to.is_empty() => self.plan_to_convert(slot, &[]),
            Phase::Planned => {
                let why = s.plan.problems.join("; ");
                let _ = self.empty("stop", None, &[], None, None);
                Err(format!("{name} cannot be emptied: {why}"))
            }
            Phase::Left => Err(format!(
                "{} file(s) could not be moved from {name}: {}. Close what uses them",
                s.left_count,
                s.left[..s.left.len().min(3)].join("; ")
            )),
            Phase::Empty => {
                let devices = self.devices();
                let path = devices.iter().find(|(s, _)| *s == slot);
                let (_, path) = path.ok_or_else(|| format!("{name} is not served"))?;
                self.leave_for_good(slot, path, &name)?;
                // Nobody looks at what is on it from here on.
                self.keep_conversion(|c| {
                    if let Some(c) = &mut c.current {
                        c.step = Step::Encrypting;
                    }
                })
                .inspect_err(|_| self.back_in_use(slot, path))?;
                Ok(())
            }
        }
    }

    /// Takes an emptied disk out of the shares, looks once more that nothing is
    /// on it, and unmounts it. Where anything is, it is as it was.
    fn leave_for_good(&self, slot: usize, path: &Path, name: &str) -> Done {
        let point = self.mounted_disks().into_iter().find(|(s, _)| *s == slot);
        let (_, point) = point.ok_or_else(|| format!("{name} is not mounted"))?;
        let top = host_path(&point);
        if let Some(why) = self.guests_on(name, &top).first() {
            return Err(why.clone());
        }
        let _waiting = self.snapshots_wait();
        if !self.leaving.lock().unwrap().insert(slot) {
            return Err(format!("{name} is being taken out, or checked"));
        }
        self.sync_shares_quietly();
        let gone = still_there(&top).and_then(|left| {
            if !left.is_empty() {
                return Err(format!(
                    "{name} still has files: {}. Move them away, or delete them, if nobody needs them",
                    left.join(", ")
                ));
            }
            unmount_busy(&point)?;
            match held_exclusively(path) {
                true => Err(format!("{name} is held open")),
                false => Ok(()),
            }
        });
        if gone.is_err() {
            self.back_in_use(slot, path);
        }
        gone
    }

    /// Encrypts a disk that was found empty, from the step that it is at.
    fn encrypt_emptied(&self, now: &Converting, current: &Current) -> Done {
        let slot = current.slot;
        let name = member_name(Member::Data(slot));
        let devices = self.devices();
        let path = devices.iter().find(|(s, _)| *s == slot);
        let (_, path) = path.ok_or_else(|| format!("{name} is not served"))?;
        // Not in use meanwhile: also after a restart.
        self.leaving.lock().unwrap().insert(slot);
        let step = |step: Step| {
            self.keep_conversion(|c| {
                if let Some(c) = &mut c.current {
                    c.step = step;
                }
            })
            .map(drop)
        };
        match current.step {
            Step::Emptying => Ok(()),
            Step::Encrypting => {
                if !crate::fs::mount_points(&device_name(path)).is_empty() {
                    // Mounted since, after a restart: looked at once more.
                    self.leaving.lock().unwrap().remove(&slot);
                    self.leave_for_good(slot, path, &name)?;
                }
                eprintln!("paritasd: {name} is empty, and encrypted now");
                self.encrypt_disk(slot, path)?;
                step(match now.overwrite {
                    true => Step::Overwriting { at: 0 },
                    false => Step::Formatting,
                })
            }
            Step::Overwriting { at } => {
                let inner = self.opened_to_convert(slot, path, &name)?;
                let dev = BlockDevice::open(&inner, true).map_err(|e| e.to_string())?;
                let (mut at, mut kept) = (at, Instant::now());
                while at < dev.size() {
                    if self.stopping() || self.conversion().is_none() {
                        break;
                    }
                    let piece = PIECE.min(dev.size() - at);
                    dev.zero(at, piece).map_err(|e| format!("{name}: {e}"))?;
                    at += piece;
                    if kept.elapsed() > KEEP_EVERY {
                        // Kept only once it is there.
                        dev.flush().map_err(|e| format!("{name}: {e}"))?;
                        step(Step::Overwriting { at })?;
                        kept = Instant::now();
                    }
                    *self.converting.waits.lock().unwrap() = None;
                }
                dev.flush().map_err(|e| format!("{name}: {e}"))?;
                step(match at < dev.size() {
                    true => Step::Overwriting { at },
                    false => Step::Formatting,
                })
            }
            Step::Formatting => {
                let inner = self.opened_to_convert(slot, path, &name)?;
                // One whose filesystem was made just before a power cut is done.
                let there = crate::fs::probe(&inner)?;
                if !matches!(there, crate::fs::Contents::Filesystem(_)) {
                    crate::fs::make(&inner, &current.filesystem, &crate::crypt::disk_name(slot))?;
                }
                // It takes files again, and the next one is chosen.
                if self.emptying().is_some_and(|s| s.slot == slot) {
                    self.options.emptying.set(None)?;
                }
                self.keep_conversion(|c| c.current = None)?;
                self.back_in_use(slot, path);
                match self.mounted_disks().iter().any(|(s, _)| *s == slot) {
                    true => {
                        eprintln!("paritasd: {name} is encrypted, and in use again");
                        Ok(())
                    }
                    false => Err(format!("{name} is encrypted, but was not mounted")),
                }
            }
        }
    }

    /// What is opened of the disk, which was encrypted for this.
    fn opened_to_convert(&self, slot: usize, path: &Path, name: &str) -> Done<PathBuf> {
        if locking::inner(path) == path {
            match self.open_slot(slot, path) {
                Some(Ok(())) => {}
                Some(Err(e)) => return Err(format!("{name} does not open: {e}")),
                None => return Err("the passphrase is not known".into()),
            }
        }
        Ok(locking::inner(path))
    }

    /// Begins it, for the array called `name`, or the only one that can be.
    pub(super) fn start_converting(&self, name: Option<&str>, overwrite: bool) -> Done<String> {
        if !self.ready.load(Ordering::SeqCst) {
            return Err(self.not_ready());
        }
        self.can_encrypt()?;
        if self.conversion().is_some() {
            return Err("an array is being encrypted already".into());
        }
        let one = self.array_called(name)?;
        let slots = self.its_slots(&one);
        let states = self.filesystems.lock().unwrap().clone();
        let plain = |s: &&usize| {
            let state = states.get(s);
            state.is_some_and(|s| s.mountable.is_some() && !s.encrypted)
        };
        if !slots.iter().any(|s| plain(&s)) {
            return Err("there is no data disk with files in the clear".into());
        }
        if self.cache_config().is_some_and(|c| c.encrypted.is_empty()) {
            return Err(
                "the cache is not encrypted, and files of the array would wait there: have them \
                 moved, stop using it, and make it anew after this"
                    .into(),
            );
        }
        if slots.len() < 2 {
            return Err(
                "its only data disk cannot be emptied, as there is no other: add one first".into(),
            );
        }
        if let Some(s) = self.emptying().filter(|s| s.accepted()) {
            return Err(format!(
                "{} is being emptied, or was: end that first",
                s.disk
            ));
        }
        let new = Converting {
            array: one.array.uuid(),
            overwrite,
            ..Converting::default()
        };
        let _one = self.converting.file.lock().unwrap();
        save(&self.conversion_file(), Some(&new))?;
        Ok(
            "the array is being encrypted, one disk after the other: it can be used meanwhile"
                .into(),
        )
    }

    /// Has it go on after a problem.
    pub(super) fn go_on_converting(&self) -> Done<String> {
        let now = self.conversion().ok_or("no array is being encrypted")?;
        // Files that were in use are tried again.
        if self.emptying().is_some_and(|s| s.phase == Phase::Left) {
            self.empty("start", None, &[], None, None)?;
        }
        if now.problem.is_none() {
            return Err("it is going on".into());
        }
        self.keep_conversion(|c| c.problem = None)?;
        Ok("it goes on".into())
    }

    /// Ends it after the disk that is under way, or before that is written to.
    pub(super) fn stop_converting(&self) -> Done<String> {
        let now = self.conversion().ok_or("no array is being encrypted")?;
        if let Some(c) = &now.current
            && c.step != Step::Emptying
        {
            return Err(format!(
                "{} is being made anew just now, and has to get its filesystem first: end it once \
                 its files are being moved to the next one",
                member_name(Member::Data(c.slot))
            ));
        }
        {
            let _one = self.converting.file.lock().unwrap();
            save(&self.conversion_file(), None)?;
        }
        if let Some(c) = &now.current
            && self.emptying().is_some_and(|s| s.slot == c.slot)
        {
            self.empty("stop", None, &[], None, None)?;
        }
        Ok(
            "it has ended: the disks that are encrypted stay so, and the others are as they were"
                .into(),
        )
    }

    /// It, as shown.
    pub(super) fn converting_status(&self) -> Option<ConvertingStatus> {
        let now = self.conversion()?;
        let all = self.arrays();
        let one = all.iter().find(|o| o.array.uuid() == now.array);
        let states = self.filesystems.lock().unwrap().clone();
        let slots = one.map(|o| self.its_slots(o)).unwrap_or_default();
        let under_way = now.current.as_ref().map(|c| c.slot);
        let mut status = ConvertingStatus {
            array: one.and_then(|o| o.name()),
            disk: under_way.map(|s| member_name(Member::Data(s))),
            problem: now.problem.clone(),
            ..ConvertingStatus::default()
        };
        for slot in slots.into_iter().filter(|s| Some(*s) != under_way) {
            let name = member_name(Member::Data(slot));
            match states.get(&slot) {
                Some(s) if s.encrypted => status.done.push(name),
                Some(s) if s.contents.is_some() => status.left.push(name),
                _ => {}
            }
        }
        let waits = self.converting.waits.lock().unwrap().clone();
        status.doing = match &now.current {
            _ if waits.is_some() => format!("waiting: {}", waits.unwrap_or_default()),
            None => "choosing the next disk".into(),
            Some(c) => match c.step {
                Step::Emptying => {
                    let s = self.emptying().filter(|s| s.slot == c.slot);
                    if let Some(s) = s.as_ref().filter(|s| s.plan.bytes > 0) {
                        status.percent = Some((s.bytes * 100 / s.plan.bytes).min(100) as u8);
                    }
                    match s.and_then(|s| s.waiting) {
                        Some(why) => format!("waiting: {why}"),
                        None => "moving its files to the other disks".into(),
                    }
                }
                Step::Encrypting => "giving it its keys".into(),
                Step::Overwriting { at } => {
                    let size = self
                        .devices()
                        .iter()
                        .find(|(s, _)| *s == c.slot)
                        .map(|(_, p)| BlockDevice::open(p, false).map_or(0, |d| d.size()));
                    let size = size.unwrap_or(0);
                    let far = (at * 100).checked_div(size);
                    status.percent = far.map(|p| p.min(100) as u8);
                    format!("overwriting what was on it: {} done", human_bytes(at))
                }
                Step::Formatting => "making its filesystem".into(),
            },
        };
        Some(status)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_disk_with_anything_on_it_is_not_empty() {
        let top = std::env::temp_dir().join(format!("paritas-still-{}", std::process::id()));
        for folder in [
            "films/old/empty",
            "lost+found",
            crate::stick::BACKUP_DIR,
            crate::snapshots::DIR,
        ] {
            std::fs::create_dir_all(top.join(folder)).unwrap();
        }
        // The disk's own, and folders without a file in them.
        std::fs::write(top.join(crate::stick::BACKUP_DIR).join("stick-1.tar"), "x").unwrap();
        std::fs::write(top.join(crate::snapshots::DIR).join("x"), "x").unwrap();
        std::fs::write(top.join(".paritas/checksums"), "x").unwrap();
        assert_eq!(still_there(&top), Ok(vec![]));
        std::fs::write(top.join("films/old/a"), "").unwrap();
        assert_eq!(still_there(&top), Ok(vec!["films/old/a".to_string()]));
        std::fs::remove_file(top.join("films/old/a")).unwrap();
        // Also one that is in no share, a link, and Docker's old data.
        for file in ["loose", ".paritas/docker"] {
            std::fs::write(top.join(file), "x").unwrap();
            assert_eq!(still_there(&top).unwrap().len(), 1, "{file}");
            std::fs::remove_file(top.join(file)).unwrap();
        }
        std::os::unix::fs::symlink("nowhere", top.join("films/link")).unwrap();
        assert_eq!(still_there(&top).unwrap().len(), 1);
        std::fs::remove_dir_all(&top).unwrap();
        // One that cannot be read is no empty one.
        assert!(still_there(&top).is_err());
    }
}

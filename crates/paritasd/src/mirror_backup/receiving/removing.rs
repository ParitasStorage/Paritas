//! Old versions are removed, although a sending server can only add.
//!
//! Once a month, for a sender whose copies may be removed, a second server is
//! opened that lets it, on a port of its own and with no other login, right
//! after a copy of it has come; it is there for an hour at most. The sender
//! looks whether it is open, and removes what its rule does not keep.
//!
//! Whoever broke into the sender could remove everything then. So the state
//! before is kept for a month: each file has a second name, on the same
//! disk, in a folder no login opens. That takes no room but for what was
//! removed. It holds as restic's server never writes into a file that is there
//! (measured 2026-12-25), and whoever has a login has nothing but that server. Afterwards what is left is looked at, without reading it: if much is
//! gone, or what the repository cannot be opened without has changed, the owner
//! is told, nothing more is removed, and all can be brought back.

use super::*;
use std::time::UNIX_EPOCH;

/// The port it is opened on.
pub const REMOVING_PORT: u16 = PORT + 1;
/// The unit it runs in.
const DOOR: &str = "paritas-mirror-removing.service";
/// Where the states before are kept, beside the copies.
const BEFORE: &str = ".before";
/// From one time to the next: longer than a month, so that there is a month to
/// see what went wrong.
const PERIOD: u64 = 31 * 24 * 3600;
/// How long it is open at most.
const OPEN: u64 = 3600;
/// How long nothing has to happen before it is taken to be over.
const QUIET: u64 = 120;
/// How new a copy has to be for its sender to be there still.
const FRESH: u64 = 15 * 60;

/// The last time it was open for a sender.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Door {
    /// When it was opened, in seconds since 1970.
    pub(super) opened: u64,
    /// Whether it still is.
    pub(super) open: bool,
    /// What was there before.
    before: Seen,
    /// Whether the state before is kept, or a part of it.
    #[serde(default)]
    saved: bool,
    /// Whether it looks as if someone removed what should have stayed.
    #[serde(default)]
    pub(super) alarm: bool,
}

/// What can be seen of a repository without its key.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Seen {
    versions: u64,
    bytes: u64,
    /// The settings and keys, without which nothing opens it.
    marks: String,
}

fn files(folder: &Path) -> impl Iterator<Item = (String, std::fs::Metadata)> + use<> {
    let there = std::fs::read_dir(folder).into_iter().flatten().flatten();
    there.filter_map(|e| Some((e.file_name().into_string().ok()?, e.metadata().ok()?)))
}

/// Whether the sender is at work in the repository at `at`. restic names a lock
/// by its contents, in 64 digits. What rest-server had begun to write as the
/// disk was full, or the power went, stays there under another name, and no
/// `restic unlock` removes it: it would keep the old copies for ever.
fn locked(at: &Path) -> bool {
    let named = |n: &str| n.len() == 64 && n.bytes().all(|b| b.is_ascii_hexdigit());
    files(&at.join("locks")).any(|(name, _)| named(&name))
}

fn modified(path: &Path) -> Option<u64> {
    let at = std::fs::metadata(path).ok()?.modified().ok()?;
    Some(at.duration_since(UNIX_EPOCH).ok()?.as_secs())
}

/// Looks at the repository in the folder `at`, for as long as `on` holds.
fn look(at: &Path, on: &dyn Fn() -> bool) -> Seen {
    let data = files(&at.join("data"));
    let bytes = data
        .take_while(|_| on())
        .filter(|(_, m)| m.is_dir())
        .flat_map(|(name, _)| files(&at.join("data").join(name)))
        .map(|(_, m)| m.len())
        .sum();
    let mut marks: Vec<String> = files(&at.join("keys"))
        .map(|(name, m)| format!("{name} {}", m.len()))
        .collect();
    marks.sort();
    let config = std::fs::read(at.join("config")).unwrap_or_default();
    marks.push(super::super::hex(&super::super::sha256(&config)));
    Seen {
        versions: files(&at.join("snapshots")).count() as u64,
        bytes,
        marks: super::super::hex(&super::super::sha256(marks.join("\n").as_bytes())),
    }
}

/// Why what is there `now` should not have become of `before`, if so.
fn wrong(before: &Seen, now: &Seen) -> Option<String> {
    if now.marks != before.marks {
        return Some("what its copies cannot be opened without was changed or removed".into());
    }
    if now.versions == 0 && before.versions > 0 {
        return Some("all of its versions are gone".into());
    }
    if now.bytes < before.bytes / 2 {
        return Some(format!(
            "more than half of its copies is gone: {} of {} are left",
            crate::notify::human_bytes(now.bytes),
            crate::notify::human_bytes(before.bytes)
        ));
    }
    None
}

/// Gives each file in `from` a second name in `to`, for as long as `on` holds.
fn link_all(from: &Path, to: &Path, on: &dyn Fn() -> bool) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        if !on() {
            return Err(std::io::ErrorKind::Interrupted.into());
        }
        let there = to.join(e.file_name());
        if e.file_type()?.is_dir() {
            link_all(&e.path(), &there, on)?;
        } else {
            std::fs::hard_link(e.path(), there)?;
        }
    }
    Ok(())
}

/// Removes the folder `at`, for as long as `on` holds: of all the work here,
/// this takes longest.
fn remove_all(at: &Path, on: &dyn Fn() -> bool) -> std::io::Result<()> {
    let there = match std::fs::read_dir(at) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        there => there?,
    };
    for e in there {
        let e = e?;
        if !on() {
            return Err(std::io::ErrorKind::Interrupted.into());
        }
        if e.file_type()?.is_dir() {
            remove_all(&e.path(), on)?;
        } else {
            std::fs::remove_file(e.path())?;
        }
    }
    std::fs::remove_dir(at)
}

impl Receiving {
    /// The disks and the cache under the mount root, as this process sees them:
    /// a file has a second name on its own disk only.
    pub fn tops(&self, mount_root: Option<&Path>) -> Vec<PathBuf> {
        let root = mount_root.unwrap_or(Path::new(crate::fs::DEFAULT_MOUNT_ROOT));
        let there = std::fs::read_dir(self.programs.host(root));
        let disk = |name: &str| {
            let number = name.strip_prefix("disk");
            name == "cache" || number.is_some_and(|n| n.parse::<usize>().is_ok())
        };
        let names = there.into_iter().flatten().flatten();
        names
            .filter(|e| e.file_name().to_str().is_some_and(disk))
            .map(|e| e.path())
            .collect()
    }

    /// The folder of the copies on one disk, mounted at `top`.
    fn on_disk(kept: &Kept, top: &Path) -> PathBuf {
        top.join(&kept.settings.share).join(FOLDER)
    }

    /// Whether the second server runs.
    fn open_now(&self) -> bool {
        let args = ["is-active", "--quiet", DOOR];
        self.programs.run("systemctl", &args).is_ok()
    }

    /// Keeps the state of the copies of `name` as it is, on each of the disks
    /// at `tops`, in place of the one kept before.
    fn keep_state(&self, kept: &Kept, name: &str, tops: &[PathBuf]) -> Result<(), String> {
        for top in tops {
            let folder = Receiving::on_disk(kept, top);
            let (from, to) = (folder.join(name), folder.join(BEFORE).join(name));
            remove_all(&to, &|| self.goes_on()).map_err(|e| format!("{}: {e}", to.display()))?;
            if from.is_dir() {
                link_all(&from, &to, &|| self.goes_on())
                    .map_err(|e| format!("{}: {e}", to.display()))?;
            }
        }
        Ok(())
    }

    /// Opens the second server, for who has the `login`; for nobody if it is
    /// empty.
    fn open(&self, kept: &Kept, login: &str, shares: &Path) -> Result<(), String> {
        self.shut();
        self.give("removing-login", login.as_bytes())?;
        let folder = Receiving::folder(&kept.settings, shares);
        let _ = self.programs.run("systemctl", &["reset-failed", DOOR]);
        let mut args = Receiving::unit(DOOR, &folder);
        // Whatever becomes of this server, it does not stay open.
        args.push(format!("--property=RuntimeMaxSec={OPEN}"));
        args.push("--".into());
        args.extend(Receiving::program(&folder, REMOVING_PORT, "removing-login"));
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        self.programs.run("systemd-run", &args).map(drop)
    }

    /// Ends the second server. What was done there is looked at by
    /// [`Receiving::make_room`], if it was open for someone.
    pub(super) fn shut(&self) {
        if self.open_now() {
            let _ = self.programs.run("systemctl", &["stop", DOOR]);
        }
    }

    /// Whether what takes long may go on: not once the shares are to be
    /// unmounted, or something else has to be done first.
    fn goes_on(&self) -> bool {
        use std::sync::atomic::Ordering::SeqCst;
        !self.stopped.load(SeqCst) && self.hurry.load(SeqCst) == 0
    }

    /// Has the work that takes long end early, and holds it off.
    pub(super) fn hold_off(&self) -> std::sync::MutexGuard<'_, ()> {
        use std::sync::atomic::Ordering::SeqCst;
        self.hurry.fetch_add(1, SeqCst);
        let held = self.work.lock().unwrap();
        self.hurry.fetch_sub(1, SeqCst);
        held
    }

    /// Changes what is known of the sender `name`, if it still sends here.
    /// Returns what is kept then.
    fn note(&self, name: &str, change: &dyn Fn(&mut Sender)) -> Option<Kept> {
        let _held = self.error.lock().unwrap();
        let mut kept = self.kept();
        change(kept.senders.iter_mut().find(|s| s.name == name)?);
        if let Err(e) = self.save(&kept) {
            eprintln!("paritasd: Mirror Backup: {e}");
            return None;
        }
        Some(kept)
    }

    /// Lets old versions be removed, if it is time for a sender's; to be called
    /// every few seconds, on a thread of its own, as it can take minutes.
    /// `tops` are the disks, and the cache, as this process sees them. Returns
    /// what the owner has to be told, if anything.
    pub fn make_room(&self, shares: &Path, tops: &[PathBuf], now: u64) -> Option<(String, String)> {
        self.config.as_ref()?;
        let _work = self.work.lock().unwrap();
        let since = std::time::Instant::now();
        let kept = self.kept();
        if !kept.settings.enabled || !self.goes_on() {
            return None;
        }
        let at = |s: &Sender| {
            let folder = Receiving::folder(&kept.settings, shares).join(&s.name);
            self.programs.host(&folder)
        };
        if let Some(sender) = kept.senders.iter().find(|s| s.door.open) {
            let here = at(sender);
            let still = |d: &str| modified(&here.join(d)).is_none_or(|t| now >= t + QUIET);
            let done = || {
                !locked(&here)
                    && still("locks")
                    && still("snapshots")
                    && files(&here.join("snapshots")).count() as u64 != sender.door.before.versions
            };
            let late = now >= sender.door.opened + OPEN || now < sender.door.opened;
            if !late && self.open_now() && !done() {
                return None;
            }
            return self.close(sender, &here, shares);
        }
        // A state that was kept for its month goes, also where nothing is
        // removed any more; not while the owner still has to look at it.
        for s in kept.senders.iter().filter(|s| s.door.saved) {
            if s.door.alarm || now < s.door.opened.saturating_add(PERIOD) {
                continue;
            }
            let states = tops
                .iter()
                .map(|top| Receiving::on_disk(&kept, top).join(BEFORE).join(&s.name));
            for state in states {
                if let Err(e) = remove_all(&state, &|| self.goes_on()) {
                    eprintln!("paritasd: Mirror Backup: {}: {e}", state.display());
                }
                if !self.goes_on() {
                    return None;
                }
            }
            self.note(&s.name, &|s| s.door.saved = false);
        }
        // The disks are looked at last: they may be asleep.
        let ready = |s: &&Sender| {
            let since = s.door.opened.max(s.invited);
            s.removes && !s.door.alarm && now >= since + PERIOD && {
                let here = at(s);
                modified(&here.join("snapshots")).is_some_and(|t| now < t + FRESH) && !locked(&here)
            }
        };
        let sender = kept.senders.iter().find(ready)?;
        if !self.active() {
            return None;
        }
        // Open for nobody yet: so its sender sees that it is worth waiting.
        // With terabytes, the second names take minutes.
        self.note(&sender.name, &|s| s.door.saved = true)?;
        let made = self
            .open(&kept, "", shares)
            .and_then(|()| self.keep_state(&kept, &sender.name, tops));
        let before = look(&at(sender), &|| self.goes_on());
        if !self.goes_on() {
            // Another time: nothing was opened for anyone.
            self.shut();
            return None;
        }
        let opened = now + since.elapsed().as_secs();
        // Noted first, and looked at again: it may have been told to end, or
        // its owner may have thought better of it.
        let _held = self.error.lock().unwrap();
        let mut newer = self.kept();
        let known = newer.settings.enabled;
        let known = newer
            .senders
            .iter_mut()
            .find(|s| known && s.removes && s.login == sender.login);
        let Some(known) = known else {
            self.shut();
            return None;
        };
        known.door = Door {
            opened,
            open: made.is_ok(),
            before,
            saved: true,
            alarm: false,
        };
        let opened = made
            .and_then(|()| self.save(&newer))
            .and_then(|()| self.open(&newer, &sender.login, shares));
        let label = &sender.label;
        if let Err(why) = opened {
            self.shut();
            // Not again at once.
            for s in newer.senders.iter_mut().filter(|s| s.name == sender.name) {
                s.door.open = false;
            }
            let _ = self.save(&newer);
            return Some((
                format!("Old copies of {label} were not removed"),
                format!("{why}. It is tried again in a month."),
            ));
        }
        eprintln!("paritasd: Mirror Backup: {label} may remove old copies now, for an hour");
        None
    }

    /// Closes the second server, and looks at what is left for `sender`, whose
    /// copies are at `here`.
    fn close(&self, sender: &Sender, here: &Path, shares: &Path) -> Option<(String, String)> {
        self.shut();
        let now = look(here, &|| self.goes_on());
        if !self.goes_on() {
            // Looked at once the shares are back: it is still noted as open.
            return None;
        }
        let why = wrong(&sender.door.before, &now);
        let label = &sender.label;
        eprintln!(
            "paritasd: Mirror Backup: {label} had {} versions, and has {}",
            sender.door.before.versions, now.versions
        );
        let kept = self.note(&sender.name, &|s| {
            s.door.open = false;
            s.door.alarm = why.is_some();
        })?;
        // It counts what it has at its start: what was removed is room for it
        // only then.
        if kept.settings.room.is_some() && kept.settings.enabled {
            let _held = self.error.lock().unwrap();
            if self.goes_on()
                && let Err(e) = self.run(&kept, shares)
            {
                eprintln!("paritasd: Mirror Backup: {e}");
            }
        }
        let why = why?;
        Some((
            format!("Copies of {label} were removed: is that right?"),
            format!(
                "It was {label}'s turn to remove old copies, and {why}. If {label} did not mean \
                 that, someone may have broken in there. All is kept as it was before: bring it \
                 back, or say that it is right, on Tools › Mirror Backup. Nothing more is removed \
                 until then."
            ),
        ))
    }

    /// Says whether old copies of `name` may be removed.
    pub fn let_remove(&self, name: &str, removes: bool) -> Result<String, String> {
        self.config.as_ref().ok_or(NOT_MANAGED)?;
        let _held = self.error.lock().unwrap();
        let mut kept = self.kept();
        let sender = kept.senders.iter_mut().find(|s| s.name == name);
        let sender = sender.ok_or("there is no such server")?;
        sender.removes = removes;
        let (label, open) = (sender.label.clone(), sender.door.open);
        self.save(&kept)?;
        if open && !removes {
            self.shut();
        }
        Ok(if removes {
            format!("{label} may remove its old copies, once a month")
        } else {
            format!("all copies of {label} stay")
        })
    }

    /// The owner looked at what was removed: it was right, or all of it is
    /// brought back as it was before.
    pub fn settle(&self, name: &str, bring_back: bool, tops: &[PathBuf]) -> Result<String, String> {
        self.config.as_ref().ok_or(NOT_MANAGED)?;
        let _work = self.hold_off();
        let kept = self.kept();
        let sender = kept.senders.iter().find(|s| s.name == name);
        let sender = sender.ok_or("there is no such server")?;
        if sender.door.open {
            return Err("it is removing old copies now: that ends within the hour".into());
        }
        let label = &sender.label;
        if !bring_back {
            self.note(name, &|s| s.door.alarm = false)
                .ok_or("that could not be noted")?;
            return Ok(format!("noted: what {label} removed was meant to go"));
        }
        let states: Vec<(PathBuf, PathBuf)> = tops
            .iter()
            .map(|top| Receiving::on_disk(&kept, top))
            .map(|f| (f.join(BEFORE).join(name), f.join(name)))
            .collect();
        if !states.iter().any(|(state, _)| state.is_dir()) {
            return Err(format!("no earlier state of the copies of {label} is kept"));
        }
        for (state, here) in &states {
            let said = |e: std::io::Error| format!("{}: {e}", here.display());
            if state.is_dir() {
                // What came since stays too: it is only added to.
                bring(state, here).map_err(said)?;
            }
        }
        // Not again before the owner allows it anew.
        self.note(name, &|s| {
            s.removes = false;
            s.door.alarm = false;
        })
        .ok_or("they are back, but that could not be noted")?;
        Ok(format!(
            "the copies of {label} are as they were before, with what came since. It removes \
             nothing any more until you allow it again"
        ))
    }
}

/// Puts back what is gone from `here`, of the state kept in `state`. What has
/// another content than then is put back too.
fn bring(state: &Path, here: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(here)?;
    for e in std::fs::read_dir(state)? {
        let e = e?;
        let there = here.join(e.file_name());
        if e.file_type()?.is_dir() {
            bring(&e.path(), &there)?;
            continue;
        }
        match std::fs::hard_link(e.path(), &there) {
            Err(why) if why.kind() == std::io::ErrorKind::AlreadyExists => {
                // The names of all but this one are what is in them.
                if e.file_name() == "config" {
                    std::fs::remove_file(&there)?;
                    std::fs::hard_link(e.path(), &there)?;
                }
            }
            done => done?,
        }
    }
    Ok(())
}

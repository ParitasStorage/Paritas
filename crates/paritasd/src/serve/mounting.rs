//! Disks whose filesystem did not mount are tried again, and told of. So are
//! those whose filesystem gave up when their disk went missing, once the disk
//! is back (see [`Array::cut_off`]).

use super::*;
use crate::notify::Level;

/// How long after a disk was found not mounted it is tried again, the first
/// times; then every [`AFTER_THAT`].
const FIRST: [Duration; 4] = [
    Duration::from_secs(20),
    Duration::from_secs(60),
    Duration::from_secs(5 * 60),
    Duration::from_secs(20 * 60),
];
const AFTER_THAT: Duration = Duration::from_secs(60 * 60);

/// Told of once it failed this often again: what goes by itself is no news.
const TOLD_AFTER: usize = 2;

/// A disk that is not mounted: how often it was tried again, and when next.
struct Waiting {
    tries: usize,
    next: Instant,
    told: bool,
}

impl Waiting {
    fn new(now: Instant) -> Waiting {
        Waiting {
            tries: 0,
            next: now + FIRST[0],
            told: false,
        }
    }

    /// It failed again.
    fn failed(&mut self, now: Instant) {
        self.tries += 1;
        self.next = now + FIRST.get(self.tries).copied().unwrap_or(AFTER_THAT);
    }
}

/// Watches the disks until the array stops.
pub(super) fn run(shared: &Shared<'_>) {
    if shared.mount_root.is_none() {
        return;
    }
    let mut waiting: BTreeMap<usize, Waiting> = BTreeMap::new();
    let mut held_up: BTreeMap<usize, Waiting> = BTreeMap::new();
    let mut looked = Instant::now();
    let mut away = 0;
    while !shared.finished.load(Ordering::SeqCst) {
        thread::sleep(Duration::from_millis(300));
        if shared.stop.load(Ordering::SeqCst) {
            continue;
        }
        // The shares do without a disk that went missing for good: once, and
        // not again as it comes back, which brings it into them. At once, as a
        // new file that goes to it still is lost.
        let now = shared.cut_off().len();
        if now > away {
            shared.sync_shares_quietly();
        }
        away = now;
        if looked.elapsed() < Duration::from_secs(2) {
            continue;
        }
        looked = Instant::now();
        shared.mount_what_is_not(&mut waiting, looked);
        shared.mount_anew(&mut held_up, looked);
    }
}

impl Shared<'_> {
    /// The disks with a filesystem that should be mounted, and why they are
    /// not.
    fn not_mounted(&self) -> BTreeMap<usize, String> {
        let formatting = *self.formatting.lock().unwrap();
        let found = self.filesystems.lock().unwrap().clone();
        found
            .into_iter()
            .filter(|(slot, _)| Some(*slot) != formatting && self.has_slot(*slot))
            // Or could not be looked at, which may go by itself too.
            .filter(|(_, state)| {
                state.mountable.is_some() || state.contents.is_none() || state.locked
            })
            .filter_map(|(slot, state)| Some((slot, state.error?)))
            .collect()
    }

    /// Mounts the filesystems anew whose disks went missing with nothing to
    /// stand in for them, and are back. They took nothing more since, and may
    /// miss what their disks were given last.
    fn mount_anew(&self, held_up: &mut BTreeMap<usize, Waiting>, now: Instant) {
        let cut_off = self.cut_off();
        held_up.retain(|slot, _| cut_off.iter().any(|(s, _)| s == slot));
        for slot in cut_off.into_iter().filter(|c| c.1).map(|c| c.0) {
            if held_up.get(&slot).is_some_and(|w| now < w.next)
                || !self.has_slot(slot)
                || *self.formatting.lock().unwrap() == Some(slot)
            {
                continue;
            }
            let name = crate::names::capitalise(&member_name(Member::Data(slot)));
            match self.mount_one_anew(slot) {
                Ok(mounted) => {
                    held_up.remove(&slot);
                    if mounted {
                        eprintln!("paritasd: {name} is back, and mounted anew");
                        self.options.notifier.notify(
                            Level::Info,
                            format!("{name} is in use again"),
                            "Its files are in the shares again. Those that were being written \
                             when it went missing may not be whole.",
                        );
                    }
                }
                Err(why) => {
                    let w = held_up.entry(slot).or_insert_with(|| Waiting::new(now));
                    // Soon again: it waits for a program to end, not for a disk.
                    w.tries += 1;
                    w.next = now + FIRST[0];
                    if w.tries >= TOLD_AFTER && !w.told {
                        w.told = true;
                        self.options.notifier.notify(
                            Level::Warning,
                            format!("{name} is back, but not in use yet"),
                            format!(
                                "Its filesystem stopped when it went missing, and has to be \
                                 mounted anew, but {why}. That is tried again until it works."
                            ),
                        );
                    }
                }
            }
        }
    }

    /// Mounts the filesystem of `slot` anew. Returns whether there is one.
    fn mount_one_anew(&self, slot: usize) -> std::result::Result<bool, String> {
        let devices = self.devices();
        let Some((_, path)) = devices.iter().find(|(s, _)| *s == slot) else {
            return Ok(false);
        };
        let points = crate::fs::mount_points(&device_name(path));
        if points.is_empty() {
            // Not used by anything of ours: what comes is new.
            self.close_to_open_anew(slot, path);
            self.whose(slot).array.reconnect(slot);
            return Ok(false);
        }
        let _waiting = self.snapshots_wait();
        // The shares do without it only if there is a chance.
        for point in &points {
            let users = crate::fs::users_of(point);
            if !users.is_empty() {
                return Err(format!(
                    "{} is in use by {}; close what uses it{}",
                    point.display(),
                    users.join(", "),
                    crate::open_files::open_there(point)
                ));
            }
        }
        if !self.leaving.lock().unwrap().insert(slot) {
            return Err("it is being taken out, or checked".into());
        }
        self.sync_shares_quietly();
        let free = points.iter().try_for_each(|p| unmount_busy(p));
        if free.is_ok() {
            self.close_to_open_anew(slot, path);
            self.whose(slot).array.reconnect(slot);
        }
        self.back_in_use(slot, path);
        free?;
        Ok(self.mounted_disks().iter().any(|(s, _)| *s == slot))
    }

    fn mount_what_is_not(&self, waiting: &mut BTreeMap<usize, Waiting>, now: Instant) {
        let without = self.not_mounted();
        // Mounted since, by a repair or a format, or taken out.
        waiting.retain(|slot, _| without.contains_key(slot));
        for (slot, why) in without {
            let w = waiting.entry(slot).or_insert_with(|| Waiting::new(now));
            let returning = self.whose(slot).array.returning_members();
            if returning.contains(&Member::Data(slot)) {
                // Its disk is being brought up to date: at once after that.
                w.next = now;
                continue;
            }
            if now < w.next {
                continue;
            }
            let devices = self.devices();
            let Some((_, path)) = devices.iter().find(|(s, _)| *s == slot) else {
                continue;
            };
            let name = crate::names::capitalise(&member_name(Member::Data(slot)));
            match self.probe_and_mount(slot, path) {
                Ok(_) => {
                    let told = w.told;
                    waiting.remove(&slot);
                    self.sync_shares_quietly();
                    eprintln!("paritasd: {name} is mounted now, which it was not ({why})");
                    if told {
                        self.options.notifier.notify(
                            Level::Info,
                            format!("{name} is mounted again"),
                            "Its files are in the shares again.",
                        );
                    }
                }
                Err(e) => {
                    w.failed(now);
                    if w.tries >= TOLD_AFTER && !w.told {
                        w.told = true;
                        self.options.notifier.notify(
                            Level::Alert,
                            format!("{name} is not mounted"),
                            format!(
                                "Its files are not in the shares: {e}. It is tried again every \
                                 hour. The disk's page, under Storage › Array, can check its \
                                 filesystem, and repair it."
                            ),
                        );
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tried_again_ever_less_often() {
        let start = Instant::now();
        let mut w = Waiting::new(start);
        let mut after = Vec::new();
        for _ in 0..6 {
            let now = w.next;
            after.push(now.duration_since(start).as_secs());
            w.failed(now);
        }
        assert_eq!(after, [20, 80, 380, 1580, 5180, 8780]);
        assert_eq!(w.tries, 6);
    }
}

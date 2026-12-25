//! Disks whose filesystem did not mount are tried again, and told of.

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
    let mut looked = Instant::now();
    while !shared.finished.load(Ordering::SeqCst) {
        thread::sleep(Duration::from_millis(300));
        if looked.elapsed() < Duration::from_secs(2) || shared.stop.load(Ordering::SeqCst) {
            continue;
        }
        looked = Instant::now();
        shared.mount_what_is_not(&mut waiting, looked);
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
            .filter(|(_, state)| state.mountable.is_some())
            .filter_map(|(slot, state)| Some((slot, state.error?)))
            .collect()
    }

    fn mount_what_is_not(&self, waiting: &mut BTreeMap<usize, Waiting>, now: Instant) {
        let without = self.not_mounted();
        // Mounted since, by a repair or a format, or taken out.
        waiting.retain(|slot, _| without.contains_key(slot));
        for (slot, why) in without {
            let w = waiting.entry(slot).or_insert_with(|| Waiting::new(now));
            if now < w.next {
                continue;
            }
            let Some((_, path)) = self.devices.iter().find(|(s, _)| *s == slot) else {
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

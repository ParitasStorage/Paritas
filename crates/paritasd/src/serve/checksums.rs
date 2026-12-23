//! Comparing the files on the data disks with their checksums while the array
//! is served (see [`crate::sums`]): one disk at a time, giving way to all
//! else.

use super::*;
use crate::sums::Go;

/// While others use the disk, a piece is followed by a pause this many times
/// as long as it took to read, as for a parity check.
const BUSY_FACTOR: u32 = 4;
/// How often it is looked at whether others use the disk, how much they have
/// to have read or written since (more than the system reads ahead for this
/// job), and how long they count as busy after.
const LOOK_EVERY: Duration = Duration::from_secs(2);
const OTHERS: u64 = 8 << 20;
const BUSY_FOR: Duration = Duration::from_secs(6);

/// Compares as asked and as scheduled, until the array stops.
pub(super) fn run(shared: &Shared<'_>) {
    let sums = &shared.options.sums;
    while !shared.finished.load(Ordering::SeqCst) {
        thread::sleep(Duration::from_secs(1));
        if !shared.ready.load(Ordering::SeqCst) || shared.stopping() {
            continue;
        }
        sums.begin_if_due();
        if !sums.wanted() {
            continue;
        }
        if let Some(why) = shared.sums_wait() {
            sums.waiting(Some(why));
            continue;
        }
        // A missing disk's files are made from parity: nothing to compare.
        let here: Vec<usize> = shared
            .array
            .data_slots()
            .iter()
            .filter(|i| i.present)
            .map(|i| i.slot)
            .collect();
        let disks: Vec<(usize, PathBuf)> = shared
            .mounted_disks()
            .into_iter()
            .filter(|(slot, _)| here.contains(slot))
            .collect();
        #[cfg(target_os = "linux")]
        sums.set_total(
            disks
                .iter()
                .filter_map(|(_, at)| crate::fs::space(at))
                .map(|s| s.used)
                .sum(),
        );
        match sums.next(&disks) {
            Some((slot, at)) => {
                shared.sums_busy.store(true, Ordering::SeqCst);
                shared.compare_disk(slot, &at);
                shared.sums_busy.store(false, Ordering::SeqCst);
            }
            None if sums.wanted() => {
                if let Some(ended) = sums.end() {
                    // Damage was told at once; this only that all is done.
                    let c = ended.counts;
                    shared.options.notifier.notify(
                        crate::notify::Level::Info,
                        "The files were compared with their checksums",
                        format!(
                            "{} were as they were, {} are new or were changed, and {} are \
                             damaged.{}",
                            c.same,
                            c.new,
                            ended.damaged,
                            if c.skipped > 0 {
                                format!(" {} in use were left for the next time.", c.skipped)
                            } else {
                                String::new()
                            }
                        ),
                    );
                }
            }
            None => {}
        }
    }
}

impl Shared<'_> {
    /// Whether the array is asked to stop.
    pub(super) fn stopping(&self) -> bool {
        self.stop.load(Ordering::Relaxed) || self.exit.load(Ordering::Relaxed)
    }

    /// What the comparing gives way to now.
    fn sums_wait(&self) -> Option<String> {
        if self.array.has_operations() || self.array.catching_up().is_some() {
            return Some("a rebuild or fold is running".into());
        }
        let checks = self.options.checks.book().running;
        if checks.is_some_and(|r| !r.paused) {
            return Some("a parity check is running".into());
        }
        if self.options.mover.is_running() {
            return Some("the cache's mover is running".into());
        }
        self.emptying()
            .is_some_and(|s| s.phase == crate::empty::Phase::Moving)
            .then(|| "a disk is being emptied".into())
    }

    fn compare_disk(&self, slot: usize, at: &Path) {
        let sums = &self.options.sums;
        let name = member_name(Member::Data(slot));
        let device = self
            .devices
            .iter()
            .find(|(s, _)| *s == slot)
            .map(|(_, path)| device_name(path))
            .unwrap_or_default();
        let known: Vec<String> = sums.info().damaged.into_iter().map(|d| d.path).collect();
        let mut others = Others::new(&device);
        let mut last = Instant::now();
        let mut hold = |read: u64| {
            loop {
                if self.stopping() || self.finished.load(Ordering::SeqCst) || !sums.wanted() {
                    return Go::Stop;
                }
                let Some(why) = self.sums_wait() else {
                    break;
                };
                sums.waiting(Some(why));
                thread::sleep(Duration::from_secs(1));
                last = Instant::now();
            }
            if others.busy(read) {
                let pause = last.elapsed() * BUSY_FACTOR;
                thread::sleep(pause.clamp(Duration::from_millis(20), Duration::from_secs(2)));
            }
            last = Instant::now();
            Go::On
        };
        match sums.go_over(slot, &crate::shares::host_path(at), at, &mut hold) {
            Ok((found, _)) => {
                // What was found before was told then.
                let new: Vec<_> = found
                    .into_iter()
                    .filter(|d| !known.contains(&d.path))
                    .collect();
                if !new.is_empty() {
                    let (title, body) = crate::sums::told(&name, &new);
                    self.options
                        .notifier
                        .notify(crate::notify::Level::Alert, title, body);
                }
            }
            Err(e) => {
                sums.leave_out(slot);
                self.options.notifier.notify(
                    crate::notify::Level::Warning,
                    format!("The files on {name} could not be compared"),
                    format!("{e}. The other disks go on."),
                );
            }
        }
    }
}

/// Tells whether others read or write a disk: by what went through its
/// device, less what this job read.
struct Others {
    stat: PathBuf,
    last: Option<(Instant, u64, u64)>,
    until: Option<Instant>,
}

impl Others {
    fn new(device: &str) -> Others {
        Others {
            stat: Path::new("/sys/block").join(device).join("stat"),
            last: None,
            until: None,
        }
    }

    /// Whether they do, this job having read `ours` bytes in all.
    fn busy(&mut self, ours: u64) -> bool {
        let now = Instant::now();
        if self.last.is_none_or(|(at, ..)| now - at >= LOOK_EVERY) {
            let all = std::fs::read_to_string(&self.stat)
                .ok()
                .and_then(|t| through(&t))
                .unwrap_or(0);
            if let Some((_, was, had)) = self.last {
                if all.saturating_sub(was) > ours.saturating_sub(had) + OTHERS {
                    self.until = Some(now + BUSY_FOR);
                }
            }
            self.last = Some((now, all, ours));
        }
        self.until.is_some_and(|t| now < t)
    }
}

/// The bytes read and written, by a block device's `stat`.
fn through(stat: &str) -> Option<u64> {
    let n: Vec<u64> = stat
        .split_whitespace()
        .map(|w| w.parse().unwrap_or(0))
        .collect();
    Some((n.get(2)? + n.get(6)?) * 512)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn others_are_told_from_this_job() {
        assert_eq!(through("5 0 100 9 7 0 20 3 0 1 2"), Some(120 * 512));
        assert_eq!(through("5 0"), None);
        let file = std::env::temp_dir().join(format!("paritas-stat-{}", std::process::id()));
        let through = |bytes: u64| {
            std::fs::write(&file, format!("1 0 {} 0 0 0 0 0", bytes / 512)).unwrap();
        };
        let mut o = Others::new("none");
        o.stat = file.clone();
        let later = |o: &mut Others| {
            let (_, a, b) = o.last.unwrap();
            o.last = Some((Instant::now() - LOOK_EVERY, a, b));
        };
        through(0);
        assert!(!o.busy(0));
        // All of it is this job's, and what is read ahead for it.
        through((100 << 20) + (4 << 20));
        later(&mut o);
        assert!(!o.busy(100 << 20));
        through(200 << 20);
        later(&mut o);
        assert!(o.busy(120 << 20));
        let _ = std::fs::remove_file(&file);
    }
}

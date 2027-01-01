//! The shares' recycle bins (see [`crate::exports::BIN`]) while the array is
//! served: cleared of what was deleted long enough ago, once a day.

use super::*;

/// A disk that is spun down is not woken for it, unless it was left out for
/// this many days.
const AT_LEAST_EVERY: i64 = 7;

/// How long after the start it is looked first.
const FIRST: Duration = Duration::from_secs(10 * 60);

pub(super) fn run(shared: &Shared<'_>) {
    let started = Instant::now();
    // The day each place was last cleared.
    let mut done: BTreeMap<String, i64> = BTreeMap::new();
    while !shared.finished.load(Ordering::SeqCst) {
        thread::sleep(Duration::from_secs(1));
        if started.elapsed() < FIRST || shared.stopping() {
            continue;
        }
        let today = crate::notify::now() as i64 / 86_400;
        for (place, at) in shared.places() {
            let last = done.get(&place).copied();
            if last == Some(today) {
                continue;
            }
            let asleep = shared.options.spin_down.state(&place).down_since.is_some();
            let recent = last.unwrap_or(today - 1) + AT_LEAST_EVERY > today;
            if asleep && recent {
                done.entry(place).or_insert(today - 1);
                continue;
            }
            shared.clear_old(&at);
            done.insert(place, today);
        }
    }
}

impl Shared<'_> {
    /// The cache and the data disks that are mounted, by name.
    fn places(&self) -> Vec<(String, PathBuf)> {
        self.cache_point()
            .map(|c| ("cache".to_string(), c))
            .into_iter()
            .chain(
                self.mounted_disks()
                    .into_iter()
                    .map(|(slot, at)| (member_name(Member::Data(slot)), at)),
            )
            .chain(self.mounted_pools().into_iter().map(|(p, at)| (p.name, at)))
            .collect()
    }

    /// Clears the bins on the disk mounted at `at` of what is too old.
    fn clear_old(&self, at: &Path) {
        let now = crate::notify::now() as i64;
        for (config, _) in self.share_configs().unwrap_or_default() {
            if !config.smb.recycles() {
                continue;
            }
            let before = now - i64::from(config.smb.recycle_days) * 86_400;
            self.clear(&config.name, at, Some(before));
        }
    }

    fn clear(&self, share: &str, at: &Path, before: Option<i64>) -> (u64, u64) {
        let go = || !self.stopping() && !self.finished.load(Ordering::SeqCst);
        let folder = crate::shares::host_path(&at.join(share));
        if !folder.is_dir() {
            return (0, 0);
        }
        self.walking.fetch_add(1, Ordering::SeqCst);
        let gone = crate::files::clear_bin(&folder, before, &go);
        self.walking.fetch_sub(1, Ordering::SeqCst);
        gone.unwrap_or_else(|e| {
            eprintln!(
                "paritasd: the recycle bin of share {share} at {}: {e}",
                at.display()
            );
            (0, 0)
        })
    }

    /// Empties the recycle bin of `share`.
    pub(super) fn empty_bin(&self, share: &str) -> std::result::Result<String, String> {
        if !self.share_configs()?.iter().any(|(c, _)| c.name == share) {
            return Err(format!("there is no share {share}"));
        }
        let (mut files, mut bytes) = (0, 0);
        for (_, at) in self.places() {
            let (f, b) = self.clear(share, &at, None);
            files += f;
            bytes += b;
        }
        Ok(format!(
            "the recycle bin of {share} is empty: {files} file(s), {} given back",
            crate::notify::human_bytes(bytes)
        ))
    }
}

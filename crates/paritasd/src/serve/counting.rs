//! Counting what the shares hold while the array is served (see
//! [`crate::sizes`]).

use super::*;
use crate::sizes::{Held, Size, count};

/// Counts the shares asked for, one after another, until the array stops.
pub(super) fn run(shared: &Shared<'_>) {
    crate::sizes::give_way();
    let sizes = &shared.sizes;
    while !shared.finished.load(Ordering::SeqCst) {
        if shared.stopping() {
            sizes.give_up();
        }
        let Some(share) = sizes.next() else {
            thread::sleep(Duration::from_millis(300));
            continue;
        };
        shared.walking.fetch_add(1, Ordering::SeqCst);
        let size = shared.count_share(&share);
        shared.walking.fetch_sub(1, Ordering::SeqCst);
        sizes.end(&share, size);
    }
}

impl Shared<'_> {
    /// Has the size of `shares` counted, of every share if none is named.
    pub(super) fn measure_shares(
        &self,
        shares: Vec<String>,
    ) -> std::result::Result<String, String> {
        let all: Vec<String> = self
            .share_configs()?
            .into_iter()
            .map(|(c, _)| c.name)
            .collect();
        if let Some(unknown) = shares.iter().find(|s| !all.contains(s)) {
            return Err(format!("there is no share {unknown}"));
        }
        let shares = if shares.is_empty() { all } else { shares };
        if shares.is_empty() {
            return Err("there are no shares yet".into());
        }
        let said = match &shares[..] {
            [one] => format!("counting what share {one} holds"),
            more => format!("counting what {} shares hold", more.len()),
        };
        self.sizes.ask(shares);
        Ok(said)
    }

    fn count_share(&self, share: &str) -> Option<Size> {
        let go = || !self.stopping() && !self.finished.load(Ordering::SeqCst);
        let mut size = Size::default();
        let places = self
            .cache_point()
            .map(|c| ("cache".to_string(), c))
            .into_iter()
            .chain(
                self.mounted_disks()
                    .into_iter()
                    .map(|(slot, at)| (member_name(Member::Data(slot)), at)),
            )
            .chain(self.mounted_pools().into_iter().map(|(p, at)| (p.name, at)));
        for (place, at) in places {
            let folder = crate::shares::host_path(&at.join(share));
            if !folder.is_dir() {
                continue;
            }
            let (files, bytes, unread) = count(&folder, &go)?;
            size.unread += unread;
            size.held.push(Held {
                place,
                files,
                bytes,
            });
        }
        size.at = crate::notify::now();
        Some(size)
    }
}

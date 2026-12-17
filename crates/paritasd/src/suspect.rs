//! Data rebuilt from parity in doubt: kept, so that it is not rebuilt in
//! silence.
//!
//! After a crash while a data disk was missing, parity is in doubt where a
//! write may have been under way ([`Array::parity_in_doubt`]). A disk
//! rebuilt meanwhile (a replacement for the missing one) gets its data
//! there from that parity, so it may be wrong, and nothing can tell later:
//! a parity check finds data and parity agreeing. So the places are kept
//! here, per member, from the start of the rebuild until someone has
//! looked at the files there and says so ([`Suspects::forget`]): shown in
//! the status, and by `paritas lost` with the files using them.
//!
//! [`Array::parity_in_doubt`]: crate::runtime::Array::parity_in_doubt

use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Mutex;

/// A member's data that may be wrong.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Suspect {
    /// The member, such as `disk 2`.
    pub member: String,
    /// Byte ranges of its data region, ends excluded.
    pub ranges: Vec<[u64; 2]>,
    /// When it was rebuilt from them, in seconds since 1970.
    pub since: u64,
}

/// The places kept, in the state folder.
#[derive(Debug, Default)]
pub struct Suspects {
    file: Option<PathBuf>,
    list: Mutex<Vec<Suspect>>,
}

impl Suspects {
    /// Those kept in `file` (none kept if `None`, as in tests).
    pub fn new(file: Option<PathBuf>) -> Suspects {
        let list = file
            .as_deref()
            .and_then(crate::record::load)
            .unwrap_or_default();
        Suspects {
            file,
            list: Mutex::new(list),
        }
    }

    /// Those kept.
    pub fn list(&self) -> Vec<Suspect> {
        self.list.lock().unwrap().clone()
    }

    /// The ranges kept for `member`.
    pub fn of(&self, member: &str) -> Vec<[u64; 2]> {
        self.list
            .lock()
            .unwrap()
            .iter()
            .filter(|s| s.member == member)
            .flat_map(|s| s.ranges.iter().copied())
            .collect()
    }

    /// Keeps `ranges` of `member`, rebuilt now from parity in doubt.
    pub fn add(&self, member: &str, ranges: Vec<[u64; 2]>, now: u64) {
        if ranges.is_empty() {
            return;
        }
        let mut list = self.list.lock().unwrap();
        list.push(Suspect {
            member: member.to_string(),
            ranges,
            since: now,
        });
        self.save(&list);
    }

    /// Forgets `member`'s, once looked at: whether there were any.
    pub fn forget(&self, member: &str) -> bool {
        let mut list = self.list.lock().unwrap();
        let before = list.len();
        list.retain(|s| s.member != member);
        let any = list.len() != before;
        if any {
            self.save(&list);
        }
        any
    }

    fn save(&self, list: &[Suspect]) {
        let Some(file) = &self.file else {
            return;
        };
        let text = serde_json::to_vec_pretty(list).expect("serialises");
        if let Err(e) = crate::record::save(file, &text) {
            eprintln!("paritasd: {}: {e}", file.display());
        }
    }
}

/// The parts of `ranges` (record units' byte ranges) below `bytes`, a data
/// region's size, with neighbours joined.
pub fn within(ranges: &[[u64; 2]], bytes: u64) -> Vec<[u64; 2]> {
    let mut out: Vec<[u64; 2]> = Vec::new();
    let mut sorted = ranges.to_vec();
    sorted.sort_unstable();
    for [a, b] in sorted {
        let b = b.min(bytes);
        if a >= b {
            continue;
        }
        match out.last_mut() {
            Some(last) if last[1] >= a => last[1] = last[1].max(b),
            _ => out.push([a, b]),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kept_until_forgotten() {
        let dir = std::env::temp_dir().join(format!("paritas-suspect-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("suspect.json");
        let s = Suspects::new(Some(file.clone()));
        s.add("disk 2", vec![[0, 4096]], 10);
        s.add("disk 2", vec![], 11);
        s.add("disk 3", vec![[8192, 12288]], 12);
        let again = Suspects::new(Some(file.clone()));
        assert_eq!(again.of("disk 2"), [[0, 4096]]);
        assert_eq!(again.list().len(), 2);
        assert!(again.forget("disk 2"));
        assert!(!again.forget("disk 2"));
        assert_eq!(
            Suspects::new(Some(file)).of("disk 2"),
            Vec::<[u64; 2]>::new()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn clipped_and_joined() {
        assert_eq!(
            within(&[[8, 12], [0, 4], [4, 8], [20, 30], [40, 50]], 25),
            [[0, 12], [20, 25]]
        );
    }
}

//! Telling the administrator of a new release: the release list is read
//! once a day, a newer version is notified once and marked on the page.
//!
//! Only the list is asked for, as the update page does when it is opened:
//! nothing about the server is sent. It can be turned off, and development
//! versions are told of only when they are asked for (both in
//! [`crate::prefs`]), or where one is running and no finished version is newer.

use crate::update::{Release, compare_versions, is_beta};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Mutex;

/// How often the list is read, and how soon again when that failed.
const EVERY: u64 = 24 * 3600;
const AGAIN: u64 = 6 * 3600;

/// What was found, kept so that a restart neither asks nor tells again.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Found {
    /// When the list was last read, in seconds since 1970.
    #[serde(default)]
    read: u64,
    /// When reading it was last tried.
    #[serde(default)]
    tried: u64,
    /// The newest finished version published.
    #[serde(default)]
    newest: Option<String>,
    /// The newest one, development versions included.
    #[serde(default)]
    newest_development: Option<String>,
    /// The version last told of.
    #[serde(default)]
    told: Option<String>,
}

/// What is known of new releases.
#[derive(Debug, Default)]
pub struct Announcer {
    file: Option<PathBuf>,
    found: Mutex<Found>,
}

impl Announcer {
    /// Known releases kept in `file` (`None`: nowhere).
    pub fn new(file: Option<PathBuf>) -> Announcer {
        let found = file
            .as_deref()
            .and_then(crate::record::load)
            .unwrap_or_default();
        Announcer {
            file,
            found: Mutex::new(found),
        }
    }

    /// The version to offer in place of `running`, as far as is known.
    pub fn newer(&self, running: &str, development: bool) -> Option<String> {
        let f = self.found.lock().unwrap();
        let newer = |v: &Option<String>| v.clone().filter(|n| compare_versions(n, running).is_gt());
        if development {
            return newer(&f.newest_development);
        }
        let next_beta = || newer(&f.newest_development).filter(|_| is_beta(running));
        newer(&f.newest).or_else(next_beta)
    }

    /// Whether the list should be read, `now`.
    pub fn due(&self, now: u64) -> bool {
        let f = self.found.lock().unwrap();
        // A clock set back would otherwise put it off.
        let since = |t: u64| {
            if t > now { u64::MAX } else { now - t }
        };
        since(f.read) >= EVERY && since(f.tried) >= AGAIN
    }

    /// Notes that the list could not be read.
    pub fn failed(&self, now: u64) {
        self.change(|f| f.tried = now);
    }

    /// Notes the list as read `now`.
    pub fn read(&self, releases: &[Release], now: u64) {
        let newest = |development: bool| {
            releases
                .iter()
                .filter(|r| r.zip_url.is_some() && (development || !r.prerelease))
                .max_by(|a, b| compare_versions(&a.version, &b.version))
                .map(|r| r.version.clone())
        };
        self.change(|f| {
            f.read = now;
            f.tried = now;
            f.newest = newest(false);
            f.newest_development = newest(true);
        });
    }

    /// The version to tell of, once: newer than the one `running` and the
    /// one `installed` to start next.
    pub fn to_tell(
        &self,
        running: &str,
        installed: Option<&str>,
        development: bool,
    ) -> Option<String> {
        let version = self.newer(running, development)?;
        if installed.is_some_and(|i| compare_versions(&version, i).is_le()) {
            return None;
        }
        if self.found.lock().unwrap().told.as_ref() == Some(&version) {
            return None;
        }
        self.change(|f| f.told = Some(version.clone()));
        Some(version)
    }

    fn change(&self, change: impl FnOnce(&mut Found)) {
        let mut f = self.found.lock().unwrap();
        change(&mut f);
        if let Some(file) = &self.file {
            let text = serde_json::to_vec_pretty(&*f).expect("serialises");
            if let Err(e) = crate::record::save(file, &text) {
                eprintln!("paritasd: {}: {e}", file.display());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release(version: &str, prerelease: bool, zip: bool) -> Release {
        Release {
            version: version.into(),
            prerelease,
            zip_url: zip.then(|| "https://example.com/z".into()),
            ..Release::default()
        }
    }

    #[test]
    fn told_once_and_kept() {
        let file = std::env::temp_dir().join(format!("paritas-announce-{}", std::process::id()));
        let _ = std::fs::remove_file(&file);
        let a = Announcer::new(Some(file.clone()));
        assert!(a.due(100_000));
        assert_eq!(a.newer("0.1.0", true), None);
        let list = [
            release("0.3.0-rc.1", true, true),
            release("0.2.0", false, true),
            release("0.2.1", false, false),
            release("0.1.0", false, true),
        ];
        a.read(&list, 100_000);
        assert!(!a.due(100_000 + EVERY - 1));
        assert!(a.due(100_000 + EVERY));
        assert!(a.due(5), "the clock was set back");
        // Development versions, and one without a zip, are not offered.
        assert_eq!(a.newer("0.1.0", false).as_deref(), Some("0.2.0"));
        assert_eq!(a.newer("0.1.0", true).as_deref(), Some("0.3.0-rc.1"));
        // But where a beta runs, as all are before 1.0.0, so is the next one.
        assert_eq!(a.newer("0.2.0", false).as_deref(), Some("0.3.0-rc.1"));
        assert_eq!(a.newer("0.3.0-rc.1", false), None);
        let later = Announcer::new(None);
        let list = [
            release("1.1.0-rc.2", true, true),
            release("1.0.0", false, true),
        ];
        later.read(&list, 100_000);
        assert_eq!(later.newer("1.0.0", false), None);
        assert_eq!(
            later.newer("1.1.0-rc.1", false).as_deref(),
            Some("1.1.0-rc.2")
        );
        assert_eq!(later.newer("0.9.10", false).as_deref(), Some("1.0.0"));
        assert_eq!(a.to_tell("0.1.0", Some("0.2.0"), false), None, "installed");
        assert_eq!(a.to_tell("0.1.0", None, false).as_deref(), Some("0.2.0"));
        assert_eq!(a.to_tell("0.1.0", None, false), None, "told");
        // Kept over a restart.
        let a = Announcer::new(Some(file.clone()));
        assert_eq!(a.to_tell("0.1.0", None, false), None);
        assert!(!a.due(100_001));
        a.failed(100_000 + EVERY);
        assert!(!a.due(100_000 + EVERY + AGAIN - 1));
        assert!(a.due(100_000 + EVERY + AGAIN));
        std::fs::remove_file(&file).unwrap();
    }
}

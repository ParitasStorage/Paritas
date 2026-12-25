//! The web page's preferences that belong to the server rather than to one
//! browser, so they hold on every computer: which parts of the Dashboard's
//! *Getting started* list were skipped, and whether it is hidden; which
//! view of the disks the Dashboard shows, and the chassis it draws; and how
//! the array starts with the server.

use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Mutex;

/// Steps of *Getting started* that may be skipped (the others cannot be:
/// without an array there is nothing to serve).
pub const OPTIONAL_STEPS: [&str; 2] = ["share", "notifications"];

/// The preferences.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebPrefs {
    /// Minutes without a request after which a login ends (an open page
    /// asks every few seconds, so this counts from when it was closed); 0
    /// for never, which also lifts the limit of [`LOGIN_HOURS`] hours.
    #[serde(default = "default_logout_after")]
    pub logout_after_minutes: u32,
    /// Look for new releases every day, and tell of them.
    #[serde(default = "yes")]
    pub announce_releases: bool,
    /// Development versions are listed, and told of, too.
    #[serde(default)]
    pub development_releases: bool,
    /// Temperatures are shown, and told of, in Fahrenheit.
    #[serde(default)]
    pub fahrenheit: bool,
    /// The Console, and shells in containers, cannot be opened. Turned on
    /// again only by someone who gives the password.
    #[serde(default)]
    pub console_off: bool,
    /// *Getting started* is hidden from the Dashboard.
    #[serde(default)]
    pub getting_started_hidden: bool,
    /// Optional steps the administrator chose to skip.
    #[serde(default)]
    pub skipped_steps: BTreeSet<String>,
    /// How the Dashboard shows the array's disks: the last view chosen.
    #[serde(default)]
    pub dashboard_view: DashboardView,
    /// The server's chassis, for the chassis view.
    #[serde(default)]
    pub chassis: Chassis,
    /// How the array starts with the server.
    #[serde(default)]
    pub startup: Startup,
}

/// How the array starts with the server: what is not set is as `paritas
/// serve` was told by its options.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Startup {
    /// Whether it starts by itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub automatic: Option<bool>,
    /// Whether a disk that was in use at the last stop and is not found, after
    /// the wait, holds the start until someone decides.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hold_if_missing: Option<bool>,
    /// Seconds it waits for all its disks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wait_seconds: Option<u32>,
}

/// The longest [`Startup::wait_seconds`].
pub const MAX_WAIT: u32 = 1800;

/// The minutes of [`WebPrefs::logout_after_minutes`] at first.
pub const DEFAULT_LOGOUT_AFTER: u32 = 30;

/// The longest a login lasts, however active, unless logging out is off.
pub const LOGIN_HOURS: u32 = 12;

/// The longest [`WebPrefs::logout_after_minutes`] (a week).
pub const MAX_LOGOUT_AFTER: u32 = 7 * 24 * 60;

fn yes() -> bool {
    true
}

fn default_logout_after() -> u32 {
    DEFAULT_LOGOUT_AFTER
}

impl Default for WebPrefs {
    fn default() -> WebPrefs {
        WebPrefs {
            logout_after_minutes: DEFAULT_LOGOUT_AFTER,
            announce_releases: true,
            development_releases: false,
            fahrenheit: false,
            console_off: false,
            getting_started_hidden: false,
            skipped_steps: BTreeSet::new(),
            dashboard_view: DashboardView::default(),
            chassis: Chassis::default(),
            startup: Startup::default(),
        }
    }
}

/// A view of the array's disks on the Dashboard.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DashboardView {
    /// The disks as blocks, grouped by role (data, parity, cache).
    #[default]
    Array,
    /// The disks in their bays in a drawing of the server.
    Chassis,
}

/// How the server's drive bays are laid out.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChassisLayout {
    /// Bays on the front, drives sliding in horizontally (most towers and
    /// rack servers): drawn from the front.
    #[default]
    Front,
    /// Drives dropped in from above (such as 45Drives' servers): drawn
    /// from the top.
    Top,
}

/// The largest chassis drawn.
pub const MAX_BAYS: u32 = 60;

/// The chassis: its layout, its bays, and how many there are in a row.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Chassis {
    /// Front or top.
    #[serde(default)]
    pub layout: ChassisLayout,
    /// Whether the drives stand upright, side by side, as in many desktop
    /// NAS boxes; seen from the front only.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub upright: bool,
    /// How many bays it has; 0 for as many as the array has disks. The
    /// disks fill them in order: data disks, then parity.
    #[serde(default)]
    pub bays: u32,
    /// Bays in a row; 0 for a sensible number.
    #[serde(default)]
    pub per_row: u32,
    /// The disk in each bay, as arranged: a member's name (such as
    /// `disk 2` or `parity P`, so a replaced disk keeps its bay), or empty
    /// for an empty bay. Disks not listed fill the empty bays in order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub order: Vec<String>,
    /// The disks outside the chassis (in a USB enclosure, say), by name as
    /// in `order`: drawn beside it, in no bay.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub external: Vec<String>,
}

impl WebPrefs {
    /// Refuses steps that cannot be skipped, and a chassis too large.
    pub fn check(&self) -> Result<(), String> {
        if self.logout_after_minutes > MAX_LOGOUT_AFTER
            || (1..5).contains(&self.logout_after_minutes)
        {
            return Err(format!(
                "logging out after between 5 and {MAX_LOGOUT_AFTER} minutes, or never (0)"
            ));
        }
        if self.startup.wait_seconds.is_some_and(|s| s > MAX_WAIT) {
            return Err(format!(
                "the array waits for its disks for at most {MAX_WAIT} seconds"
            ));
        }
        if self.chassis.bays > MAX_BAYS {
            return Err(format!("a chassis has at most {MAX_BAYS} bays here"));
        }
        if self.chassis.per_row > MAX_BAYS {
            return Err(format!("a row has at most {MAX_BAYS} bays"));
        }
        if self.chassis.order.len() > MAX_BAYS as usize
            || self.chassis.external.len() > MAX_BAYS as usize
            || self
                .chassis
                .order
                .iter()
                .chain(&self.chassis.external)
                .any(|n| n.len() > 32)
        {
            return Err(format!("a chassis has at most {MAX_BAYS} bays here"));
        }
        let mut named: Vec<&String> = self
            .chassis
            .order
            .iter()
            .chain(&self.chassis.external)
            .filter(|n| !n.is_empty())
            .collect();
        named.sort();
        if named.windows(2).any(|w| w[0] == w[1]) {
            return Err("a disk can be in only one bay, or outside the chassis".into());
        }
        match self
            .skipped_steps
            .iter()
            .find(|s| !OPTIONAL_STEPS.contains(&s.as_str()))
        {
            Some(s) => Err(format!(
                "\"{s}\" cannot be skipped; only {} can",
                OPTIONAL_STEPS.join(" and ")
            )),
            None => Ok(()),
        }
    }
}

/// The preferences, kept in a file if one is given.
#[derive(Debug, Default)]
pub struct Prefs {
    file: Option<PathBuf>,
    prefs: Mutex<WebPrefs>,
}

impl Prefs {
    /// Reads `file` (an unreadable or missing one gives the defaults).
    pub fn new(file: Option<PathBuf>) -> Prefs {
        let prefs = file
            .as_deref()
            .and_then(crate::record::load)
            .unwrap_or_default();
        Prefs {
            file,
            prefs: Mutex::new(prefs),
        }
    }

    /// The current preferences.
    pub fn get(&self) -> WebPrefs {
        self.prefs.lock().unwrap().clone()
    }

    /// Replaces them, and keeps them.
    pub fn set(&self, new: WebPrefs) -> Result<WebPrefs, String> {
        new.check()?;
        let mut prefs = self.prefs.lock().unwrap();
        if let Some(file) = &self.file {
            let bytes = serde_json::to_vec_pretty(&new).map_err(|e| e.to_string())?;
            crate::record::save(file, &bytes)
                .map_err(|e| format!("cannot keep the web page's settings: {e}"))?;
        }
        *prefs = new.clone();
        Ok(new)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kept_and_checked() {
        let dir = std::env::temp_dir().join(format!("paritas-prefs-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("web-ui.json");
        let prefs = Prefs::new(Some(file.clone()));
        assert_eq!(prefs.get(), WebPrefs::default());
        let mut p = WebPrefs {
            getting_started_hidden: true,
            ..WebPrefs::default()
        };
        p.skipped_steps.insert("share".into());
        prefs.set(p.clone()).unwrap();
        assert_eq!(Prefs::new(Some(file.clone())).get(), p);
        p.dashboard_view = DashboardView::Chassis;
        p.chassis = Chassis {
            upright: true,
            layout: ChassisLayout::Top,
            bays: 15,
            per_row: 5,
            order: vec!["parity P".into(), String::new(), "disk 1".into()],
            external: vec!["disk 9".into()],
        };
        prefs.set(p.clone()).unwrap();
        assert_eq!(
            Prefs::new(Some(file.clone())).get(),
            p,
            "the view and chassis are kept"
        );
        let json = serde_json::to_string(&p).unwrap();
        assert!(json.contains(r#""dashboard_view":"chassis""#), "{json}");
        assert!(json.contains(r#""layout":"top""#), "{json}");
        let too_big = WebPrefs {
            chassis: Chassis {
                bays: MAX_BAYS + 1,
                ..Chassis::default()
            },
            ..p.clone()
        };
        assert!(prefs.set(too_big).is_err());
        // A file from before these settings still reads.
        let old: WebPrefs = serde_json::from_str(r#"{"getting_started_hidden":true}"#).unwrap();
        assert_eq!(old.dashboard_view, DashboardView::Array);
        assert_eq!(old.logout_after_minutes, DEFAULT_LOGOUT_AFTER);
        for (minutes, ok) in [
            (0, true),
            (3, false),
            (5, true),
            (MAX_LOGOUT_AFTER + 1, false),
        ] {
            let p = WebPrefs {
                logout_after_minutes: minutes,
                ..WebPrefs::default()
            };
            assert_eq!(p.check().is_ok(), ok, "{minutes}");
        }
        let mut twice = WebPrefs::default();
        twice.chassis.order = vec!["disk 1".into(), String::new(), "disk 1".into()];
        assert!(twice.check().unwrap_err().contains("one bay"));
        twice.chassis.order = vec!["disk 1".into()];
        twice.chassis.external = vec!["disk 2".into()];
        assert!(twice.check().is_ok(), "one in a bay, one outside");
        twice.chassis.external.push("disk 1".into());
        assert!(twice.check().unwrap_err().contains("one bay"));
        p.skipped_steps.insert("array".into());
        assert!(prefs.set(p).unwrap_err().contains("cannot be skipped"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

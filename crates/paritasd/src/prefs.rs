//! The web page's preferences that belong to the server rather than to one
//! browser, so they hold on every computer: which parts of the Dashboard's
//! *Getting started* list were skipped, and whether it is hidden; which
//! view of the disks the Dashboard shows, and the chassis it draws.

use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Mutex;

/// Steps of *Getting started* that may be skipped (the others cannot be:
/// without an array there is nothing to serve).
pub const OPTIONAL_STEPS: [&str; 2] = ["share", "notifications"];

/// The preferences.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebPrefs {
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
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Chassis {
    /// Front or top.
    #[serde(default)]
    pub layout: ChassisLayout,
    /// How many bays it has; 0 for as many as the array has disks. The
    /// disks fill them in order: data disks, then parity.
    #[serde(default)]
    pub bays: u32,
    /// Bays in a row; 0 for a sensible number.
    #[serde(default)]
    pub per_row: u32,
}

impl WebPrefs {
    /// Refuses steps that cannot be skipped, and a chassis too large.
    pub fn check(&self) -> Result<(), String> {
        if self.chassis.bays > MAX_BAYS {
            return Err(format!("a chassis has at most {MAX_BAYS} bays here"));
        }
        if self.chassis.per_row > MAX_BAYS {
            return Err(format!("a row has at most {MAX_BAYS} bays"));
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
            .as_ref()
            .and_then(|f| std::fs::read(f).ok())
            .and_then(|b| serde_json::from_slice(&b).ok())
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
            let tmp = file.with_extension("json.tmp");
            let bytes = serde_json::to_vec_pretty(&new).map_err(|e| e.to_string())?;
            std::fs::write(&tmp, bytes)
                .and_then(|()| std::fs::rename(&tmp, file))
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
            layout: ChassisLayout::Top,
            bays: 15,
            per_row: 5,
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
        p.skipped_steps.insert("array".into());
        assert!(prefs.set(p).unwrap_err().contains("cannot be skipped"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

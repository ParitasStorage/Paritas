//! The web page's preferences that belong to the server rather than to one
//! browser, so they hold on every computer: which parts of the Dashboard's
//! *Getting started* list were skipped, and whether it is hidden.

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
}

impl WebPrefs {
    /// Refuses steps that cannot be skipped.
    pub fn check(&self) -> Result<(), String> {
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
        p.skipped_steps.insert("array".into());
        assert!(prefs.set(p).unwrap_err().contains("cannot be skipped"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

//! The format of the settings on the USB stick, so that a version can tell
//! settings written by a newer one.
//!
//! The stick's settings folder (`config/`, see [`crate::system`]) holds
//! `format.json`: the format's number ([`FORMAT`]) and the version that
//! wrote it. The server writes it at its start when it is missing (the
//! settings of every version before it are format 1) or older; a version
//! that changes how a settings file is read raises [`FORMAT`], and moves
//! the files over first.
//!
//! Going back to an older version (an update that failed, or a rollback)
//! keeps the settings the newer one left. Reading them is safe enough
//! (fields it does not know are skipped), but writing one would drop what
//! it did not read. So a version that finds a newer format changes no
//! settings: each change is refused, saying why ([`check`]), until the
//! newer version is back or a backup made before it is restored; and a
//! backup in a newer format is not restored ([`check_backup`]).

use serde::{Deserialize, Serialize};
use std::path::Path;

/// The settings' format this version reads and writes.
pub const FORMAT: u32 = 1;

/// The file, in the settings folder.
pub const FILE: &str = "format.json";

/// What `format.json` says.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stamp {
    /// The format's number.
    pub format: u32,
    /// The version that wrote it, such as `0.4.0`.
    #[serde(default)]
    pub written_by: String,
}

impl Stamp {
    /// This version's.
    pub fn ours() -> Stamp {
        Stamp {
            format: FORMAT,
            written_by: env!("CARGO_PKG_VERSION").to_string(),
        }
    }

    fn from_bytes(bytes: &[u8]) -> Result<Stamp, String> {
        serde_json::from_slice(bytes).map_err(|e| format!("{FILE}: {e}"))
    }

    /// Why settings in this format are not changed here, if newer.
    fn refusal(&self) -> Option<String> {
        (self.format > FORMAT).then(|| {
            let by = if self.written_by.is_empty() {
                String::new()
            } else {
                format!(" ({})", self.written_by)
            };
            format!(
                "the settings were written by a newer version of Paritas{by}, in a format \
                 this one ({}) does not know: they are not changed here. Update again, \
                 or restore a backup of the stick made before",
                env!("CARGO_PKG_VERSION")
            )
        })
    }
}

/// The stamp in the settings folder `config`: none if missing (format 1,
/// or not a settings folder), an error if unreadable.
pub fn read(config: &Path) -> Result<Option<Stamp>, String> {
    match std::fs::read(config.join(FILE)) {
        Ok(bytes) => Stamp::from_bytes(&bytes).map(Some),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{}: {e}", config.join(FILE).display())),
    }
}

/// Settles the format at the server's start: writes this version's stamp
/// in `config` when missing or older. Answers why settings must not be
/// changed, when they are in a newer format (the stamp is then kept).
/// Nothing is done if `config` is not a folder (not the Paritas OS).
pub fn settle(config: &Path) -> Result<Option<String>, String> {
    if !config.is_dir() {
        return Ok(None);
    }
    let found = read(config)?;
    if let Some(why) = found.as_ref().and_then(Stamp::refusal) {
        return Ok(Some(why));
    }
    if found.as_ref().map(|s| s.format) != Some(FORMAT) {
        let mut text = serde_json::to_string_pretty(&Stamp::ours()).expect("serialises");
        text.push('\n');
        crate::record::save(&config.join(FILE), text.as_bytes())
            .map_err(|e| format!("{}: {e}", config.join(FILE).display()))?;
    }
    Ok(None)
}

/// Whether settings in `config` may be changed: an error saying why not
/// when they are in a newer format (or the stamp cannot be read).
pub fn check(config: &Path) -> Result<(), String> {
    match read(config)? {
        Some(stamp) => stamp.refusal().map_or(Ok(()), Err),
        None => Ok(()),
    }
}

/// Whether a backup of the settings, given as its files (path in the
/// settings folder, contents), may be restored: not one in a newer format.
pub fn check_backup<'a>(
    files: impl IntoIterator<Item = (&'a str, &'a [u8])>,
) -> Result<(), String> {
    for (path, bytes) in files {
        if path == FILE {
            if let Some(why) = Stamp::from_bytes(bytes)?.refusal() {
                return Err(why.replace("the settings were written", "this backup was made"));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stamped_once_and_newer_refused() {
        let dir = std::env::temp_dir().join(format!("paritas-format-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(settle(&dir), Ok(None), "no settings folder: nothing done");
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(read(&dir), Ok(None));
        assert_eq!(check(&dir), Ok(()), "unstamped settings are format 1");
        assert_eq!(settle(&dir), Ok(None));
        assert_eq!(read(&dir).unwrap(), Some(Stamp::ours()));
        assert_eq!(check(&dir), Ok(()));

        let newer = format!(r#"{{"format":{},"written_by":"9.0.0"}}"#, FORMAT + 1);
        std::fs::write(dir.join(FILE), &newer).unwrap();
        let why = settle(&dir)
            .unwrap()
            .expect("newer settings are not changed");
        assert!(why.contains("(9.0.0)"), "{why}");
        assert_eq!(
            read(&dir).unwrap().unwrap().format,
            FORMAT + 1,
            "the stamp is kept"
        );
        assert!(check(&dir).is_err());

        assert_eq!(check_backup([("shares.json", &b"{}"[..])]), Ok(()));
        let refused = check_backup([(FILE, newer.as_bytes())]).unwrap_err();
        assert!(
            refused.starts_with("this backup was made by a newer version"),
            "{refused}"
        );
        assert!(check_backup([(FILE, &b"{garbled"[..])]).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

//! The logs kept on the USB stick across restarts: on Paritas OS the
//! journal lives in RAM, so `paritas-logs.service`
//! (`os/overlay/usr/local/lib/paritas/keep-logs` in ParitasOS) adds each boot's warnings
//! and errors to the stick as they come, and its whole log at shutdown.
//! Each boot is named by when it started (UTC): `BOOT-warnings.log` while it
//! runs (or if it ended without a shutdown: a power cut, a hang, a crash),
//! and `BOOT.log.gz` once it shut down.
use serde::{Deserialize, Serialize};
use std::io::Read;
use std::path::Path;

/// Where they are kept, on the stick.
pub const DIR: &str = "/boot/config/logs";

/// Where the keeper writes which boot is this one (`YYYY-MM-DD-HHMMSS`).
pub const THIS_BOOT: &str = "/run/paritas-logs.boot";

/// A log kept.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogFile {
    /// Its file name, which names it in [`read`].
    pub name: String,
    /// When its boot started: `YYYY-MM-DD HH:MM:SS UTC`.
    pub boot: String,
    /// The whole log, written at shutdown; else the warnings and errors
    /// only, as they came.
    pub whole: bool,
    /// Its size on the stick (compressed, for a whole log).
    pub bytes: u64,
    /// Whether it is this boot's.
    #[serde(default)]
    pub this_boot: bool,
}

/// The boot (`YYYY-MM-DD-HHMMSS`) and kind of a kept log's file name:
/// `None` for any other name.
fn parse(name: &str) -> Option<(&str, bool)> {
    let (boot, whole) = if let Some(b) = name.strip_suffix(".log.gz") {
        (b, true)
    } else {
        (name.strip_suffix("-warnings.log")?, false)
    };
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit());
    let parts: Vec<&str> = boot.split('-').collect();
    let ok = parts.len() == 4
        && [4, 2, 2, 6]
            .iter()
            .zip(&parts)
            .all(|(n, p)| p.len() == *n && digits(p));
    ok.then_some((boot, whole))
}

/// `YYYY-MM-DD-HHMMSS` as `YYYY-MM-DD HH:MM:SS UTC`.
fn boot_text(boot: &str) -> String {
    let (day, time) = boot.split_at(10);
    let t = &time[1..];
    format!("{day} {}:{}:{} UTC", &t[..2], &t[2..4], &t[4..])
}

/// The logs kept in `dir`, newest boot first (its whole log before its
/// warnings). Empty if there are none, or no such folder.
pub fn list(dir: &Path) -> Vec<LogFile> {
    let this = std::fs::read_to_string(THIS_BOOT).unwrap_or_default();
    list_of(dir, this.trim())
}

/// [`list`], this boot being `this`.
fn list_of(dir: &Path, this: &str) -> Vec<LogFile> {
    let mut out: Vec<LogFile> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            let (boot, whole) = parse(&name)?;
            Some(LogFile {
                boot: boot_text(boot),
                whole,
                bytes: e.metadata().ok()?.len(),
                this_boot: boot == this,
                name,
            })
        })
        .collect();
    out.sort_by(|a, b| b.boot.cmp(&a.boot).then(b.whole.cmp(&a.whole)));
    out
}

/// The file of the log `name` in `dir`, as it is kept (a whole log
/// compressed with gzip). Only a kept log's name is taken.
pub fn read(dir: &Path, name: &str) -> Result<Vec<u8>, String> {
    if parse(name).is_none() {
        return Err(format!("{name}: no such log"));
    }
    let path = dir.join(name);
    std::fs::read(&path).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => format!("{name}: no such log"),
        _ => format!("{}: {e}", path.display()),
    })
}

/// The text of the log `name` in `dir`.
pub fn read_text(dir: &Path, name: &str) -> Result<String, String> {
    let bytes = read(dir, name)?;
    let text = if name.ends_with(".gz") {
        let mut out = Vec::new();
        flate2::read::GzDecoder::new(&bytes[..])
            .read_to_end(&mut out)
            .map_err(|e| format!("{name}: {e}"))?;
        out
    } else {
        bytes
    };
    Ok(String::from_utf8_lossy(&text).into_owned())
}

/// This boot's log so far, from the journal (its last `lines` lines).
pub fn current(lines: usize) -> Result<String, String> {
    let out = std::process::Command::new("journalctl")
        .args([
            "-b",
            "-o",
            "short-iso",
            "--no-hostname",
            "-q",
            "--no-pager",
            "-n",
        ])
        .arg(lines.to_string())
        .output()
        .map_err(|e| format!("cannot run journalctl: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "journalctl: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn kept_logs() {
        let dir = std::env::temp_dir().join(format!("paritas-logs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(list(&dir).is_empty(), "no folder");
        std::fs::create_dir_all(&dir).unwrap();
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        gz.write_all(b"2026-12-16T09:00:00+0000 kernel: hello\n")
            .unwrap();
        std::fs::write(dir.join("2026-12-16-090000.log.gz"), gz.finish().unwrap()).unwrap();
        std::fs::write(
            dir.join("2026-12-17-020904-warnings.log"),
            "2026-12-17T02:10:00+0000 paritas: warning\n",
        )
        .unwrap();
        std::fs::write(dir.join("notes.txt"), "not a log").unwrap();
        assert!(list_of(&dir, "2026-12-17-020904")[0].this_boot);
        let logs = list_of(&dir, "");
        assert!(!logs[0].this_boot);
        let names: Vec<&str> = logs.iter().map(|l| l.name.as_str()).collect();
        assert_eq!(
            names,
            ["2026-12-17-020904-warnings.log", "2026-12-16-090000.log.gz"]
        );
        assert_eq!(logs[0].boot, "2026-12-17 02:09:04 UTC");
        assert!(!logs[0].whole && logs[1].whole);
        assert_eq!(
            read_text(&dir, "2026-12-16-090000.log.gz").unwrap(),
            "2026-12-16T09:00:00+0000 kernel: hello\n"
        );
        assert!(
            read_text(&dir, "2026-12-17-020904-warnings.log")
                .unwrap()
                .contains("warning")
        );
        // Only a kept log is read.
        for name in [
            "notes.txt",
            "../2026-12-16-090000.log.gz",
            "2026-12-16-09000.log.gz",
        ] {
            assert!(read(&dir, name).is_err(), "{name}");
        }
        assert!(
            read(&dir, "2026-12-18-000000.log.gz")
                .unwrap_err()
                .contains("no such log")
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

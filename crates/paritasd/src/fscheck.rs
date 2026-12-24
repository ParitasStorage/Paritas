//! Checking and repairing a data disk's filesystem, with the filesystem's own
//! tools: `xfs_repair`, `e2fsck` and `btrfs check`.
//!
//! They work on the array's device, so what a repair writes goes through
//! parity as all else does. The disk is unmounted meanwhile: the shares go on
//! without its files. Changes that XFS still has in its log are put in effect
//! by mounting it, as `xfs_repair` asks; throwing them away is a choice of
//! its own. A Btrfs filesystem is only checked: its developers advise against
//! `btrfs check --repair` without their help.

use serde::{Deserialize, Serialize};

/// The lines of what a tool says that are kept.
pub const KEPT_LINES: usize = 60;

/// How a check or repair ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    /// Nothing is wrong.
    Clean,
    /// Something is, and was left as it is.
    Damaged,
    /// What was wrong was repaired.
    Repaired,
    /// XFS has changes in its log that could not be put in effect by mounting
    /// it: only without them can it be repaired.
    LogLeft,
    /// It could not be checked or repaired.
    Failed,
}

/// A check or repair, under way or ended.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FsCheck {
    /// The filesystem's type.
    pub filesystem: String,
    /// Whether it repairs, or only looks.
    pub repair: bool,
    /// Whether it may throw XFS's log away.
    #[serde(default)]
    pub drop_log: bool,
    /// When it began, in seconds since 1970.
    pub started: u64,
    /// When it ended; `None` while it runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended: Option<u64>,
    /// How.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<Outcome>,
    /// What that means, in words.
    #[serde(default)]
    pub message: String,
    /// The last lines of what the tool said.
    #[serde(default)]
    pub said: Vec<String>,
}

/// The program that checks or repairs a `filesystem` on `device`, and its
/// arguments. `memory` is what it may use, in MiB: the system runs from memory
/// itself.
pub fn command(
    filesystem: &str,
    device: &str,
    repair: bool,
    drop_log: bool,
    memory: u64,
) -> Result<(&'static str, Vec<String>), String> {
    let args = |list: &[&str]| {
        let mut out: Vec<String> = list.iter().map(|s| s.to_string()).collect();
        out.push(device.to_string());
        out
    };
    let memory = memory.max(256).to_string();
    match (filesystem, repair) {
        ("xfs", false) => Ok(("xfs_repair", args(&["-n", "-m", &memory]))),
        ("xfs", true) if drop_log => Ok(("xfs_repair", args(&["-L", "-m", &memory]))),
        ("xfs", true) => Ok(("xfs_repair", args(&["-m", &memory]))),
        ("ext4", false) => Ok(("e2fsck", args(&["-f", "-n"]))),
        ("ext4", true) => Ok(("e2fsck", args(&["-f", "-y"]))),
        ("btrfs", false) => Ok(("btrfs", args(&["check", "--readonly"]))),
        ("btrfs", true) => Err(
            "a Btrfs filesystem is only checked here: its own developers advise against \
             repairing it with btrfs check. Copy its files to another disk, then format it"
                .into(),
        ),
        (other, _) => Err(format!("a {other} filesystem cannot be checked here")),
    }
}

/// What the tool's exit code means.
pub fn judge(filesystem: &str, repair: bool, code: Option<i32>) -> Outcome {
    let Some(code) = code else {
        return Outcome::Failed;
    };
    match (filesystem, repair) {
        ("xfs", false) => match code {
            0 => Outcome::Clean,
            1 => Outcome::Damaged,
            _ => Outcome::Failed,
        },
        ("xfs", true) => match code {
            0 => Outcome::Repaired,
            2 => Outcome::LogLeft,
            _ => Outcome::Failed,
        },
        // Bits: 1 and 2 errors corrected, 4 errors left, 8 and up it failed.
        ("ext4", false) => match code {
            0 => Outcome::Clean,
            c if c & 4 != 0 => Outcome::Damaged,
            _ => Outcome::Failed,
        },
        ("ext4", true) => match code {
            0 => Outcome::Clean,
            1..=3 => Outcome::Repaired,
            _ => Outcome::Failed,
        },
        ("btrfs", _) => match code {
            0 => Outcome::Clean,
            1 => Outcome::Damaged,
            _ => Outcome::Failed,
        },
        _ => Outcome::Failed,
    }
}

/// `outcome` in words, for the disk `name`.
pub fn words(outcome: Outcome, name: &str, filesystem: &str, repair: bool) -> String {
    match outcome {
        Outcome::Clean => format!("The filesystem on {name} is in order."),
        Outcome::Damaged if filesystem == "btrfs" => format!(
            "The filesystem on {name} is damaged. Copy its files to another disk, then format it."
        ),
        Outcome::Damaged => {
            format!("The filesystem on {name} is damaged. Nothing was changed: repair it next.")
        }
        Outcome::Repaired => format!("The filesystem on {name} was checked and repaired."),
        Outcome::LogLeft => format!(
            "The filesystem on {name} has changes in its log that cannot be put in effect, so it \
             was not repaired. It can be without them: the last files written before it failed \
             may be lost or incomplete."
        ),
        Outcome::Failed if repair => format!("The filesystem on {name} could not be repaired."),
        Outcome::Failed => format!("The filesystem on {name} could not be checked."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands() {
        let line = |fs, repair, drop| {
            command(fs, "/dev/ublkb1", repair, drop, 2000)
                .map(|(p, a)| format!("{p} {}", a.join(" ")))
        };
        assert_eq!(
            line("xfs", false, true).unwrap(),
            "xfs_repair -n -m 2000 /dev/ublkb1"
        );
        assert_eq!(
            line("xfs", true, false).unwrap(),
            "xfs_repair -m 2000 /dev/ublkb1"
        );
        assert_eq!(
            line("xfs", true, true).unwrap(),
            "xfs_repair -L -m 2000 /dev/ublkb1"
        );
        assert_eq!(
            line("ext4", false, false).unwrap(),
            "e2fsck -f -n /dev/ublkb1"
        );
        assert!(line("btrfs", true, false).is_err());
        assert!(line("ntfs", false, false).is_err());
    }

    #[test]
    fn what_the_codes_mean() {
        // As the tools of Debian 13 end (tried on 2026-12-23).
        for (fs, repair, code, outcome) in [
            ("xfs", false, 0, Outcome::Clean),
            ("xfs", false, 1, Outcome::Damaged),
            ("xfs", true, 0, Outcome::Repaired),
            ("xfs", true, 2, Outcome::LogLeft),
            ("xfs", true, 1, Outcome::Failed),
            ("ext4", false, 0, Outcome::Clean),
            ("ext4", false, 4, Outcome::Damaged),
            ("ext4", false, 12, Outcome::Damaged),
            ("ext4", false, 8, Outcome::Failed),
            ("ext4", true, 1, Outcome::Repaired),
            ("ext4", true, 4, Outcome::Failed),
            ("btrfs", false, 1, Outcome::Damaged),
        ] {
            assert_eq!(
                judge(fs, repair, Some(code)),
                outcome,
                "{fs} {repair} {code}"
            );
        }
        assert_eq!(judge("xfs", true, None), Outcome::Failed, "killed");
    }
}

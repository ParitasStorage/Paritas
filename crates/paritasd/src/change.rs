//! What is kept of the change of a member's disk while it is under way (see
//! [`crate::runtime::Swap`]). The copy itself goes on from what the new disk
//! says; this says that there is a change, so that the server waits for the
//! new disk at boot, and tells if the change could not go on.

use crate::scan::Probe;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Mutex;

/// A change under way.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Change {
    /// The array's UUID.
    pub array: String,
    /// The member, such as `disk 2`.
    pub member: String,
    /// The UUID of the disk it has.
    pub old: String,
    /// The new disk, as it was named.
    pub disk: PathBuf,
    /// Which filling it is (see [`paritas_core::format::filling`]).
    pub filling: String,
}

/// The changes under way, kept over restarts: at most one in each array.
#[derive(Debug, Default)]
pub struct Changes {
    file: Option<PathBuf>,
    state: Mutex<Vec<Change>>,
}

impl Changes {
    /// What is kept in `file`.
    pub fn new(file: Option<PathBuf>) -> Changes {
        let state = file
            .as_deref()
            .and_then(crate::record::load::<serde_json::Value>)
            .map(read)
            .unwrap_or_default();
        Changes {
            file,
            state: Mutex::new(state),
        }
    }

    /// The one under way in the array with the UUID `array`.
    pub fn of(&self, array: &str) -> Option<Change> {
        let state = self.state.lock().unwrap();
        state.iter().find(|c| c.array == array).cloned()
    }

    /// Whether there is one in any array.
    pub fn any(&self) -> bool {
        !self.state.lock().unwrap().is_empty()
    }

    /// Replaces that of `array`, and keeps it.
    pub fn set(&self, array: &str, new: Option<Change>) {
        let mut state = self.state.lock().unwrap();
        let mut next = state.clone();
        next.retain(|c| c.array != array);
        next.extend(new);
        if *state == next {
            return;
        }
        *state = next;
        if let Some(file) = &self.file {
            // A single one as it always was, for a version that knows of no other.
            let bytes = match state.as_slice() {
                [] => serde_json::to_vec_pretty(&None::<Change>),
                [one] => serde_json::to_vec_pretty(one),
                all => serde_json::to_vec_pretty(all),
            }
            .expect("it is plain data");
            if let Err(e) = crate::record::save(file, &bytes) {
                eprintln!("paritasd: {}: {e}", file.display());
            }
        }
    }

    /// The member whose new disk is not among the disks found, if a change
    /// waits for one.
    pub fn awaited(&self, probes: &[(PathBuf, Probe)]) -> Option<String> {
        let there = |change: &Change| {
            probes.iter().any(
                |(_, p)| matches!(p, Probe::Filling(f) if f.uuid.to_string() == change.filling),
            )
        };
        let state = self.state.lock().unwrap();
        let away = state.iter().find(|c| !there(c));
        away.map(|c| c.member.clone())
    }
}

/// What the file holds: nothing, a change, or a list of them.
fn read(kept: serde_json::Value) -> Vec<Change> {
    match kept {
        serde_json::Value::Array(all) => all
            .into_iter()
            .filter_map(|c| serde_json::from_value(c).ok())
            .collect(),
        one => serde_json::from_value(one).into_iter().collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use paritas_core::format::{Uuid, filling::Filling};
    use paritas_core::recovery::Member;

    #[test]
    fn kept_and_awaited() {
        let file = std::env::temp_dir().join(format!("paritas-change-{}.json", std::process::id()));
        let _ = std::fs::remove_file(&file);
        let c = Changes::new(Some(file.clone()));
        assert!(!c.any());
        assert_eq!(c.awaited(&[]), None);
        let f = Filling {
            array_uuid: Uuid([1; 16]),
            member: Member::Data(1),
            member_uuid: Uuid([2; 16]),
            uuid: Uuid([3; 16]),
            sequence: 1,
            generation: 4,
            reached: 0,
            total: 1 << 30,
        };
        let array = f.array_uuid.to_string();
        let change = Change {
            array: array.clone(),
            member: "disk 2".into(),
            old: f.member_uuid.to_string(),
            disk: "/dev/sdx".into(),
            filling: f.uuid.to_string(),
        };
        c.set(&array, Some(change.clone()));
        // Kept as a version for one array reads it.
        assert_eq!(
            crate::record::load::<Option<Change>>(&file).flatten(),
            Some(change.clone())
        );
        let c = Changes::new(Some(file.clone()));
        assert_eq!(c.awaited(&[]).as_deref(), Some("disk 2"));
        let probe = |f| [(PathBuf::from("/dev/sdy"), Probe::Filling(f))];
        assert_eq!(c.awaited(&probe(f)), None);
        let other = Filling {
            uuid: Uuid([5; 16]),
            ..f
        };
        assert!(c.awaited(&probe(other)).is_some());
        // One in another array, beside it.
        let second = Change {
            array: "another".into(),
            member: "disk 7".into(),
            filling: "elsewhere".into(),
            ..change.clone()
        };
        c.set("another", Some(second.clone()));
        let c = Changes::new(Some(file.clone()));
        assert_eq!(c.of(&array), Some(change));
        assert_eq!(c.of("another"), Some(second));
        assert_eq!(c.awaited(&probe(f)).as_deref(), Some("disk 7"));
        c.set("another", None);
        assert!(c.of(&array).is_some() && c.of("another").is_none());
        c.set(&array, None);
        assert!(!Changes::new(Some(file.clone())).any());
        let _ = std::fs::remove_file(crate::record::tmp_of(&file));
        std::fs::remove_file(&file).unwrap();
    }
}

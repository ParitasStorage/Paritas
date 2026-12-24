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

/// The change under way, kept over restarts: at most one.
#[derive(Debug, Default)]
pub struct Changes {
    file: Option<PathBuf>,
    state: Mutex<Option<Change>>,
}

impl Changes {
    /// What is kept in `file`.
    pub fn new(file: Option<PathBuf>) -> Changes {
        let state = file
            .as_deref()
            .and_then(crate::record::load::<Option<Change>>)
            .flatten();
        Changes {
            file,
            state: Mutex::new(state),
        }
    }

    /// The one under way, if there is one.
    pub fn current(&self) -> Option<Change> {
        self.state.lock().unwrap().clone()
    }

    /// Replaces it, and keeps it.
    pub fn set(&self, new: Option<Change>) {
        let mut state = self.state.lock().unwrap();
        if *state == new {
            return;
        }
        *state = new;
        if let Some(file) = &self.file {
            let bytes = serde_json::to_vec_pretty(&*state).expect("it is plain data");
            if let Err(e) = crate::record::save(file, &bytes) {
                eprintln!("paritasd: {}: {e}", file.display());
            }
        }
    }

    /// The member whose new disk is not among the disks found, if a change
    /// waits for one.
    pub fn awaited(&self, probes: &[(PathBuf, Probe)]) -> Option<String> {
        let change = self.current()?;
        let found = probes
            .iter()
            .any(|(_, p)| matches!(p, Probe::Filling(f) if f.uuid.to_string() == change.filling));
        (!found).then_some(change.member)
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
        assert_eq!(c.current(), None);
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
        c.set(Some(Change {
            array: f.array_uuid.to_string(),
            member: "disk 2".into(),
            old: f.member_uuid.to_string(),
            disk: "/dev/sdx".into(),
            filling: f.uuid.to_string(),
        }));
        let c = Changes::new(Some(file.clone()));
        assert_eq!(c.awaited(&[]).as_deref(), Some("disk 2"));
        let probe = |f| [(PathBuf::from("/dev/sdy"), Probe::Filling(f))];
        assert_eq!(c.awaited(&probe(f)), None);
        let other = Filling {
            uuid: Uuid([5; 16]),
            ..f
        };
        assert!(c.awaited(&probe(other)).is_some());
        c.set(None);
        assert_eq!(Changes::new(Some(file.clone())).current(), None);
        let _ = std::fs::remove_file(crate::record::tmp_of(&file));
        std::fs::remove_file(&file).unwrap();
    }
}

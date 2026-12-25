//! Growing a data disk in the demo: disk 4 is a 6 TB disk that was put in
//! when parity was smaller, and 4 TB of it are used. The rest is ready within
//! seconds, and used once the array was stopped and started.

use paritasd::control::{GrowStatus, RoomStatus};
use paritasd::notify::human_bytes;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// The disk that can grow.
const DISK: &str = "disk 4";
/// Its bytes before and after.
const WAS: u64 = 4_000_000_000_000;
const THEN: u64 = 6_000_000_000_000;
/// How long making the rest ready takes.
const TAKES: Duration = Duration::from_secs(8);

/// How it stands.
#[derive(Debug, Default)]
enum Stand {
    #[default]
    Room,
    Growing(Instant),
    Grown,
}

/// Growing the demo's disk.
#[derive(Debug, Default)]
pub struct DemoGrow(Mutex<Stand>);

impl DemoGrow {
    /// The bytes of the disk now.
    pub fn bytes(&self) -> u64 {
        match *self.0.lock().unwrap() {
            Stand::Grown => THEN,
            _ => WAS,
        }
    }

    /// What is under way, and what could be done.
    pub fn status(&self) -> (Vec<GrowStatus>, Vec<RoomStatus>) {
        match *self.0.lock().unwrap() {
            Stand::Room => {
                let room = RoomStatus {
                    member: DISK.into(),
                    bytes: THEN,
                };
                (Vec::new(), vec![room])
            }
            Stand::Growing(since) => {
                let part = (since.elapsed().as_secs_f64() / TAKES.as_secs_f64()).min(1.0);
                let growing = GrowStatus {
                    member: DISK.into(),
                    done: ((THEN - WAS) as f64 * part) as u64,
                    total: THEN - WAS,
                    bytes: THEN,
                    ready: part >= 1.0,
                    seconds_left: (part < 1.0)
                        .then(|| TAKES.saturating_sub(since.elapsed()).as_secs() + 1),
                };
                (vec![growing], Vec::new())
            }
            Stand::Grown => (Vec::new(), Vec::new()),
        }
    }

    /// Starts it, or ends it, as the server would.
    pub fn act(&self, member: &str, cancel: bool) -> Result<String, String> {
        let name = paritasd::names::member_name(paritasd::names::parse_member(member)?);
        let mut stand = self.0.lock().unwrap();
        match (&*stand, cancel) {
            (Stand::Growing(_), true) if name == DISK => {
                *stand = Stand::Room;
                Ok(format!(
                    "cancelled: {name} stays as large as it is, {}",
                    human_bytes(WAS)
                ))
            }
            (_, true) => Err(format!("{name} is not being made ready to grow")),
            (Stand::Room, false) if name == DISK => {
                *stand = Stand::Growing(Instant::now());
                Ok(format!(
                    "the rest of {name}'s disk is being made ready, in the background: it has \
                     {} instead of {} once that is done and the array was stopped and started",
                    human_bytes(THEN),
                    human_bytes(WAS)
                ))
            }
            (Stand::Growing(_), false) if name == DISK => {
                Err(format!("{name} is being made ready to grow already"))
            }
            _ if name.starts_with("parity") => Err(format!(
                "{name} is a parity disk, which is used as far as it can be"
            )),
            _ => Err(format!("{name} uses all of its disk")),
        }
    }

    /// The array started: what was ready is used.
    pub fn started(&self) {
        let mut stand = self.0.lock().unwrap();
        if matches!(*stand, Stand::Growing(since) if since.elapsed() >= TAKES) {
            *stand = Stand::Grown;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_is_larger_after_the_next_start() {
        let g = DemoGrow::default();
        assert_eq!((g.bytes(), g.status().1.len()), (WAS, 1));
        assert!(g.act("disk1", false).unwrap_err().contains("all of its"));
        assert!(g.act("P", false).unwrap_err().contains("parity disk"));
        assert!(g.act("disk4", true).is_err());
        g.act("disk4", false).unwrap();
        // Not ready yet: a start changes nothing.
        g.started();
        assert!(!g.status().0[0].ready && g.bytes() == WAS);
        g.act("disk4", true).unwrap();
        *g.0.lock().unwrap() = Stand::Growing(Instant::now().checked_sub(TAKES).unwrap());
        assert!(g.status().0[0].ready);
        g.started();
        assert_eq!(g.bytes(), THEN);
        assert_eq!(g.status(), (Vec::new(), Vec::new()));
    }
}

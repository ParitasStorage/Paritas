//! Growing data disks into the rest of their disks while the array is
//! served (see [`crate::runtime::Growth`]): the thread that changes disks
//! does it, when it has none to change.

use super::*;
use crate::control::{GrowStatus, RoomStatus};
use crate::notify::{Level, human_bytes};
use crate::pace::Pace;
use crate::runtime::GrowStep;
use paritas_core::format::superblock::MemberState;

impl Shared<'_> {
    /// Zeroes the next range of a disk that is to grow. False if there is
    /// none.
    pub(super) fn grow_a_step(&self) -> bool {
        let next = self
            .main
            .array
            .growths()
            .into_iter()
            .find(|g| !g.is_ready());
        match self.main.array.grow_step() {
            Ok(None) => return false,
            Ok(Some(GrowStep::Zeroed)) => {
                let now = self.main.array.growths();
                if let Some(was) = next {
                    let now = now.iter().find(|g| g.member == was.member);
                    let moved = now.map_or(0, |g| g.reached.saturating_sub(was.reached));
                    self.measure_growth(was.member, moved);
                }
            }
            Ok(Some(GrowStep::Ready(g))) => {
                self.main
                    .paces
                    .lock()
                    .unwrap()
                    .remove(&member_name(g.member));
                self.options.notifier.notify(
                    Level::Info,
                    format!("{} can be larger now", capital(g.member)),
                    format!(
                        "The rest of its disk is ready: it has {} instead of {} once the array was \
                         stopped and started (Storage › Array). Until then nothing changes.",
                        human_bytes(g.total),
                        human_bytes(g.was)
                    ),
                );
            }
            Ok(Some(GrowStep::Ended { growth, why })) => {
                let name = member_name(growth.member);
                self.main.paces.lock().unwrap().remove(&name);
                self.options.notifier.notify(
                    Level::Warning,
                    format!("{} stays as large as it is", capital(growth.member)),
                    format!(
                        "Making the rest of its disk ready ended before it was done: {why}. \
                         Nothing was lost."
                    ),
                );
            }
            Err(e) => {
                eprintln!("paritasd: {e}");
                return false;
            }
        }
        true
    }

    /// Counts `bytes` into the pace shown for `member`, which has no
    /// operation of the array's own while it grows.
    fn measure_growth(&self, member: Member, bytes: u64) {
        let mut paces = self.main.paces.lock().unwrap();
        match paces.get_mut(&member_name(member)) {
            Some((MemberState::Active, pace)) => pace.moved(bytes),
            _ => {
                paces.insert(member_name(member), (MemberState::Active, Pace::new()));
            }
        }
    }

    /// Starts making the rest of a data disk's disk ready, or ends that.
    pub(super) fn grow(&self, member: &str, cancel: bool) -> std::result::Result<String, String> {
        let member = parse_member(member)?;
        let name = member_name(member);
        if cancel {
            let growth = self
                .main
                .array
                .cancel_grow(member)
                .ok_or_else(|| format!("{name} is not being made ready to grow"))?;
            self.main.paces.lock().unwrap().remove(&name);
            return Ok(format!(
                "cancelled: {name} stays as large as it is, {}",
                human_bytes(growth.was)
            ));
        }
        if let Member::Data(slot) = member {
            if self.closed_slot() == Some(slot) {
                return Err(format!(
                    "{name} is being emptied, to be taken out: end that first"
                ));
            }
        }
        let growth = self
            .main
            .array
            .start_grow(member)
            .map_err(|e| e.to_string())?;
        self.main.paces.lock().unwrap().remove(&name);
        let message = format!(
            "the rest of {name}'s disk is being made ready, in the background: it has {} instead \
             of {} once that is done and the array was stopped and started",
            human_bytes(growth.total),
            human_bytes(growth.was)
        );
        eprintln!("paritasd: {message}");
        Ok(message)
    }

    /// The disks that are to grow, for the status.
    pub(super) fn growing_status(&self) -> Vec<GrowStatus> {
        let paces = self.main.paces.lock().unwrap();
        let growths = self.main.array.growths().into_iter();
        growths
            .map(|g| {
                let member = member_name(g.member);
                let pace = paces
                    .get(&member)
                    .filter(|(state, _)| *state == MemberState::Active);
                GrowStatus {
                    seconds_left: pace
                        .filter(|_| !g.is_ready())
                        .and_then(|(_, p)| p.seconds_for(g.total - g.reached)),
                    member,
                    done: g.reached - g.was,
                    total: g.total - g.was,
                    bytes: g.total,
                    ready: g.is_ready(),
                }
            })
            .collect()
    }

    /// The disks that could grow, for the status.
    pub(super) fn room_status(&self) -> Vec<RoomStatus> {
        let room = self.main.array.growable().into_iter();
        room.map(|(m, bytes)| RoomStatus {
            member: member_name(m),
            bytes,
        })
        .collect()
    }
}

/// `Disk 2`.
fn capital(member: Member) -> String {
    capitalise_first(&member_name(member))
}

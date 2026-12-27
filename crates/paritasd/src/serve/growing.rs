//! Growing data disks into the rest of their disks while the array is
//! served (see [`crate::runtime::Growth`]): the thread that changes disks
//! does it, when it has none to change.

use super::*;
use crate::control::{GrowStatus, RoomStatus};
use crate::notify::{Level, human_bytes};
use crate::pace::Pace;
use crate::runtime::GrowStep;
use paritas_core::format::superblock::MemberState;

/// Counts `bytes` into the pace shown for `member`, which has no
/// operation of the array's own while it grows.
fn measure_growth(one: &whose::One, member: Member, bytes: u64) {
    let mut paces = one.paces.lock().unwrap();
    match paces.get_mut(&member_name(member)) {
        Some((MemberState::Active, pace)) => pace.moved(bytes),
        _ => {
            paces.insert(member_name(member), (MemberState::Active, Pace::new()));
        }
    }
}

impl Shared<'_> {
    /// Zeroes the next range of a disk that is to grow. False if there is
    /// none.
    pub(super) fn grow_a_step(&self, one: &whose::One) -> bool {
        let next = one.array.growths().into_iter().find(|g| !g.is_ready());
        match one.array.grow_step() {
            Ok(None) => return false,
            Ok(Some(GrowStep::Zeroed)) => {
                let now = one.array.growths();
                if let Some(was) = next {
                    let now = now.iter().find(|g| g.member == was.member);
                    let moved = now.map_or(0, |g| g.reached.saturating_sub(was.reached));
                    measure_growth(one, was.member, moved);
                }
            }
            Ok(Some(GrowStep::Ready(g))) => {
                one.paces.lock().unwrap().remove(&member_name(g.member));
                self.options.notifier.notify(
                    Level::Info,
                    format!(
                        "{} can be larger now",
                        capitalise_first(&one.name_of(g.member))
                    ),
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
                one.paces.lock().unwrap().remove(&name);
                self.options.notifier.notify(
                    Level::Warning,
                    format!(
                        "{} stays as large as it is",
                        capitalise_first(&one.name_of(growth.member))
                    ),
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

    /// Starts making the rest of a data disk's disk ready, or ends that.
    pub(super) fn grow(&self, member: &str, cancel: bool) -> std::result::Result<String, String> {
        let (one, member) = self.member(member)?;
        let name = one.name_of(member);
        if cancel {
            let growth = one
                .array
                .cancel_grow(member)
                .ok_or_else(|| format!("{name} is not being made ready to grow"))?;
            one.paces.lock().unwrap().remove(&name);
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
        let growth = one.array.start_grow(member).map_err(|e| e.to_string())?;
        one.paces.lock().unwrap().remove(&name);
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
    pub(super) fn growing_status(one: &whose::One) -> Vec<GrowStatus> {
        let paces = one.paces.lock().unwrap();
        let growths = one.array.growths().into_iter();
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
                    member: one.name_of(g.member),
                    done: g.reached - g.was,
                    total: g.total - g.was,
                    bytes: g.total,
                    ready: g.is_ready(),
                }
            })
            .collect()
    }

    /// The disks that could grow, for the status.
    pub(super) fn room_status(one: &whose::One) -> Vec<RoomStatus> {
        let room = one.array.growable().into_iter();
        room.map(|(m, bytes)| RoomStatus {
            member: one.name_of(m),
            bytes,
        })
        .collect()
    }
}

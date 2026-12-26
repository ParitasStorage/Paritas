//! Changing a member's disk while the array is served (see
//! [`crate::runtime::Swap`]): one thread copies, and tells what came of it.

use super::*;
use crate::change::Change;
use crate::control::ChangeStatus;
use crate::notify::{Level, human_bytes};
use crate::runtime::SwapStep;

/// While the shares are busy, the copy rests this many times as long as a
/// range took it.
const BUSY_FACTOR: u32 = 2;

/// Copies as asked, until the array stops.
pub(super) fn run(shared: &Shared<'_>) {
    let array = &shared.main.array;
    // First it is seen whether the old disk was written to elsewhere.
    while !shared.ready.load(Ordering::SeqCst) {
        if shared.finished.load(Ordering::SeqCst) {
            return;
        }
        thread::sleep(Duration::from_millis(200));
    }
    shared.take_up_change();
    while !shared.finished.load(Ordering::SeqCst) {
        // Bringing disks back, and rebuilding what is missing, comes first.
        if array.catching_up().is_some() || array.has_operations() {
            thread::sleep(Duration::from_secs(1));
            continue;
        }
        let began = Instant::now();
        let Some(was) = array.swapping() else {
            if !shared.grow_a_step() {
                thread::sleep(Duration::from_millis(500));
            } else if array.quiet_for() < CHECK_BUSY_WINDOW {
                rest(began);
            }
            continue;
        };
        let step = match array.swap_step() {
            Ok(Some(step)) => step,
            Ok(None) => continue,
            Err(e) => SwapStep::Ended {
                swap: was,
                why: e.to_string(),
            },
        };
        shared.tell_change(step);
        if array.quiet_for() < CHECK_BUSY_WINDOW {
            rest(began);
        }
    }
    // The array stops: the next start goes on from here.
}

/// Leaves the disks to the shares, for longer than what `began` then took.
fn rest(began: Instant) {
    thread::sleep((began.elapsed() * BUSY_FACTOR).min(Duration::from_secs(5)));
}

/// `Disk 2`, `Parity P`.
fn capital(member: Member) -> String {
    let name = member_name(member);
    name[..1].to_uppercase() + &name[1..]
}

impl Shared<'_> {
    /// Goes on with a change that a stop or a crash cut short, or tells that
    /// it cannot.
    fn take_up_change(&self) {
        let changes = &self.options.changes;
        let kept = changes.current();
        if let Some(swap) = self.main.array.swapping() {
            eprintln!(
                "paritasd: {} is copied to {} from where it was: {} of {} are there",
                member_name(swap.member),
                swap.disk.display(),
                human_bytes(swap.done),
                human_bytes(swap.total)
            );
            self.change_goes_on(&swap);
        } else if let Some(change) = kept.filter(|c| c.array == self.main.array.uuid()) {
            changes.set(None);
            let has = parse_member(&change.member)
                .ok()
                .and_then(|m| self.disk_uuid(m));
            if has.is_some_and(|uuid| uuid != change.old) {
                // Done, just before the server went down.
                return;
            }
            let name = &change.member;
            self.options.notifier.notify(
                Level::Warning,
                format!("{} still has its old disk", capitalise_first(name)),
                format!(
                    "The change to {} could not go on after the array was started: the new disk \
                     was not found, or the array, or {name}, was written to without it. Nothing \
                     was lost. Start the change again on Storage › Array › Assignment.",
                    change.disk.display()
                ),
            );
        }
    }

    /// The UUID of the disk that `member` has.
    fn disk_uuid(&self, member: Member) -> Option<String> {
        let sb = self.main.array.superblock();
        let entry = sb.members.iter().find(|e| e.member == member)?;
        Some(entry.uuid.to_string())
    }

    /// Notes that `swap` is under way, from now on.
    fn change_goes_on(&self, swap: &crate::runtime::Swap) {
        *self.main.change_began.lock().unwrap() = Some((Instant::now(), swap.done));
        let filling = self.main.array.swap_uuid().map(|u| u.to_string());
        let old = self.disk_uuid(swap.member).unwrap_or_default();
        self.options.changes.set(filling.map(|filling| Change {
            array: self.main.array.uuid(),
            member: member_name(swap.member),
            old,
            disk: swap.disk.clone(),
            filling,
        }));
    }

    /// Starts changing a member's disk.
    pub(super) fn change_disk(
        &self,
        member: &str,
        disk: &Path,
        erase: bool,
    ) -> std::result::Result<String, String> {
        let member = parse_member(member)?;
        let members = self.array_disks();
        let cache = self.cache_disks();
        let disk = usable_disk(disk, erase, &members, &cache)?;
        if let Member::Data(slot) = member {
            if self.closed_slot() == Some(slot) {
                return Err(format!(
                    "{} is being emptied, to be taken out: end that first",
                    member_name(member)
                ));
            }
        }
        let dev = BlockDevice::open(&disk, true).map_err(|e| e.to_string())?;
        let swap = self
            .main
            .array
            .start_swap(member, dev)
            .map_err(|e| e.to_string())?;
        self.change_goes_on(&swap);
        let more = if swap.total > swap.was {
            format!(
                ". It is larger: {} instead of {}",
                human_bytes(swap.total),
                human_bytes(swap.was)
            )
        } else {
            String::new()
        };
        let message = format!(
            "{} is being copied to {}; the old disk is used{} until that is done{more}",
            member_name(member),
            disk.display(),
            if self.main.array.superblock().has_parity() {
                ", and the array protected,"
            } else {
                ""
            }
        );
        eprintln!("paritasd: {message}");
        Ok(message)
    }

    pub(super) fn cancel_change(&self) -> std::result::Result<String, String> {
        let swap = self
            .main
            .array
            .cancel_swap()
            .ok_or("no disk is being changed")?;
        self.options.changes.set(None);
        Ok(format!(
            "cancelled: {} keeps its old disk, and {} is blank",
            member_name(swap.member),
            swap.disk.display()
        ))
    }

    /// The change under way, for the status.
    pub(super) fn change_status(&self) -> Option<ChangeStatus> {
        let swap = self.main.array.swapping()?;
        let began = *self.main.change_began.lock().unwrap();
        let seconds_left = began
            .map(|(at, from)| (at.elapsed(), swap.done.saturating_sub(from)))
            .filter(|(t, copied)| t.as_secs() >= 30 && *copied > 0)
            .map(|(t, copied)| {
                let rate = copied as f64 / t.as_secs_f64();
                ((swap.total - swap.done) as f64 / rate) as u64
            });
        Some(ChangeStatus {
            member: member_name(swap.member),
            disk: swap.disk,
            done: swap.done,
            total: swap.total,
            seconds_left,
        })
    }

    fn tell_change(&self, step: SwapStep) {
        let (level, title, body) = match step {
            SwapStep::Copied => return,
            SwapStep::Ended { swap, why } => (
                Level::Warning,
                format!("{} still has its old disk", capital(swap.member)),
                format!(
                    "The change to {} ended before it was done: {why}. Nothing was lost.",
                    swap.disk.display()
                ),
            ),
            SwapStep::Done { swap, old } => {
                let name = member_name(swap.member);
                // The old disk's health is not the new one's.
                self.options.health.lock().unwrap().remove(&name);
                read_health(
                    &[(member_name(swap.member), swap.disk.clone())],
                    self.options,
                );
                self.disks.forget();
                let more = match swap.member {
                    _ if swap.total == swap.was => String::new(),
                    Member::Parity(_) => {
                        // A data disk is no larger than the smallest of them.
                        let most = self
                            .main
                            .array
                            .superblock()
                            .members
                            .iter()
                            .filter(|e| matches!(e.member, Member::Parity(_)))
                            .map(|e| e.data_region_bytes)
                            .min()
                            .unwrap_or(0);
                        if most < swap.total {
                            format!(
                                " Change the other parity disk too: data disks can be larger than \
                                 {} after that.",
                                human_bytes(most)
                            )
                        } else {
                            let room: Vec<String> = self
                                .main
                                .array
                                .growable()
                                .into_keys()
                                .map(member_name)
                                .collect();
                            let grow = match room.len() {
                                0 => String::new(),
                                1 => format!(
                                    " {} can use more of its disk: see Grow on its page.",
                                    capitalise_first(&room[0])
                                ),
                                _ => format!(
                                    " {} can use more of their disks: see Grow on their pages.",
                                    capitalise_first(&crate::names::list(&room))
                                ),
                            };
                            format!(
                                " Data disks of up to {} can be used now.{grow}",
                                human_bytes(most)
                            )
                        }
                    }
                    Member::Data(_) => format!(
                        " Its {} are there once the array was stopped and started: {} more.",
                        human_bytes(swap.total),
                        human_bytes(swap.total - swap.was)
                    ),
                };
                let kept = match swap.member {
                    Member::Data(_) => "still has its files as they were",
                    Member::Parity(_) => "is blank",
                };
                (
                    Level::Info,
                    format!("{} is on its new disk", capital(swap.member)),
                    format!(
                        "It is {} now. The old disk, {}, {kept}, and can be taken out.{more}",
                        swap.disk.display(),
                        old.display()
                    ),
                )
            }
        };
        // Told first: the note is on the stick, which may be slow.
        self.options.notifier.notify(level, title, body);
        self.options.changes.set(None);
    }
}

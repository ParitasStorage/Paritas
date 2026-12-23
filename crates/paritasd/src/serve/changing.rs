//! Changing a member's disk while the array is served (see
//! [`crate::runtime::Swap`]): one thread copies, and tells what came of it.

use super::*;
use crate::control::ChangeStatus;
use crate::notify::{Level, human_bytes};
use crate::runtime::SwapStep;

/// While the shares are busy, the copy rests this many times as long as a
/// range took it.
const BUSY_FACTOR: u32 = 2;

/// Copies as asked, until the array stops.
pub(super) fn run(shared: &Shared<'_>) {
    let array = shared.array;
    while !shared.finished.load(Ordering::SeqCst) {
        let Some(was) = array.swapping() else {
            thread::sleep(Duration::from_millis(500));
            continue;
        };
        // Bringing disks back, and rebuilding what is missing, comes first.
        if array.catching_up().is_some() || array.has_operations() {
            thread::sleep(Duration::from_secs(1));
            continue;
        }
        let began = Instant::now();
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
            thread::sleep((began.elapsed() * BUSY_FACTOR).min(Duration::from_secs(5)));
        }
    }
    // The array stops: nothing of it is kept, so it has to be begun again.
    if let Some(swap) = array.cancel_swap() {
        shared.options.notifier.notify(
            Level::Warning,
            format!("{} still has its old disk", capital(swap.member)),
            format!(
                "The array was stopped before everything was copied to {}. Start the change again \
                 (Storage › Assign Disks) once the array runs.",
                swap.disk.display()
            ),
        );
    }
}

/// `Disk 2`, `Parity P`.
fn capital(member: Member) -> String {
    let name = member_name(member);
    name[..1].to_uppercase() + &name[1..]
}

impl Shared<'_> {
    /// Starts changing a member's disk.
    pub(super) fn change_disk(
        &self,
        member: &str,
        disk: &Path,
        erase: bool,
    ) -> std::result::Result<String, String> {
        let member = parse_member(member)?;
        let members: Vec<PathBuf> = self.array.devices().into_iter().map(|(_, p)| p).collect();
        let cache = self.cache_disk();
        let disk = usable_disk(disk, erase, &members, cache.as_deref())?;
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
            .array
            .start_swap(member, dev)
            .map_err(|e| e.to_string())?;
        *self.change_began.lock().unwrap() = Some(Instant::now());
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
            "{} is being copied to {}; the old disk is used, and the array protected, until that \
             is done{more}",
            member_name(member),
            disk.display()
        );
        eprintln!("paritasd: {message}");
        Ok(message)
    }

    pub(super) fn cancel_change(&self) -> std::result::Result<String, String> {
        let swap = self.array.cancel_swap().ok_or("no disk is being changed")?;
        Ok(format!(
            "cancelled: {} keeps its old disk, and {} is blank",
            member_name(swap.member),
            swap.disk.display()
        ))
    }

    /// The change under way, for the status.
    pub(super) fn change_status(&self) -> Option<ChangeStatus> {
        let swap = self.array.swapping()?;
        let took = self.change_began.lock().unwrap().map(|b| b.elapsed());
        let seconds_left = took
            .filter(|t| t.as_secs() >= 30 && swap.done > 0)
            .map(|t| {
                let rate = swap.done as f64 / t.as_secs_f64();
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
                read_health(&[(swap.member, swap.disk.clone())], self.options);
                self.disks.forget();
                let more = match swap.member {
                    _ if swap.total == swap.was => String::new(),
                    Member::Parity(_) => {
                        // A data disk is no larger than the smallest of them.
                        let most = self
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
                            format!(
                                " Data disks of up to {} can be used now.",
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
        self.options.notifier.notify(level, title, body);
    }
}

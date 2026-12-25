//! What to tell about the work an array catches up on (see
//! [`Array::catch_up`]): disks brought back, and the resync after an
//! unclean stop. Shared by `paritas serve`, which does it in the
//! background, and the commands that start the array themselves.

use crate::names::capitalise as capitalise_first;
use crate::names::{list, member_name};
use crate::notify::{Level, human_bytes};
use crate::runtime::{Array, BroughtBack, Resynced};
use paritas_core::recovery::Member;

/// A notification to send: level, subject and body.
pub type Notice = (Level, String, String);

/// The notifications for the data disks that are larger from this start on,
/// and for those that should have been.
pub fn growth(report: &crate::runtime::StartReport) -> Vec<Notice> {
    let grown = report.grown.iter();
    let grown = grown.map(|&(m, was, now)| self::grown(m, was, now));
    let not = report.not_grown.iter().map(|(m, why)| not_grown(*m, why));
    grown.chain(not).collect()
}

fn not_grown(member: Member, why: &str) -> Notice {
    let name = capitalise_first(&member_name(member));
    (
        Level::Warning,
        format!("{name} is not larger"),
        format!(
            "The rest of its disk was ready, but is not used: {why}. Nothing was lost, and \
             {name} is as it was."
        ),
    )
}

fn grown(member: Member, was: u64, now: u64) -> Notice {
    (
        Level::Info,
        format!("{} is larger", capitalise_first(&member_name(member))),
        format!(
            "It has {} instead of {}. Its filesystem grows into the rest as it is mounted.",
            human_bytes(now),
            human_bytes(was)
        ),
    )
}

/// The notification for members brought back, and a line for each member
/// that could not be.
pub fn brought_back(done: &BroughtBack, unit: u64) -> (Option<Notice>, Vec<String>) {
    let names: Vec<String> = done.members.iter().map(|m| member_name(*m)).collect();
    let notice = (!names.is_empty()).then(|| {
        let list = list(&names);
        let gone = if names.len() == 1 {
            "it was gone"
        } else {
            "they were gone"
        };
        let rebuilt = match (done.rebuilt, done.accepted) {
            (0, 0) => format!("Nothing had changed while {gone}, so nothing needed rebuilding."),
            (0, _) => String::new(),
            (n, _) => format!(
                "Only what changed while {gone} was rebuilt ({}).",
                human_bytes(n * unit)
            ),
        };
        let (level, accepted) = if done.accepted == 0 {
            (Level::Info, String::new())
        } else {
            (
                Level::Warning,
                format!(
                    "{}In {} too many disks were out of date at once to rebuild them: \
                     the disks were taken as they were and parity recomputed, so \
                     anything written there while they were missing is lost. Check \
                     the files most recently written, and the disks' filesystems \
                     (Filesystem on each disk's page, or paritas fsck).",
                    if rebuilt.is_empty() { "" } else { " " },
                    human_bytes(done.accepted * unit)
                ),
            )
        };
        (
            level,
            format!(
                "{} {} back",
                capitalise_first(&list),
                if names.len() == 1 { "is" } else { "are" }
            ),
            format!("{rebuilt}{accepted}"),
        )
    });
    let left = done
        .left
        .iter()
        .map(|m| {
            format!(
                "{} could not be brought back yet: parts of it cannot be rebuilt or checked \
                 while other disks are missing. It is tried again once another is back",
                member_name(*m)
            )
        })
        .collect();
    (notice, left)
}

/// The notification that the array was not stopped cleanly.
fn unclean(done: &Resynced, parity: bool) -> Notice {
    let skipped = if done.found.skipped.is_empty() {
        String::new()
    } else {
        format!(
            ", {} range(s) could not be checked",
            done.found.skipped.len()
        )
    };
    let what = if !parity {
        "What was being written then may not be whole.".to_string()
    } else {
        let what = if done.bitmap_lost {
            "No record of the writes survived, so all parity was checked".to_string()
        } else {
            format!(
                "The {} region(s) being written were checked",
                done.dirty_regions
            )
        };
        format!(
            "{what}: {} parity byte(s) corrected{skipped}.",
            done.found.mismatched
        )
    };
    (
        Level::Warning,
        "The array was not stopped cleanly".to_string(),
        format!(
            "Power was lost, the system crashed, or the server ended without stopping the \
             array. {what}"
        ),
    )
}

/// The notifications for a finished resync: after an unclean stop, and if
/// parity is still in doubt because a data disk is missing.
pub fn resynced(done: &Resynced, array: &Array) -> Vec<Notice> {
    let mut notices = Vec::new();
    if done.unclean {
        notices.push(unclean(done, array.superblock().has_parity()));
    }
    let left = done.doubted_after;
    if done.doubted_before > 0 && left == 0 {
        notices.push((
            Level::Info,
            "Parity is no longer in doubt".to_string(),
            format!(
                "Where a crash had left it in doubt while a disk was missing ({}), it was made \
                 anew from the data: {} byte(s) corrected.",
                human_bytes(done.doubted_before),
                done.found.mismatched
            ),
        ));
    }
    let unavailable = array.health().unavailable_data;
    if left > 0 && !unavailable.is_empty() {
        let missing: Vec<String> = unavailable
            .iter()
            .map(|&slot| member_name(Member::Data(slot)))
            .collect();
        let one = missing.len() == 1;
        let list = list(&missing);
        notices.push((
            Level::Warning,
            "Parity is in doubt after a crash".to_string(),
            format!(
                "The array crashed while {list} {} missing, so parity could not be \
                 recomputed in {}: a write may have been under way there. Until {} back, \
                 {list}'s data there, read from parity, may be wrong; when {} back it is put \
                 right. Replacing {} instead rebuilds {} as parity has it.",
                if one { "was" } else { "were" },
                human_bytes(left),
                if one {
                    "its disk is"
                } else {
                    "their disks are"
                },
                if one { "it is" } else { "they are" },
                if one { "it" } else { "them" },
                if one { "it" } else { "them" },
            ),
        ));
    }
    notices
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unclean_stop_in_words() {
        let done = Resynced {
            unclean: true,
            dirty_regions: 3,
            ..Resynced::default()
        };
        let (_, _, body) = unclean(&done, true);
        assert!(
            body.ends_with(
                "The 3 region(s) being written were checked: 0 parity byte(s) corrected."
            )
        );
        // Nothing is said of parity where there is none.
        let (_, _, body) = unclean(&done, false);
        assert!(body.ends_with("may not be whole.") && !body.contains("parity"));
    }
}

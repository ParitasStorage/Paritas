//! `paritas checksums`: finding silent damage.

use crate::machines::ask;
use crate::{CmdResult, ago, done, human};
use clap::Subcommand;
use paritasd::control::{Request, Response};
use paritasd::sums::{SumsInfo, Wrong};

#[derive(Subcommand)]
pub enum SumsCommand {
    /// Show when the files were compared last, how far it is now, and the
    /// damaged ones.
    Show,
    /// Compare them now, one disk at a time, giving way to all else.
    Start,
    /// Pause it.
    Pause,
    /// Go on.
    Resume,
    /// End it: the next time it goes on from there.
    Cancel,
    /// Compare them every so many days (7 to 365); 0 for never.
    Every {
        /// The days.
        days: u32,
    },
    /// Repair a damaged file from parity and the other disks. It is written
    /// only if that gives its old contents back, which its checksum tells.
    Mend {
        /// The file, as "show" names it.
        file: String,
    },
    /// Take a file as it is now, though its contents changed: it is right.
    Accept {
        /// The file, as "show" names it.
        file: String,
    },
}

/// `paritas checksums`.
pub fn sums_cmd(action: SumsCommand) -> CmdResult {
    let act = |action: &str, every_days, path| {
        done(ask(Request::ChecksumsAct {
            action: action.into(),
            every_days,
            path,
        })?)
    };
    match action {
        SumsCommand::Show => match ask(Request::Checksums)? {
            Response::Checksums(info) => {
                show(&info);
                Ok(())
            }
            Response::Error(e) => Err(e.into()),
            _ => Err("unexpected answer from paritas serve".into()),
        },
        SumsCommand::Start => act("start", None, None),
        SumsCommand::Pause => act("pause", None, None),
        SumsCommand::Resume => act("resume", None, None),
        SumsCommand::Cancel => act("cancel", None, None),
        SumsCommand::Every { days } => act("schedule", Some(days), None),
        SumsCommand::Mend { file } => act("mend", None, Some(file)),
        SumsCommand::Accept { file } => act("accept", None, Some(file)),
    }
}

fn show(i: &SumsInfo) {
    if let Some(r) = &i.running {
        let at = r.disk.map(|d| format!(", at disk {}", d + 1));
        let how = match (&r.waiting, r.paused) {
            (_, true) => " (paused)".into(),
            (Some(why), _) => format!(" (waiting: {why})"),
            _ => String::new(),
        };
        println!(
            "comparing  {} of about {}{}{how}",
            human(r.bytes),
            human(r.total.max(r.bytes)),
            at.unwrap_or_default()
        );
    }
    match &i.last {
        Some(l) => println!(
            "last       {}: {} as they were, {} new or changed, {} damaged",
            ago(l.at),
            l.counts.same,
            l.counts.new,
            l.damaged
        ),
        None => println!("last       never"),
    }
    match i.every_days {
        0 => println!("schedule   never"),
        n => println!("schedule   every {n} days"),
    }
    for d in &i.damaged {
        let how = match d.wrong {
            Wrong::Changed => "damaged",
            Wrong::Unsteady => "reads differently each time",
            Wrong::Unreadable => "cannot be read",
        };
        println!("{how}: {}", d.path);
        if d.mending {
            println!("  it is being repaired from parity");
        }
        if let Some(why) = &d.not_mended {
            println!("  not repaired: {why}");
        }
    }
    if i.more_damaged {
        println!("and more");
    }
}

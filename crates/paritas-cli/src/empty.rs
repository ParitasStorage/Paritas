//! `paritas empty`: moving all the files off a data disk.

use crate::{CmdResult, ask_server, capitalise_first, done, human};
use clap::Subcommand;
use paritasd::control::{Request, Response};
use paritasd::empty::{EmptyStatus, Phase};
use std::time::Duration;

#[derive(Subcommand)]
pub enum EmptyCommand {
    /// See what emptying a disk would move, and where to. Moves nothing.
    Plan {
        /// The data disk, such as disk3.
        disk: String,
        /// A disk its files may go to. Repeat for more; without it, any
        /// other data disk.
        #[arg(long)]
        to: Vec<String>,
        /// How a disk is chosen for each file; without it, as its share
        /// places new files.
        #[arg(long, value_parser = ["most-free", "fill-up", "least-used"])]
        order: Option<String>,
    },
    /// Do what was planned, in the background: the disk gets no new files,
    /// and its files are moved to the others. After files were left, try
    /// them again.
    Start,
    /// Show the plan, or how far it is.
    Show,
    /// Stop emptying the disk, drop the plan, or use an emptied disk again.
    Stop,
}

pub fn empty_cmd(action: EmptyCommand) -> CmdResult {
    let ask = |action: &str, disk, to, order| -> CmdResult {
        let action = action.to_string();
        match ask_server(&Request::Empty {
            action,
            disk,
            to,
            order,
        })? {
            Some(r) => done(r),
            None => Err(NOT_SERVED.into()),
        }
    };
    match action {
        EmptyCommand::Plan { disk, to, order } => {
            ask("plan", Some(disk), to, order)?;
            loop {
                std::thread::sleep(Duration::from_millis(300));
                match state()? {
                    None => return Err("the plan was dropped".into()),
                    Some(s) if s.phase == Phase::Planning => {}
                    Some(s) => {
                        print(&s);
                        if s.phase == Phase::Planned && !s.plan.problems.is_empty() {
                            return Err(format!("{} cannot be emptied yet", s.disk).into());
                        }
                        println!("nothing was moved yet: `paritas empty start` does it");
                        return Ok(());
                    }
                }
            }
        }
        EmptyCommand::Start => ask("start", None, Vec::new(), None),
        EmptyCommand::Stop => ask("stop", None, Vec::new(), None),
        EmptyCommand::Show => {
            match state()? {
                Some(s) => print(&s),
                None => println!("no disk is being emptied"),
            }
            Ok(())
        }
    }
}

pub fn remove_cmd(disk: String, with_files: bool, yes: bool) -> CmdResult {
    let member = paritasd::names::member_name(paritasd::names::parse_member(&disk)?);
    if !yes {
        use std::io::{BufRead, IsTerminal, Write};
        if !std::io::stdin().is_terminal() {
            return Err("not asking without a terminal: pass --yes to take it out".into());
        }
        let word = member.replace(' ', "");
        println!(
            "{} leaves the array, and the space it gave with it.",
            capitalise_first(&member)
        );
        if with_files {
            println!(
                "Files still on it leave the shares too. If it is missing, they are lost: only \
                 parity still has them."
            );
        }
        print!("Type {word} to take it out: ");
        std::io::stdout().flush()?;
        let mut answer = String::new();
        std::io::stdin().lock().read_line(&mut answer)?;
        if answer.trim() != word {
            return Err("not taken out".into());
        }
    }
    match ask_server(&Request::TakeOut { disk, with_files })? {
        Some(r) => done(r),
        None => Err("taking a disk out needs the array served: start `paritas serve` first".into()),
    }
}

const NOT_SERVED: &str = "emptying a disk needs the array served: start `paritas serve` first";

fn state() -> Result<Option<EmptyStatus>, Box<dyn std::error::Error>> {
    match ask_server(&Request::Status)? {
        Some(Response::Status(s)) => Ok(s.emptying.map(|e| *e)),
        Some(Response::Stopped(_)) => {
            Err("the array is stopped: start it (paritas start) first".into())
        }
        Some(Response::Error(e)) => Err(e.into()),
        Some(_) => Err("an answer that was not expected".into()),
        None => Err(NOT_SERVED.into()),
    }
}

fn print(s: &EmptyStatus) {
    for line in describe(s) {
        println!("{line}");
    }
}

/// How the emptying of a disk stands, a line at a time.
pub fn describe(s: &EmptyStatus) -> Vec<String> {
    let mut out = Vec::new();
    let disk = capitalise_first(&s.disk);
    let moved = format!("{} file(s) ({}) moved", s.files, human(s.bytes));
    let list = |out: &mut Vec<String>, items: &[String]| {
        out.extend(items.iter().map(|i| format!("  {i}")));
    };
    match s.phase {
        Phase::Planning => out.push(format!("counting the files on {}", s.disk)),
        Phase::Planned => {
            out.push(format!(
                "{disk}: {} file(s), {}, to move",
                s.plan.files,
                human(s.plan.bytes)
            ));
            for share in &s.plan.shares {
                let to: Vec<String> = share
                    .to
                    .iter()
                    .map(|(disk, bytes)| format!("{disk} ({})", human(*bytes)))
                    .collect();
                out.push(format!(
                    "  {}: {} file(s), {}, to {}",
                    share.share,
                    share.files,
                    human(share.bytes),
                    if to.is_empty() {
                        "nowhere".into()
                    } else {
                        to.join(", ")
                    }
                ));
            }
            if !s.plan.stays.is_empty() {
                out.push(format!(
                    "left on the disk, outside the shares: {}",
                    s.plan.stays.join(", ")
                ));
            }
            if !s.plan.problems.is_empty() {
                out.push("in the way:".into());
                list(&mut out, &s.plan.problems);
            }
        }
        Phase::Moving => {
            out.push(format!(
                "{disk} is being emptied: {moved} of {} ({})",
                s.plan.files,
                human(s.plan.bytes)
            ));
            if let Some(w) = &s.waiting {
                out.push(format!("waiting: {w}"));
            } else if let Some(c) = &s.current {
                out.push(format!("moving {c}"));
            }
        }
        Phase::Left => {
            out.push(format!("{disk}: {moved}, {} left on it:", s.left_count));
            list(&mut out, &s.left);
            if s.left_count > s.left.len() as u64 {
                out.push(format!("  and {} more", s.left_count - s.left.len() as u64));
            }
            out.push(
                "`paritas empty start` tries again, `paritas empty stop` uses it again".into(),
            );
        }
        Phase::Empty => {
            out.push(format!("{disk} is empty: {moved}. It gets no new files"));
            out.push(format!(
                "`paritas remove {}` takes it out of the array, `paritas empty stop` uses it \
                 again",
                s.disk.replace(' ', "")
            ));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_stage_in_words() {
        let mut s = EmptyStatus::new("u".into(), 2, vec![], None);
        s.plan.files = 10;
        s.plan.bytes = 5 << 30;
        s.plan.problems = vec!["the files do not fit".into()];
        s.phase = Phase::Planned;
        let text = describe(&s).join("\n");
        assert!(text.contains("Disk 3: 10 file(s), 5.0 GiB, to move"));
        assert!(text.contains("in the way:\n  the files do not fit"));
        s.phase = Phase::Moving;
        s.waiting = Some("the cache's mover is running".into());
        assert!(describe(&s)[1].starts_with("waiting: the cache's"));
        s.phase = Phase::Left;
        for i in 0..25 {
            s.leave(format!("media/{i}: in use"));
        }
        assert!(describe(&s).contains(&"  and 5 more".to_string()));
        s.phase = Phase::Empty;
        assert!(describe(&s)[0].starts_with("Disk 3 is empty"));
    }
}

//! `paritas undelete`: getting deleted files back.

use crate::machines::ask;
use crate::{CmdResult, done, human};
use clap::Subcommand;
use paritasd::control::{Request, Response};
use paritasd::undelete::{Act, UndeletePage};

#[derive(Subcommand)]
pub enum UndeleteCommand {
    /// Look for deleted files on a disk. Stop writing to it first: each new
    /// file may overwrite a deleted one.
    Find {
        /// The disk, as status names it: disk1.
        disk: String,
        /// Look through all free room, too: for folders that were deleted
        /// whole. It takes as long as reading it.
        #[arg(long)]
        thorough: bool,
    },
    /// List what was found, and how far it is.
    Show {
        /// Only those with these words in their paths.
        words: Vec<String>,
    },
    /// Bring files back: to the folder "Recovered Files" of a share, on
    /// another disk.
    Restore {
        /// The share they are written to.
        #[arg(long)]
        to: String,
        /// Those too that were written over in part.
        #[arg(long)]
        damaged: bool,
        /// Only those with these words in their paths.
        words: Vec<String>,
    },
    /// End the search, or the bringing back.
    Stop,
    /// Forget what was found.
    Forget,
}

fn page(filter: &str) -> Result<UndeletePage, Box<dyn std::error::Error>> {
    let filter = filter.to_owned();
    match ask(Request::Undelete { filter })? {
        Response::Undelete(page) => Ok(*page),
        Response::Error(why) => Err(why.into()),
        _ => Err("unexpected answer from paritas serve".into()),
    }
}

/// Waits for the end, saying how far it is.
fn wait() -> Result<UndeletePage, Box<dyn std::error::Error>> {
    let mut said = None;
    loop {
        std::thread::sleep(std::time::Duration::from_millis(500));
        let page = page("")?;
        if page.info.running.is_none() {
            return match page.info.error {
                Some(why) => Err(why.into()),
                None => Ok(page),
            };
        }
        if page.info.percent / 10 != said.unwrap_or(u8::MAX) {
            said = Some(page.info.percent / 10);
            println!("{} %", page.info.percent);
        }
    }
}

/// `paritas undelete`.
pub fn undelete_cmd(action: UndeleteCommand) -> CmdResult {
    let act = |act| done(ask(Request::UndeleteAct { act })?);
    match action {
        UndeleteCommand::Find { disk, thorough } => {
            act(Act::Find { disk, thorough })?;
            let info = wait()?.info;
            println!(
                "{} deleted file(s) found, {}; {} of them whole",
                info.found,
                human(info.bytes),
                info.whole
            );
            if !thorough {
                println!("a folder that was deleted whole may need --thorough");
            }
            println!("paritas undelete show lists them, paritas undelete restore brings them back");
            Ok(())
        }
        UndeleteCommand::Show { words } => {
            let page = page(&words.join(" "))?;
            for f in &page.files {
                let whole = match (f.overwritten, f.cut) {
                    (0, false) => "whole".to_owned(),
                    (0, true) => "perhaps not all of it".to_owned(),
                    (n, _) => format!("{} written over", human(n)),
                };
                let bytes = human(f.size.unwrap_or(f.bytes));
                println!("{}  {bytes}, {whole}", f.shown());
            }
            if page.matching > page.files.len() as u64 {
                println!("and {} more", page.matching - page.files.len() as u64);
            }
            let info = page.info;
            match (info.running, info.error, info.disk) {
                (Some(what), ..) => println!("the {what} is at {} %", info.percent),
                (_, Some(why), _) => println!("it ended early: {why}"),
                (_, _, Some(disk)) => println!("{} found on {disk}", info.found),
                _ => println!("nothing was looked for yet: paritas undelete find disk1"),
            }
            Ok(())
        }
        UndeleteCommand::Restore { to, damaged, words } => {
            act(Act::Restore {
                inodes: Vec::new(),
                filter: words.join(" "),
                share: to,
                damaged,
            })?;
            let info = wait()?.info;
            for line in &info.failed {
                println!("not brought back: {line}");
            }
            println!(
                "{} brought back, to {}",
                info.restored,
                info.to.unwrap_or_default()
            );
            Ok(())
        }
        UndeleteCommand::Stop => act(Act::Stop),
        UndeleteCommand::Forget => act(Act::Forget),
    }
}

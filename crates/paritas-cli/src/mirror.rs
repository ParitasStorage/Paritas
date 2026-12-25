//! `paritas mirror`: Mirror Backup.

use crate::machines::ask;
use crate::{CmdResult, done};
use clap::Subcommand;
use paritasd::control::{Request, Response};
use paritasd::mirror_backup::receiving::{self, ReceivingInfo};

#[derive(Subcommand)]
pub enum MirrorCommand {
    /// Take in the copies of other servers: encrypted there, this one cannot
    /// read them.
    Receive {
        #[command(subcommand)]
        action: ReceiveCommand,
    },
}

#[derive(Subcommand)]
pub enum ReceiveCommand {
    /// Show whether copies are taken in, where they are kept, and who sends.
    Show,
    /// Take copies in, or change where they are kept; what is not given stays.
    On {
        /// The share they are kept in.
        #[arg(long)]
        share: Option<String>,
        /// The room for all of them together, in GiB; 0 for no limit.
        #[arg(long, value_name = "GIB")]
        room: Option<u64>,
    },
    /// Take no more copies in; those that are there stay.
    Off,
    /// Invite a server: prints a text to give to it, which is good for a day
    /// until it is used, and for one server. Who has it can send copies here.
    Invite {
        /// What the other server is to be called here, such as "Ann's".
        name: String,
    },
    /// Let a server send no more; its copies stay.
    End {
        /// Its name, as shown.
        name: String,
        /// Delete its copies too.
        #[arg(long)]
        delete: bool,
        /// Do not ask before deleting.
        #[arg(long)]
        yes: bool,
    },
}

/// Copies of other servers, for `paritas serve`.
#[cfg(target_os = "linux")]
pub fn serve_receiving() -> receiving::Receiving {
    let config = crate::machines::managed().then(|| receiving::DEFAULT_CONFIG.into());
    receiving::Receiving::new(config)
}

fn info() -> Result<ReceivingInfo, Box<dyn std::error::Error>> {
    match ask(Request::MirrorReceiving)? {
        Response::MirrorReceiving(info) => Ok(info),
        Response::Error(e) => Err(e.into()),
        _ => Err("unexpected answer from paritas serve".into()),
    }
}

/// `paritas mirror`.
pub fn mirror_cmd(action: MirrorCommand) -> CmdResult {
    let MirrorCommand::Receive { action } = action;
    match action {
        ReceiveCommand::Show => {
            show(&info()?);
            Ok(())
        }
        ReceiveCommand::On { share, room } => {
            let mut settings = info()?.settings;
            settings.enabled = true;
            settings.share = share.unwrap_or(settings.share);
            if let Some(room) = room {
                settings.room = Some(room).filter(|r| *r > 0);
            }
            done(ask(Request::SetMirrorReceiving { settings })?)
        }
        ReceiveCommand::Off => {
            let mut settings = info()?.settings;
            settings.enabled = false;
            done(ask(Request::SetMirrorReceiving { settings })?)
        }
        ReceiveCommand::Invite { name } => match ask(Request::InviteMirror { label: name })? {
            Response::MirrorInvitation(text) => {
                println!("{text}");
                eprintln!(
                    "\nGive this to the other server, in a way that nobody else reads. It is \
                     good for a day, and shown this once."
                );
                Ok(())
            }
            other => done(other),
        },
        ReceiveCommand::End { name, delete, yes } => {
            let senders = info()?.senders;
            let mut called = senders.iter().filter(|s| s.name == name || s.label == name);
            let sender = called
                .next()
                .ok_or_else(|| format!("no server called {name} sends here"))?;
            if called.next().is_some() {
                return Err(format!(
                    "more than one is called {name}: give the login shown beside it"
                )
                .into());
            }
            if delete && !yes {
                return Err(format!(
                    "this deletes every copy that {} sent, which may be the last there is: add \
                     --yes if that is meant",
                    sender.label
                )
                .into());
            }
            let name = sender.name.clone();
            done(ask(Request::EndMirror { name, delete })?)
        }
    }
}

fn show(i: &ReceivingInfo) {
    let s = &i.settings;
    println!(
        "copies     {}",
        match (s.enabled, i.running) {
            (true, true) => "are taken in",
            (true, false) => "are not taken in now",
            _ => "of other servers are not taken in",
        }
    );
    if let Some(why) = &i.error {
        println!("error      {why}");
    }
    if s.enabled {
        println!("share      {}", s.share);
        match s.room {
            Some(r) => println!("room       {r} GiB for all together"),
            None => println!("room       what the share has"),
        }
    }
    for x in &i.senders {
        println!(
            "server     {}  {}  {}",
            x.label,
            x.name,
            if x.used { "sends here" } else { "invited" }
        );
    }
}

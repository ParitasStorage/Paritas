//! `paritas mirror`: Mirror Backup.

use crate::machines::ask;
use crate::{CmdResult, done};
use clap::Subcommand;
use paritasd::control::{Request, Response};
use paritasd::mirror_backup::receiving::ReceivingInfo;
use paritasd::mirror_backup::sending::{Copy, SendingInfo};
#[cfg(target_os = "linux")]
use paritasd::mirror_backup::{receiving, sending};
use paritasd::plans::Ended;
use paritasd::snapshots::Keep;

#[derive(Subcommand)]
pub enum MirrorCommand {
    /// Show the servers this one sends copies to, and how that goes.
    Show,
    /// The key the copies are encrypted with. Without it nobody can read them,
    /// not even you: write it down, and keep it somewhere else than here.
    Key {
        /// Type the key in, from the paper: as proof that it is there, or on a
        /// new server, to read the copies of an earlier one. It is read from
        /// standard input.
        #[arg(long)]
        enter: bool,
    },
    /// Accept another server's invitation, read from standard input.
    Accept,
    /// Send nothing more to a server, and forget it. The copies there stay.
    Forget {
        /// Its name, as shown.
        server: String,
    },
    /// Send a share to a server on a schedule, or change that; what is not
    /// given stays.
    Send {
        /// The share.
        share: String,
        /// The server, if there is more than one.
        #[arg(long, value_name = "SERVER")]
        to: Option<String>,
        /// The time of day (02:00).
        #[arg(long, value_name = "HH:MM")]
        at: Option<String>,
        /// The days: mon, tue, wed, thu, fri, sat, sun, with commas between,
        /// or "every".
        #[arg(long)]
        days: Option<String>,
        /// The most it may send, in KiB a second; 0 for no limit.
        #[arg(long, value_name = "KIB")]
        limit: Option<u32>,
        /// Send it now too.
        #[arg(long)]
        now: bool,
        /// Which versions stay there, where the other server lets old ones be
        /// removed: one for each of the last so many hours, days, weeks and
        /// months, such as "daily=30,weekly=12,monthly=24"; "all" for all.
        #[arg(long, value_name = "RULE")]
        keep: Option<String>,
        /// Let it wait, or go on (`--pause false`).
        #[arg(long, value_name = "BOOL", num_args = 0..=1, default_missing_value = "true")]
        pause: Option<bool>,
        /// Send it no more. The copies there stay.
        #[arg(long, conflicts_with_all = ["at", "days", "limit", "keep", "now", "pause"])]
        stop: bool,
    },
    /// Get files back from a server, into a new folder of a share here. Nothing
    /// that is there is overwritten.
    Restore {
        /// The version, as `paritas mirror versions` names it.
        version: String,
        /// The share the new folder is made in.
        #[arg(long, value_name = "SHARE")]
        into: String,
        /// Only this file or folder of it.
        #[arg(long)]
        path: Option<String>,
        /// The server, if there is more than one.
        #[arg(long, value_name = "SERVER")]
        from: Option<String>,
    },
    /// List the versions a server has, of a share or of every one.
    Versions {
        /// The share.
        share: Option<String>,
        /// The server, if there is more than one.
        #[arg(long, value_name = "SERVER")]
        to: Option<String>,
    },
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
        /// It takes the place of a server that sent here before and was lost:
        /// that one's name or login, as shown. With its key, the new server
        /// can read what the lost one sent.
        #[arg(long, value_name = "SERVER")]
        instead_of: Option<String>,
        /// Keep all it sends for good. Otherwise it may remove its old copies
        /// once a month, and the state before is kept for that month.
        #[arg(long)]
        keep_all: bool,
    },
    /// Let a server remove its old copies once a month, or not.
    RemoveOld {
        /// Its name, as shown.
        name: String,
        /// true or false.
        #[arg(action = clap::ArgAction::Set)]
        allowed: bool,
    },
    /// Much of a server's copies was removed, and it did not mean that: bring
    /// them back as they were before. It removes nothing any more after that.
    BringBack {
        /// Its name, as shown.
        name: String,
    },
    /// Much of a server's copies was removed, and that was right.
    ThatIsRight {
        /// Its name, as shown.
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

/// Copies to other servers, for `paritas serve`.
#[cfg(target_os = "linux")]
pub fn serve_sending(past: std::path::PathBuf) -> sending::Sending {
    match crate::machines::managed() {
        true => sending::Sending::new(Some(sending::DEFAULT_CONFIG.into()), Some(past)),
        false => sending::Sending::default(),
    }
}

const DAYS: [&str; 7] = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];

/// Days as typed, 0 for Monday; none for every day.
fn days(text: &str) -> Result<Vec<u8>, String> {
    if text == "every" {
        return Ok(Vec::new());
    }
    text.split(',')
        .map(|d| {
            let d = d.trim().to_lowercase();
            let at = DAYS.iter().position(|n| d.starts_with(n));
            at.map(|n| n as u8)
                .ok_or_else(|| format!("there is no day {d:?}: use mon, tue, … or every"))
        })
        .collect()
}

fn sending_info() -> Result<SendingInfo, Box<dyn std::error::Error>> {
    match ask(Request::MirrorSending)? {
        Response::MirrorSending(info) => Ok(info),
        Response::Error(e) => Err(e.into()),
        _ => Err("unexpected answer from paritas serve".into()),
    }
}

/// The login of the server called `server`, or of the only one.
fn login_of(info: &SendingInfo, server: Option<&str>) -> Result<String, String> {
    let mut called = info
        .servers
        .iter()
        .filter(|s| server.is_none_or(|n| s.name == n || s.label == n));
    match (called.next(), called.next(), server) {
        (Some(s), None, _) => Ok(s.name.clone()),
        (Some(_), Some(_), None) => Err("there is more than one server: say which (--to)".into()),
        (Some(_), Some(_), Some(n)) => Err(format!(
            "more than one is called {n}: give the login shown beside it"
        )),
        (None, _, Some(n)) => Err(format!("nothing is sent to a server called {n}")),
        (None, _, None) => Err(
            "no server takes copies yet: accept an invitation first (paritas mirror accept)".into(),
        ),
    }
}

/// All that is typed or piped in.
fn typed(what: &str) -> Result<String, Box<dyn std::error::Error>> {
    use std::io::{IsTerminal, Read};
    let mut text = String::new();
    if std::io::stdin().is_terminal() {
        eprintln!("{what}, then press Enter twice:");
        // To an empty line: a mail may have broken it into several.
        while std::io::stdin().read_line(&mut text)? > 1 {}
    } else {
        std::io::stdin().take(16 * 1024).read_to_string(&mut text)?;
    }
    Ok(text)
}

fn show_sending(i: &SendingInfo) {
    match (i.key, i.key_noted) {
        (false, _) => println!("key        none yet: it is made with the first server"),
        (true, false) => println!(
            "key        not typed back yet: nothing is sent before that (paritas mirror key)"
        ),
        (true, true) => println!("key        written down, as you said"),
    }
    if i.servers.is_empty() {
        println!("server     none: accept an invitation (paritas mirror accept)");
    }
    for s in &i.servers {
        println!("server     {}  {}", s.label, s.name);
    }
    for c in &i.copies {
        let to = i.servers.iter().find(|s| s.name == c.copy.to);
        let days = match c.copy.days.as_slice() {
            [] => "every day".to_string(),
            some => some
                .iter()
                .filter_map(|d| DAYS.get(usize::from(*d)))
                .copied()
                .collect::<Vec<_>>()
                .join(","),
        };
        let state = match (c.running, c.copy.paused) {
            (true, _) => "is being sent",
            (_, true) => "waits",
            _ => "",
        };
        println!(
            "share      {}  to {}, {days} at {}  {state}",
            c.copy.share,
            to.map_or("?", |s| s.label.as_str()),
            c.copy.at
        );
        if let Some(r) = c.runs.first() {
            let how = match r.result {
                Ended::Done => "sent",
                Ended::Failed => "failed",
                Ended::Cancelled => "cancelled",
                Ended::CutShort => "cut short",
            };
            println!("           last {how}: {}", r.message);
        }
    }
}

fn send(
    share: String,
    to: Option<&str>,
    change: impl FnOnce(&mut Copy) -> Result<(), String>,
    now: bool,
) -> CmdResult {
    let info = sending_info()?;
    let to = login_of(&info, to)?;
    let old = info
        .copies
        .iter()
        .find(|c| c.copy.share == share && c.copy.to == to);
    let mut copy = old.map_or_else(
        || Copy {
            share: share.clone(),
            to: to.clone(),
            at: "02:00".into(),
            keep: Keep {
                daily: 30,
                weekly: 12,
                monthly: 24,
                ..Keep::default()
            },
            ..Copy::default()
        },
        |c| c.copy.clone(),
    );
    change(&mut copy)?;
    // Only to send it now, nothing has to change.
    if old.is_none_or(|c| c.copy != copy) {
        done(ask(Request::SaveMirrorCopy { copy })?)?;
    }
    if now {
        done(ask(Request::SendMirrorCopy { share, to })?)?;
        println!("`paritas mirror show` says how it went");
    }
    Ok(())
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
    let action = match action {
        MirrorCommand::Receive { action } => action,
        MirrorCommand::Show => {
            show_sending(&sending_info()?);
            return Ok(());
        }
        MirrorCommand::Key { enter: true } => {
            let key = typed("type the key from the paper")?;
            return done(ask(Request::EnterMirrorKey { key })?);
        }
        MirrorCommand::Key { enter: false } => {
            return match ask(Request::MirrorKey)? {
                Response::MirrorKey(key) => {
                    println!("{key}");
                    eprintln!(
                        "\nWithout this key nobody can read the copies, not even you. Write it down \
                         exactly as shown, in capitals and with the hyphens, \
                         keep it somewhere else than this server, and then type it in: paritas mirror \
                         key --enter"
                    );
                    Ok(())
                }
                other => done(other),
            };
        }
        MirrorCommand::Accept => {
            let invitation = typed("paste the other server's invitation")?;
            done(ask(Request::AcceptMirror { invitation })?)?;
            if !sending_info()?.key_noted {
                println!("next, write down the key: paritas mirror key");
            }
            return Ok(());
        }
        MirrorCommand::Forget { server } => {
            let name = login_of(&sending_info()?, Some(&server))?;
            return done(ask(Request::ForgetMirror { name })?);
        }
        MirrorCommand::Send {
            share,
            to,
            stop: true,
            ..
        } => {
            let to = login_of(&sending_info()?, to.as_deref())?;
            return done(ask(Request::ForgetMirrorCopy { share, to })?);
        }
        MirrorCommand::Send {
            share,
            to,
            at,
            days: on,
            limit,
            keep,
            now,
            pause,
            stop: false,
        } => {
            let change = |c: &mut Copy| {
                c.at = at.unwrap_or(std::mem::take(&mut c.at));
                if let Some(on) = on {
                    c.days = days(&on)?;
                }
                if let Some(l) = limit {
                    c.limit = Some(l).filter(|l| *l > 0);
                }
                if let Some(rule) = keep {
                    c.keep = match rule.as_str() {
                        "all" => Default::default(),
                        rule => crate::parse_snapshots(rule)?,
                    };
                }
                c.paused = pause.unwrap_or(c.paused);
                Ok(())
            };
            return send(share, to.as_deref(), change, now);
        }
        MirrorCommand::Restore {
            version,
            into,
            path,
            from,
        } => {
            let to = login_of(&sending_info()?, from.as_deref())?;
            done(ask(Request::RestoreMirror {
                to,
                version,
                path: path.unwrap_or_default(),
                into,
            })?)?;
            println!("the File Explorer on the web page shows how far it is");
            return Ok(());
        }
        MirrorCommand::Versions { share, to } => {
            let to = login_of(&sending_info()?, to.as_deref())?;
            return match ask(Request::MirrorVersions { share, to })? {
                Response::MirrorVersions(all) => {
                    for v in all {
                        println!(
                            "{}  {}  {}  {}{} files, {}",
                            v.id,
                            v.share,
                            v.time.get(..16).unwrap_or(&v.time).replace('T', " "),
                            if v.part { "a part: " } else { "" },
                            v.files,
                            paritasd::notify::human_bytes(v.bytes)
                        );
                    }
                    Ok(())
                }
                other => done(other),
            };
        }
    };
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
        ReceiveCommand::Invite {
            name,
            instead_of,
            keep_all,
        } => {
            let again = match instead_of {
                Some(old) => Some(sender_called(&info()?, &old)?),
                None => None,
            };
            match ask(Request::InviteMirror {
                label: name,
                again,
                removes: !keep_all,
            })? {
                Response::MirrorInvitation(text) => {
                    println!("{text}");
                    eprintln!(
                        "\nGive this to the other server, in a way that nobody else reads. It is \
                         good for a day, and shown this once."
                    );
                    Ok(())
                }
                other => done(other),
            }
        }
        ReceiveCommand::RemoveOld { name, allowed } => {
            let name = sender_called(&info()?, &name)?;
            let removes = allowed;
            done(ask(Request::LetMirrorRemove { name, removes })?)
        }
        ReceiveCommand::BringBack { name } => {
            let name = sender_called(&info()?, &name)?;
            let bring_back = true;
            done(ask(Request::SettleMirror { name, bring_back })?)
        }
        ReceiveCommand::ThatIsRight { name } => {
            let name = sender_called(&info()?, &name)?;
            let bring_back = false;
            done(ask(Request::SettleMirror { name, bring_back })?)
        }
        ReceiveCommand::End { name, delete, yes } => {
            let all = info()?;
            if delete && all.left.contains(&name) {
                if !yes {
                    return Err(
                        "this deletes copies that may be the last there are: add --yes if that \
                                is meant"
                            .into(),
                    );
                }
                return done(ask(Request::EndMirror { name, delete })?);
            }
            let senders = all.senders;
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

/// The login of the sending server called `name`, or of copies that are left.
fn sender_called(i: &ReceivingInfo, name: &str) -> Result<String, String> {
    let known = i.senders.iter();
    let mut called = known.filter(|s| s.name == name || s.label == name);
    match (called.next(), called.next()) {
        (Some(s), None) => Ok(s.name.clone()),
        (Some(_), Some(_)) => Err(format!(
            "more than one is called {name}: give the login shown beside it"
        )),
        (None, _) => i
            .left
            .iter()
            .find(|l| *l == name)
            .cloned()
            .ok_or_else(|| format!("no server called {name} sends here")),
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
            match (x.used, x.removes) {
                (false, _) => "invited",
                (_, true) => "sends here, and may remove its old copies once a month",
                _ => "sends here, and all it sent stays",
            }
        );
        if x.alarm {
            println!(
                "           MUCH WAS REMOVED: is that right? paritas mirror receive bring-back, or \
                 that-is-right"
            );
        }
    }
    for l in &i.left {
        println!("copies     {l}  from a server that no longer sends");
    }
}

//! `paritas unlock` and `paritas encryption`: the passphrase of a server whose
//! disks are encrypted. It is never taken as an argument, which every program
//! can read: it is typed in, or read from standard input.

use crate::{CmdResult, ask_server, done, read_secret};
use paritasd::control::{Request, Response};
use paritasd::crypt::{Act, EncryptionInfo, Secret};

/// What `paritas encryption` can do.
#[derive(clap::Subcommand, Debug)]
pub enum EncryptionAction {
    /// Choose the passphrase, and get the recovery key. Disks are encrypted when
    /// they are formatted after that (paritas format --encrypt).
    Setup {
        /// Read the passphrase from standard input, and then, as a second line
        /// once it was shown, the recovery key.
        #[arg(long)]
        stdin: bool,
    },
    /// Take another passphrase. The old one does not open the disks after it.
    ChangePassphrase {
        /// Read the one in use and the new one from standard input, a line each.
        #[arg(long)]
        stdin: bool,
    },
    /// Make another recovery key, if the old one was lost or seen by others. The
    /// old one opens nothing after it.
    RenewKey {
        /// Read the passphrase from standard input, and then the new key, once it
        /// was shown.
        #[arg(long)]
        stdin: bool,
    },
    /// Keep a key on the boot drive, so that the server starts by itself: whoever
    /// has that drive and a disk can read the disk then.
    StartAlone {
        /// on, or off.
        #[arg(value_parser = ["on", "off"])]
        state: String,
        /// Read the passphrase from standard input.
        #[arg(long)]
        stdin: bool,
    },
    /// Encrypt an array that has files: one disk after the other is emptied onto
    /// the others, encrypted, and used again. It can be used meanwhile. Earlier
    /// versions of files (snapshots) on the disks are lost.
    Convert {
        /// The array, if there are several.
        #[arg(long)]
        array: Option<String>,
        /// Do not overwrite what was on the disks: twice as fast, but old files
        /// can still be found on them.
        #[arg(long)]
        keep_traces: bool,
        /// Do not ask to confirm.
        #[arg(long)]
        yes: bool,
    },
    /// Go on with that after a problem.
    GoOn,
    /// End it: the disks that are encrypted stay so.
    EndConvert,
    /// Put the copy of its header, which the boot drive keeps, back on a disk
    /// that cannot be opened any more.
    RestoreHeader {
        /// The data disk, such as disk2.
        disk: String,
        /// Read the passphrase from standard input.
        #[arg(long)]
        stdin: bool,
    },
}

fn act(act: Act) -> Result<Response, Box<dyn std::error::Error>> {
    ask_server(&Request::ActOnEncryption { act })?
        .ok_or_else(|| "this needs the array served: start `paritas serve` first".into())
}

/// Opens the encrypted disks.
pub fn unlock(stdin: bool) -> CmdResult {
    let secret = read_secret(stdin, "Passphrase, or recovery key: ")?;
    if !stdin {
        println!("opening the disks: this takes a few seconds");
    }
    done(act(Act::Unlock {
        secret: Secret::given(&secret),
    })?)
}

/// Shows what is encrypted, or does `action`.
pub fn run(action: Option<EncryptionAction>) -> CmdResult {
    match action {
        None => match ask_server(&Request::Encryption)? {
            Some(Response::Encryption(info)) => {
                print!("{}", shown(&info));
                Ok(())
            }
            Some(other) => done(other),
            None => Err("this needs the array served: start `paritas serve` first".into()),
        },
        Some(EncryptionAction::Setup { stdin }) => setup(stdin),
        Some(EncryptionAction::ChangePassphrase { stdin }) => change(stdin),
        Some(EncryptionAction::RenewKey { stdin }) => renew_key(stdin),
        Some(EncryptionAction::Convert {
            array,
            keep_traces,
            yes,
        }) => {
            if !yes {
                confirm(!keep_traces)?;
            }
            done(act(Act::Convert {
                array,
                overwrite: !keep_traces,
            })?)
        }
        Some(EncryptionAction::StartAlone { state, stdin }) => {
            let now = read_secret(stdin, "Passphrase: ")?;
            done(act(Act::StartAlone {
                now: Secret::given(&now),
                on: state == "on",
            })?)
        }
        Some(EncryptionAction::GoOn) => done(act(Act::GoOn)?),
        Some(EncryptionAction::EndConvert) => done(act(Act::EndConverting)?),
        Some(EncryptionAction::RestoreHeader { disk, stdin }) => {
            let secret = read_secret(stdin, "Passphrase, or recovery key: ")?;
            done(act(Act::RestoreHeader {
                disk,
                secret: Secret::given(&secret),
            })?)
        }
    }
}

fn confirm(overwrite: bool) -> CmdResult {
    use std::io::{BufRead, IsTerminal, Write};
    if !std::io::stdin().is_terminal() {
        return Err("not asking without a terminal: pass --yes".into());
    }
    print!(
        "Each data disk is emptied onto the others and encrypted, which takes hours for each{}. \
         Earlier versions of files (snapshots), and what Undo in the File Explorer keeps, are lost. Have a copy of what matters elsewhere.\n\
         Type encrypt to begin: ",
        if overwrite {
            ", as what was on it is overwritten, too"
        } else {
            ""
        }
    );
    std::io::stdout().flush()?;
    let mut answer = String::new();
    std::io::stdin().lock().read_line(&mut answer)?;
    match answer.trim() == "encrypt" {
        true => Ok(()),
        false => Err("not begun".into()),
    }
}

fn setup(stdin: bool) -> CmdResult {
    if !stdin {
        println!(
            "One passphrase opens all encrypted disks of this server. It has to be given each \
             time the array starts.\nTake five words or more that have nothing to do with each \
             other, or with you."
        );
        if let Ok(Response::Done(words)) = act(Act::Suggest) {
            println!("These were chosen at random, just now, and are not kept: {words}");
        }
    }
    let passphrase = read_secret(stdin, "New passphrase: ")?;
    if !stdin && read_secret(false, "Again: ")? != passphrase {
        return Err("the passphrases differ".into());
    }
    take_key(
        act(Act::Prepare {
            passphrase: Secret::given(&passphrase),
        })?,
        stdin,
    )
}

fn change(stdin: bool) -> CmdResult {
    let now = read_secret(stdin, "Passphrase as it is, or recovery key: ")?;
    let new = read_secret(stdin, "New passphrase: ")?;
    if !stdin && read_secret(false, "Again: ")? != new {
        return Err("the passphrases differ".into());
    }
    done(act(Act::Change {
        now: Secret::given(&now),
        new: Secret::given(&new),
    })?)
}

fn renew_key(stdin: bool) -> CmdResult {
    let now = read_secret(stdin, "Passphrase: ")?;
    let answer = act(Act::RenewKey {
        now: Secret::given(&now),
    })?;
    take_key(answer, stdin)
}

/// Shows the recovery key that was `made`, and has it typed in.
fn take_key(made: Response, stdin: bool) -> CmdResult {
    let Response::RecoveryKey(key) = made else {
        return done(made);
    };
    println!("\nThe recovery key, which opens the disks as well:\n\n    {key}\n");
    println!(
        "Write it down now and keep it away from the server: it is not shown again. Without the \
         passphrase and without this key, the files are gone for good: nobody can bring them back."
    );
    let typed = read_secret(stdin, "\nType it in, to be sure it is right: ")?;
    done(act(Act::SetUp {
        recovery: Secret::given(&typed),
    })?)
}

fn shown(info: &EncryptionInfo) -> String {
    let mut out = String::new();
    let mut line = |text: String| {
        out.push_str(&text);
        out.push('\n');
    };
    line(
        match (info.set_up || !info.disks.is_empty(), info.waiting) {
            (false, _) => {
                "nothing is encrypted: `paritas encryption setup` chooses a passphrase".into()
            }
            (true, true) => "the server waits for its passphrase: `paritas unlock`".into(),
            (true, false) if info.unlocked => "unlocked".into(),
            (true, false) => "in use; before a disk is formatted encrypted, the passphrase has to \
                              be given (`paritas unlock`)"
                .to_owned(),
        },
    );
    for d in &info.disks {
        let state = match (&d.problem, d.open) {
            (Some(why), _) => why.clone(),
            (None, true) => "open".into(),
            (None, false) => "locked".into(),
        };
        let copy = match d.header_kept {
            true => "",
            false => ", and the boot drive has no copy of its header",
        };
        line(format!("  {}: {state}{copy}", d.name));
    }
    if info.starts_alone {
        line("a key on the boot drive opens them at a start".into());
    }
    if let Some(c) = &info.converting {
        let disk = c.disk.as_deref().unwrap_or("the array");
        let far = c.percent.map_or_else(String::new, |p| format!(" ({p}%)"));
        line(format!("encrypting {disk}: {}{far}", c.doing));
        if !c.left.is_empty() {
            line(format!("  still to come: {}", c.left.join(", ")));
        }
        if let Some(why) = &c.problem {
            line(format!(
                "  it does not go on: {why}\n  (paritas encryption go-on, or end-convert)"
            ));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use paritasd::crypt::EncryptedDisk;

    #[test]
    fn what_is_shown() {
        let none = EncryptionInfo::default();
        assert!(shown(&none).starts_with("nothing is encrypted"));
        let disk = |name: &str, open, header_kept, problem: Option<&str>| EncryptedDisk {
            name: name.into(),
            open,
            header_kept,
            problem: problem.map(str::to_owned),
        };
        let info = EncryptionInfo {
            set_up: true,
            waiting: false,
            unlocked: true,
            starts_alone: false,
            converting: None,
            disks: vec![
                disk("disk 1", true, true, None),
                disk("disk 2", false, false, Some("it does not open: damaged")),
            ],
        };
        assert_eq!(
            shown(&info),
            "unlocked\n  disk 1: open\n  disk 2: it does not open: damaged, and the boot drive \
             has no copy of its header\n"
        );
    }
}

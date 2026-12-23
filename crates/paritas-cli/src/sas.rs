//! `paritas sas`: SAS cards, and their firmware.

use crate::machines::ask;
use crate::{CmdResult, done};
use clap::Subcommand;
use paritasd::control::{Request, Response};
use paritasd::sas::{SasInfo, What};

#[derive(Subcommand)]
pub enum SasCommand {
    /// Show the cards, with their firmware's version, and Broadcom's files
    /// that were taken.
    Show,
    /// Take Broadcom's program (sas2flash or sas3flash) and firmware from a
    /// folder of a share or disk, where you unpacked them.
    Take {
        /// The folder: /mnt/user/media/sas.
        folder: String,
    },
    /// Forget a file that was taken.
    Remove {
        /// Its name, as "show" gives it.
        name: String,
    },
    /// Update a card's firmware, with the array stopped. What it has is
    /// saved first.
    Update {
        /// The card's PCI address, as "show" gives it: 0000:01:00.0.
        card: String,
        /// The firmware: a file taken.
        firmware: String,
        /// Its boot BIOS too: only needed to start from a disk behind it.
        #[arg(long, value_name = "FILE")]
        bios: Option<String>,
        /// Do not ask.
        #[arg(long)]
        yes: bool,
    },
}

fn info() -> Result<SasInfo, Box<dyn std::error::Error>> {
    match ask(Request::Sas)? {
        Response::Sas(info) => Ok(*info),
        Response::Error(e) => Err(e.into()),
        _ => Err("unexpected answer from paritas serve".into()),
    }
}

/// `paritas sas`.
pub fn sas_cmd(action: SasCommand) -> CmdResult {
    match action {
        SasCommand::Show => {
            show(&info()?);
            Ok(())
        }
        SasCommand::Take { folder } => done(ask(Request::TakeSasFiles { folder })?),
        SasCommand::Remove { name } => done(ask(Request::RemoveSasFile { name })?),
        SasCommand::Update {
            card,
            firmware,
            bios,
            yes,
        } => {
            if !yes {
                eprint!(
                    "Update the card at {card} with {firmware}? The server must not lose power \
                     meanwhile. Type yes: "
                );
                let mut line = String::new();
                std::io::stdin().read_line(&mut line)?;
                if line.trim() != "yes" {
                    return Err("not updated".into());
                }
            }
            done(ask(Request::UpdateSasCard {
                slot: card,
                firmware,
                bios,
            })?)?;
            let mut step = String::new();
            loop {
                let u = info()?.update.ok_or("the update is not known any more")?;
                if u.step != step {
                    println!("{}", u.step);
                    step = u.step;
                }
                if u.running {
                    std::thread::sleep(std::time::Duration::from_secs(1));
                    continue;
                }
                return match (u.done, u.error) {
                    (Some(m), _) => {
                        println!("{m}");
                        Ok(())
                    }
                    (None, why) => {
                        print!("{}", u.log);
                        Err(why.unwrap_or_else(|| "it ended".into()).into())
                    }
                };
            }
        }
    }
}

fn show(i: &SasInfo) {
    if i.cards.is_empty() {
        println!("no SAS card with an LSI/Broadcom chip");
    }
    for c in &i.cards {
        println!("{}  {}, chip {}", c.slot, c.model, c.chip);
        let bios = c.bios.as_deref().unwrap_or("none");
        println!("    firmware {}, boot BIOS {bios}", c.firmware);
        println!("    SAS address {}, serial number {}", c.address, c.serial);
        println!("    disks: {}", c.disks.join(", "));
    }
    for f in &i.files {
        let what = match &f.what {
            What::Program { generation } => format!("the program for SAS{generation} cards"),
            What::Firmware {
                chips,
                mode,
                version,
                ..
            } => format!("{mode} firmware {version} for {chips}"),
            What::Bios => "a boot BIOS".into(),
        };
        println!("file  {}: {what}", f.name);
    }
    for s in &i.saved {
        println!("saved {s}");
    }
    if let Some(why) = &i.unavailable {
        println!("{why}");
    }
}

/// SAS cards, for `paritas serve`.
#[cfg(target_os = "linux")]
pub fn serve_sas() -> paritasd::sas::Sas {
    use paritasd::sas::{DEFAULT_KEPT, Sas};
    Sas::new(crate::machines::managed().then(|| DEFAULT_KEPT.into()))
}

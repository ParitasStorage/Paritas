//! `paritas erase`: a disk that is not in the array, or a data disk's
//! filesystem.

use crate::{CmdResult, ask_server, capitalise_first, done, human};
use paritasd::control::{ArrayStatus, DiskContents, DiskInfo, Request, Response};
use paritasd::erase::Target;

/// Erases `disk`, asking for its name to be typed, or with that in
/// `confirm`.
pub fn erase_cmd(disk: String, confirm: Option<String>) -> CmdResult {
    let (disk, confirm, serial) = asked(disk, confirm, "erase it")?;
    let request = Request::Erase {
        disk,
        confirm,
        serial,
    };
    match ask_server(&request)? {
        Some(r) => done(r),
        None => Err(NOT_SERVED.into()),
    }
}

/// Has `disk` become a copy of the boot stick, asking likewise.
pub fn copy_stick_cmd(disk: String, confirm: Option<String>) -> CmdResult {
    if !disk.starts_with('/') {
        return Err("name the new drive as a device, such as /dev/sdx".into());
    }
    let (disk, confirm, serial) = asked(disk, confirm, "make it a boot drive")?;
    let request = Request::CopyStick {
        disk: disk.into(),
        confirm,
        serial,
    };
    match ask_server(&request)? {
        Some(r) => {
            done(r)?;
            println!("`paritas system stick` shows how far it is");
            Ok(())
        }
        None => Err(NOT_SERVED.into()),
    }
}

/// The disk as the server names it, that name typed, and the serial number of
/// what was shown.
type Asked = (String, String, Option<String>);

/// Asks for the disk's name to be typed, to do `what` with it.
fn asked(
    disk: String,
    confirm: Option<String>,
    what: &str,
) -> Result<Asked, Box<dyn std::error::Error>> {
    // As the server names it: a disk may be given by any of its names.
    let disk = match disk.starts_with('/') || disk.contains(std::path::MAIN_SEPARATOR) {
        true => std::fs::canonicalize(&disk)
            .map_err(|e| format!("{disk}: {e}"))?
            .display()
            .to_string(),
        false => disk.replace(' ', "").to_lowercase(),
    };
    // What cannot be erased at all is said before anything is asked.
    let target = Target::parse(&disk, &disk)?;
    // The disk that was shown, should another have its name by the time the
    // answer is there.
    let mut serial = None;
    let confirm = match confirm {
        Some(word) => word,
        None => {
            use std::io::{BufRead, IsTerminal, Write};
            if !std::io::stdin().is_terminal() {
                return Err(format!(
                    "not asking without a terminal: pass --confirm {disk} to {what}, which loses \
                     all that is on it"
                )
                .into());
            }
            let (lines, seen) = what_is_lost(&target)?;
            serial = seen;
            for line in lines {
                println!("{line}");
            }
            print!("Type {disk} to {what}: ");
            std::io::stdout().flush()?;
            let mut answer = String::new();
            std::io::stdin().lock().read_line(&mut answer)?;
            if answer.trim() != disk {
                return Err("nothing was changed".into());
            }
            answer
        }
    };
    Ok((disk, confirm, serial))
}

const NOT_SERVED: &str = "this needs the server: start `paritas serve` first";

/// What is told before it is asked, and the disk's serial number.
type Told = (Vec<String>, Option<String>);

fn what_is_lost(target: &Target) -> Result<Told, Box<dyn std::error::Error>> {
    let answer = |req| -> Result<Response, Box<dyn std::error::Error>> {
        ask_server(&req)?.ok_or_else(|| NOT_SERVED.into())
    };
    match target {
        Target::Disk(path) => match answer(Request::Disks)? {
            Response::Disks(disks) => match disks.iter().find(|d| d.path == *path) {
                Some(d) => Ok((of_disk(d), d.serial.clone())),
                None => Err(format!(
                    "{} is not an unassigned disk (paritas scan lists the array's)",
                    path.display()
                )
                .into()),
            },
            Response::Error(e) => Err(e.into()),
            _ => Err("an answer that was not expected".into()),
        },
        Target::Slot(slot) => match answer(Request::Status)? {
            Response::Status(s) => Ok((of_filesystem(&s, *slot), None)),
            Response::Stopped(_) => {
                Err("the array is stopped: start it (paritas start) first".into())
            }
            Response::Error(e) => Err(e.into()),
            _ => Err("an answer that was not expected".into()),
        },
    }
}

fn of_disk(d: &DiskInfo) -> Vec<String> {
    let what: Vec<&str> = [d.model.as_deref(), d.serial.as_deref()]
        .into_iter()
        .flatten()
        .collect();
    let on_it = match &d.contents {
        DiskContents::Blank => "It is blank.".into(),
        DiskContents::Data => "It holds partitions or a filesystem.".into(),
        DiskContents::ThisArray { member } => format!("It is {member} of this array."),
        DiskContents::Replaced { member } => {
            format!("It was {member} of this array, until it was replaced.")
        }
        DiskContents::Filling { member } => format!("It was filled in part, to become {member}."),
        DiskContents::OtherArray { member, .. } => {
            format!("It is {member} of another array, which loses it.")
        }
        DiskContents::InUse { why } => format!("It is in use: {why}."),
        DiskContents::Unreadable { why } => format!("It cannot be read: {why}."),
    };
    vec![
        format!(
            "{}: {}, {}",
            d.path.display(),
            what.join(", "),
            human(d.bytes)
        ),
        format!("{on_it} Everything on it is lost, for good."),
    ]
}

fn of_filesystem(s: &ArrayStatus, slot: usize) -> Vec<String> {
    let name = format!("disk {}", slot + 1);
    let device = s.devices.iter().find(|d| d.name == name);
    let used = device
        .and_then(|d| d.space)
        .map(|space| format!(" ({})", human(space.used)))
        .unwrap_or_default();
    vec![
        format!(
            "All files on {name} are lost, for good{used}, in every share: parity does not bring \
             them back."
        ),
        format!(
            "{} stays in the array and can be formatted anew. To keep the files, move them to \
             the other disks first: paritas empty.",
            capitalise_first(&name)
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_says_what_is_lost() {
        let mut d = DiskInfo {
            path: "/dev/sdx".into(),
            bytes: 4 << 40,
            data_bytes: None,
            model: Some("Example HDD".into()),
            serial: Some("E123".into()),
            transport: None,
            link_mbps: None,
            contents: DiskContents::Data,
            health: None,
        };
        let said = of_disk(&d).join("\n");
        assert!(said.contains("/dev/sdx: Example HDD, E123, "), "{said}");
        assert!(said.contains("Everything on it is lost"), "{said}");
        d.contents = DiskContents::OtherArray {
            array_uuid: String::new(),
            member: "disk 2".into(),
        };
        assert!(of_disk(&d)[1].contains("disk 2 of another array, which loses it"));
    }
}

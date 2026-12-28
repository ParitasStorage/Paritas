//! `paritas array`: several arrays on one server (see [`paritasd::arrays`]).

use super::*;
use paritasd::arrays::ArrayInfo;

#[derive(Subcommand)]
pub(super) enum ArrayAction {
    /// The arrays: those that are served, and others on connected disks.
    List,
    /// Let an array be served beside the others: it is started at once.
    Add {
        /// Its UUID, as the list shows it.
        array: String,
        /// What it is to be called.
        #[arg(long)]
        name: Option<String>,
    },
    /// Do not serve an array any more: it is stopped. Its disks keep what is on
    /// them.
    Forget {
        /// Its name or UUID.
        array: String,
    },
    /// Stop one beside the first, while the others go on: its disks leave the
    /// shares, and can be taken out. It starts again with the server.
    Stop {
        /// Its name or UUID.
        array: String,
    },
    /// Start one that was stopped by itself.
    Start {
        /// Its name or UUID.
        array: String,
    },
    /// Give an array another name.
    Rename {
        /// Its name or UUID.
        array: String,
        /// The new one.
        name: String,
    },
}

pub(super) fn run(action: Option<ArrayAction>) -> CmdResult {
    let ask = |request: Request| -> Result<Response, Box<dyn std::error::Error>> {
        Ok(ask_server(&request)?.ok_or("paritas serve is not running")?)
    };
    let act = |action: &str, array: String, name: Option<String>| {
        done(ask(Request::ActOnArray {
            action: action.into(),
            array,
            name,
        })?)
    };
    match action.unwrap_or(ArrayAction::List) {
        ArrayAction::Add { array, name } => act("add", array, name),
        ArrayAction::Forget { array } => act("forget", array, None),
        ArrayAction::Stop { array } => act("stop", array, None),
        ArrayAction::Start { array } => act("start", array, None),
        ArrayAction::Rename { array, name } => act("rename", array, Some(name)),
        ArrayAction::List => match ask(Request::Arrays)? {
            Response::Arrays(arrays) if arrays.is_empty() => {
                println!("no array yet: make one with paritas create");
                Ok(())
            }
            Response::Arrays(arrays) => {
                arrays.iter().for_each(show);
                Ok(())
            }
            other => done(other),
        },
    }
}

fn show(a: &ArrayInfo) {
    let disks: Vec<String> = a.disks.iter().map(|n| format!("disk {n}")).collect();
    println!(
        "{:<20} {}  {}{}",
        a.name.as_deref().unwrap_or("(not served)"),
        a.uuid,
        paritasd::names::list(&disks),
        match (a.connected, a.members) {
            (0, _) => "; not connected".to_string(),
            (here, all) if here < all => format!("; {here} of {all} disks connected"),
            _ if a.name.is_some() && !a.served => "; stopped".to_string(),
            _ => String::new(),
        }
    );
}

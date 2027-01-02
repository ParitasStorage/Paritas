//! `paritas pool`: pools of disks beside the arrays (see [`paritasd::pools`]).

use super::*;
use paritasd::pools::{PoolAct, PoolStatus};

#[derive(Subcommand)]
pub(super) enum PoolAction {
    /// The pools: their disks, room and state, and those on connected disks
    /// that are not known here.
    List,
    /// Make a pool, which erases its disks.
    Create {
        /// What it is to be called; it is at /mnt/pools/NAME.
        name: String,
        /// Its disks, such as /dev/sdb /dev/sdc.
        #[arg(required = true, num_args = 2..)]
        disks: Vec<PathBuf>,
        /// On how many disks everything is: as many less one may fail.
        #[arg(long, default_value_t = 2, value_parser = clap::value_parser!(u8).range(2..=3))]
        copies: u8,
        /// Erase those that are not blank.
        #[arg(long)]
        erase: bool,
        /// Encrypt them: the server needs a passphrase first (paritas
        /// encryption setup). Disks that come later are encrypted too.
        #[arg(long)]
        encrypt: bool,
    },
    /// Use a pool that is on connected disks and not known here, with what is
    /// in it.
    Adopt {
        /// Its name or UUID.
        pool: String,
    },
    /// Add a disk, which is erased: the files are spread over it too.
    Add {
        /// The pool.
        pool: String,
        /// The disk.
        disk: PathBuf,
        /// Erase it if it is not blank.
        #[arg(long)]
        erase: bool,
    },
    /// Put a disk, which is erased, in the place of another, or of one that is
    /// gone.
    Replace {
        /// The pool.
        pool: String,
        /// The number of the one it takes the place of, as the list shows it.
        number: u32,
        /// The new disk.
        disk: PathBuf,
        /// Erase it if it is not blank.
        #[arg(long)]
        erase: bool,
    },
    /// Take a disk out, also one that is gone: what was on it goes to the
    /// others.
    TakeOut {
        /// The pool.
        pool: String,
        /// Its number, as the list shows it.
        number: u32,
    },
    /// Read everything in a pool, and put right what is wrong on one disk.
    Check {
        /// The pool.
        pool: String,
        /// How often that is done by itself, in days; 0: never.
        #[arg(long, value_name = "DAYS")]
        every: Option<u32>,
    },
    /// End a check, or the work on a pool.
    Stop {
        /// The pool.
        pool: String,
    },
    /// Give a pool another name.
    Rename {
        /// The pool.
        pool: String,
        /// The new name.
        name: String,
    },
    /// Delete a pool with everything in it. Shares are moved or deleted first.
    Delete {
        /// The pool.
        pool: String,
        /// Its name again.
        #[arg(long, value_name = "NAME")]
        confirm: String,
    },
}

pub(super) fn run(action: Option<PoolAction>) -> CmdResult {
    let ask = |request: Request| -> Result<Response, Box<dyn std::error::Error>> {
        Ok(ask_server(&request)?.ok_or("paritas serve is not running")?)
    };
    let act = |pool: String, act: PoolAct| done(ask(Request::ActOnPool { pool, act })?);
    match action.unwrap_or(PoolAction::List) {
        PoolAction::List => match ask(Request::Pools)? {
            Response::Pools(pools) if pools.is_empty() => {
                println!("no pools: make one with `paritas pool create NAME DISK DISK`");
                Ok(())
            }
            Response::Pools(pools) => {
                pools
                    .iter()
                    .flat_map(describe)
                    .for_each(|l| println!("{l}"));
                Ok(())
            }
            other => done(other),
        },
        PoolAction::Create {
            name,
            disks,
            copies,
            erase,
            encrypt,
        } => act(
            name,
            PoolAct::Create {
                disks,
                copies,
                erase,
                encrypt,
            },
        ),
        PoolAction::Adopt { pool } => act(pool, PoolAct::Adopt),
        PoolAction::Add { pool, disk, erase } => act(pool, PoolAct::Add { disk, erase }),
        PoolAction::Replace {
            pool,
            number,
            disk,
            erase,
        } => act(
            pool,
            PoolAct::Replace {
                number,
                disk,
                erase,
            },
        ),
        PoolAction::TakeOut { pool, number } => act(pool, PoolAct::TakeOut { number }),
        PoolAction::Check { pool, every: None } => act(pool, PoolAct::Check),
        PoolAction::Check {
            pool,
            every: Some(days),
        } => act(pool, PoolAct::CheckEvery { days }),
        PoolAction::Stop { pool } => act(pool, PoolAct::Stop),
        PoolAction::Rename { pool, name } => act(pool, PoolAct::Rename { to: name }),
        PoolAction::Delete { pool, confirm } => act(pool, PoolAct::Delete { confirm }),
    }
}

/// A pool, a line at a time.
fn describe(p: &PoolStatus) -> Vec<String> {
    let mut out = vec![p.pool.name.clone()];
    if p.stranger {
        out.push(format!(
            "  on {} connected disk(s), and not in use here: paritas pool adopt \"{}\"",
            p.disks.len(),
            p.pool.uuid
        ));
        return out;
    }
    out.push(match (&p.mount_point, &p.space, &p.error) {
        (Some(at), Some(s), _) => format!(
            "  {}, {} free of {}",
            at.display(),
            human(s.free),
            human(s.bytes)
        ),
        (Some(at), None, _) => format!("  {}", at.display()),
        (None, _, e) => format!("  not in use: {}", e.as_deref().unwrap_or("not mounted")),
    });
    out.push(format!(
        "  everything on {} disks: {}",
        p.pool.copies,
        match p.may_fail {
            0 => "none may fail now".to_string(),
            n => format!("{n} may fail without loss"),
        }
    ));
    for d in &p.disks {
        let disk = d.disk.as_ref();
        let disk = disk.map_or("gone".to_string(), |d| d.display().to_string());
        let mut line = format!("  disk {:<3} {disk:<14} {:>9}", d.number, human(d.bytes));
        if d.disk.is_some() && !d.whole {
            line += ", does not have everything";
        }
        if d.errors > 0 {
            line += &format!(", {} error(s)", d.errors);
        }
        if let Some(h) = &d.health {
            line += &format!(", health {}", h.state.name());
        }
        out.push(line);
    }
    out.extend(p.working.iter().map(|w| format!("  {w}")));
    out.extend(
        p.problem
            .iter()
            .map(|e| format!("  the last work failed: {e}")),
    );
    let every = match p.pool.check_every {
        0 => "only when asked".to_string(),
        n => format!("every {n} days"),
    };
    out.push(match &p.pool.checked {
        None => format!("  not checked yet; {every}"),
        Some(c) => format!(
            "  checked {}: {}; {every}",
            ago(c.at),
            match (c.corrected, c.lost) {
                (0, 0) => "in order".to_string(),
                (n, 0) => format!("{n} blocks put right"),
                (n, lost) => format!("{n} blocks put right, {lost} damaged on every disk"),
            }
        ),
    });
    out.push(match p.shares.as_slice() {
        [] => "  no shares yet: paritas share set NAME --pool POOL".into(),
        shares => format!("  shares: {}", shares.join(", ")),
    });
    out
}

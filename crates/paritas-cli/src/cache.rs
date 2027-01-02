//! `paritas cache`: the cache disk, and its mover.

use crate::{CmdResult, ago, ask_server, done, human, parse_size};
use clap::Subcommand;
use paritasd::cache::{CacheMode, CacheStatus};
use paritasd::control::{Request, Response};
use std::path::PathBuf;

#[derive(Subcommand)]
pub enum CacheCommand {
    /// Show the cache: its disk, space, what waits to be moved to the
    /// array, the mover, and the shares using it.
    Show,
    /// Use a disk as the cache: it is partitioned and formatted (destroying
    /// what is on it) and mounted at /mnt/cache.
    Set {
        /// The disk, such as /dev/nvme0n1.
        disk: PathBuf,
        /// Its filesystem: xfs (the default), btrfs or ext4.
        #[arg(long, value_parser = ["xfs", "btrfs", "ext4"])]
        filesystem: Option<String>,
        /// Erase it if it is not blank.
        #[arg(long)]
        erase: bool,
        /// A second disk, for a mirror: everything on the cache is on both,
        /// and either may fail. The filesystem is btrfs then.
        #[arg(long, value_name = "DISK")]
        mirror: Option<PathBuf>,
        /// Encrypt it. Beside an encrypted array it always is.
        #[arg(long)]
        encrypt: bool,
    },
    /// Mirror the cache on another disk, which is erased: a btrfs cache that
    /// is on one disk, or whose other disk is gone, or in place of one of the
    /// two. The cache is used meanwhile.
    Mirror {
        /// The disk.
        disk: PathBuf,
        /// The disk it takes the place of, if both are there.
        #[arg(long, value_name = "DISK")]
        instead: Option<PathBuf>,
        /// Erase it if it is not blank.
        #[arg(long)]
        erase: bool,
    },
    /// Stop using the cache: the shares no longer see it, and it is
    /// unmounted. Its files stay on its disk.
    Remove {
        /// Even though shares' files are on it (they are no longer seen).
        #[arg(long)]
        force: bool,
    },
    /// Change the cache's settings (those not given are kept).
    Settings {
        /// Keep this much free on it (such as 20G): below that, new files
        /// go to the data disks.
        #[arg(long, value_name = "SIZE")]
        min_free: Option<String>,
        /// When the mover runs each day, HH:MM, or "off" (only when asked).
        #[arg(long, value_name = "HH:MM|off")]
        mover_at: Option<String>,
    },
    /// Start or stop the mover, which moves files on the cache to the array
    /// (and those of shares that prefer the cache onto it).
    Mover {
        /// start or stop.
        #[arg(value_parser = ["start", "stop"])]
        action: String,
    },
}

pub fn cache_cmd(action: CacheCommand) -> CmdResult {
    let ask = |req: Request| -> CmdResult {
        match ask_server(&req)? {
            Some(r) => done(r),
            None => Err("the cache needs the array served: start `paritas serve` first".into()),
        }
    };
    match action {
        CacheCommand::Show => show(),
        CacheCommand::Set {
            disk,
            filesystem,
            erase,
            mirror,
            encrypt,
        } => ask(Request::SetCache {
            disk,
            filesystem,
            erase,
            mirror,
            encrypt: encrypt.then_some(true),
        }),
        CacheCommand::Mirror {
            disk,
            instead,
            erase,
        } => ask(Request::MirrorCache {
            disk,
            instead,
            erase,
        }),
        CacheCommand::Remove { force } => ask(Request::RemoveCache { force }),
        CacheCommand::Settings { min_free, mover_at } => {
            let min_free = min_free.map(|m| parse_size(&m)).transpose()?;
            if min_free.is_none() && mover_at.is_none() {
                return Err("give --min-free or --mover-at".into());
            }
            ask(Request::SetCacheSettings { min_free, mover_at })
        }
        CacheCommand::Mover { action } => ask(Request::Mover { action }),
    }
}

fn show() -> CmdResult {
    let status = match ask_server(&Request::Status)? {
        Some(Response::Status(s)) => *s,
        Some(Response::Stopped(_)) => {
            return Err("the array is stopped: start it (paritas start) to use the cache".into());
        }
        Some(other) => return done(other),
        None => return Err("the cache needs the array served: start `paritas serve` first".into()),
    };
    let Some(cache) = status.cache else {
        println!("no cache: make one with `paritas cache set <disk>`");
        return Ok(());
    };
    for line in describe(&cache) {
        println!("{line}");
    }
    if let Some(Response::Shares(shares)) = ask_server(&Request::Shares)? {
        let using: Vec<String> = shares
            .iter()
            .filter(|s| s.config.cache != CacheMode::No)
            .map(|s| format!("{} ({})", s.config.name, s.config.cache.name()))
            .collect();
        println!(
            "shares     {}",
            if using.is_empty() {
                "none use it: paritas share set NAME --cache yes".to_string()
            } else {
                using.join(", ")
            }
        );
    }
    Ok(())
}

/// The cache's state, a line at a time.
pub fn describe(cache: &CacheStatus) -> Vec<String> {
    let mut out = Vec::new();
    let config = cache.config.as_ref();
    let fs = config.map_or("", |c| c.filesystem.as_str());
    let disk = match (&cache.device, &cache.disk) {
        (Some(dev), Some(disk)) if dev != disk => {
            format!("{} on {}", dev.display(), disk.display())
        }
        (Some(dev), _) => dev.display().to_string(),
        _ => "its disk".into(),
    };
    out.push(match (&cache.mount_point, &cache.error) {
        (Some(p), _) => format!("cache      {disk} ({fs}), mounted on {}", p.display()),
        (None, Some(e)) => format!("cache      {disk} ({fs}), {e}"),
        (None, None) => format!("cache      {disk} ({fs}), not mounted"),
    });
    if let Some(m) = &cache.mirror {
        for half in &m.halves {
            let disk = half.disk.as_ref();
            let disk = disk.map_or("a disk that is gone".into(), |d| d.display().to_string());
            let state = if half.whole {
                "has everything"
            } else {
                "does not have everything"
            };
            let errors = match half.errors {
                0 => String::new(),
                n => format!(", {n} error(s)"),
            };
            out.push(format!("mirror     {disk}: {state}{errors}"));
        }
        if let Some(w) = &m.working {
            out.push(format!("           {w}"));
        }
        if let Some(p) = &m.problem {
            out.push(format!("           not mirrored: {p}"));
        }
    }
    if let Some(space) = &cache.space {
        out.push(format!(
            "space      {} free of {}; {} kept free",
            human(space.free),
            human(space.bytes),
            human(config.map_or(0, |c| c.min_free))
        ));
    }
    if cache.unprotected_bytes > 0 {
        out.push(format!(
            "waiting    {} on the cache is not protected by parity until the mover moves it",
            human(cache.unprotected_bytes)
        ));
    }
    if let Some(h) = &cache.health {
        let mut line = format!("health     {}", h.state.name());
        if let Some(note) = &h.note {
            line += &format!(" ({note})");
        }
        out.push(line);
    }
    if let Some(t) = &cache.trimmed {
        out.push(match &t.error {
            None => format!(
                "trim       {} unused, told to the disk {}",
                human(t.bytes),
                ago(t.at)
            ),
            Some(e) => format!("trim       did not work {}: {e}", ago(t.at)),
        });
    }
    let when = match config.and_then(|c| c.mover_at.as_deref()) {
        Some(at) => format!("every day at {at}"),
        None => "only when asked".into(),
    };
    let mut mover = format!("mover      {when}");
    if let Some(last) = &cache.mover.last {
        mover += &format!(
            "; last run {}: {}",
            ago(last.finished.unwrap_or(last.started)),
            last.summary()
        );
    }
    out.push(mover);
    if let Some(run) = &cache.mover.running {
        let mut line = format!("           running: {}", run.summary());
        if let Some(f) = &run.current {
            line += &format!(", moving {f}");
        }
        out.push(line);
    }
    let shown = cache.mover.running.as_ref().or(cache.mover.last.as_ref());
    for s in shown.map(|r| r.skipped.as_slice()).unwrap_or_default() {
        out.push(format!("           left: {s}"));
    }
    out
}

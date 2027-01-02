//! Mirror Backup, for as long as the array runs: sends the copies whose time
//! has come, or that someone asked for.
//!
//! A share is sent from a snapshot that is taken for it and removed after it,
//! so that its files do not change on the way. Where the disks cannot have
//! snapshots (ext4), it is sent as it is. It is not sent at all while a disk
//! with files of it is away: the copy would say that they were deleted.

use super::*;
use crate::files::{JobState, OpKind};
use crate::mirror_backup::sending::{Copy, Sent};
use crate::notify::Level;
use crate::plans::{Ended, local_now};
use crate::snapshots::name_of;

/// What the snapshots are called that are taken for this.
const LABEL: &str = "For Mirror Backup";
/// Where restic keeps what it knows of the other side, on a data disk.
pub(super) const CACHE: &str = ".paritas/mirror-cache";
/// How long after the start the first is sent: the network comes up meanwhile.
const SETTLES: Duration = Duration::from_secs(60);

/// The folder a share is sent from.
struct Source {
    folder: PathBuf,
    /// The time of the snapshot it is, if it is one.
    snapshot: Option<u64>,
}

/// Sends what is due, until the array stops.
pub(super) fn run(shared: &Shared<'_>) {
    let sending = &shared.options.sending;
    let Some(root) = shared.mount_root.clone() else {
        return;
    };
    if !sending.managed() {
        return;
    }
    let began = Instant::now();
    let mut tidied = false;
    std::thread::scope(|s| {
        while !shared.finished.load(Ordering::SeqCst) {
            thread::sleep(Duration::from_millis(500));
            if !shared.ready.load(Ordering::SeqCst) || shared.stopping() {
                continue;
            }
            if !std::mem::replace(&mut tidied, true) {
                sending.tidy();
                shared.forget_what_was_sent();
            }
            let asked = sending.asked().into_iter().map(|c| (c, true));
            let mut next: Vec<(Copy, bool)> = asked.collect();
            if began.elapsed() > SETTLES {
                next.extend(sending.due(local_now()).into_iter().map(|c| (c, false)));
            }
            for (copy, asked) in next {
                if sending.begin(&copy) {
                    let root = &root;
                    s.spawn(move || shared.send_copy(&copy, root));
                } else if asked {
                    sending.ask_again(copy);
                }
            }
        }
    });
}

impl Shared<'_> {
    /// Removes the snapshots an earlier server took to send them, and ended.
    fn forget_what_was_sent(&self) {
        for (config, _) in self.share_configs().unwrap_or_default() {
            for (time, label) in self.options.snapshots.labels(&config.name) {
                if label == LABEL {
                    let _waiting = self.snapshots_wait();
                    if let Err(e) = self.drop_snapshot(&config.name, time) {
                        eprintln!("paritasd: an old snapshot of share {}: {e}", config.name);
                    }
                }
            }
        }
    }

    /// Sends a copy to its end, and keeps and tells how it went.
    fn send_copy(&self, copy: &Copy, root: &Path) {
        let options = self.options;
        let (started, began) = (crate::notify::now(), local_now());
        let what = format!("Mirror Backup: sending share {}", copy.share);
        eprintln!("paritasd: {what}");
        let (id, stop) = options.files.start(OpKind::Transfer, what);
        let (state, message, bytes) = match self.source_of(&copy.share, root, &stop) {
            Ok(source) => {
                let sent = match self.mounted_disks().first() {
                    Some((_, disk)) => options.sending.send(
                        copy,
                        &source.folder,
                        &disk.join(CACHE),
                        &options.files,
                        id,
                        &stop,
                    ),
                    None => (JobState::Failed, "no disk is mounted".into(), 0),
                };
                if let Some(time) = source.snapshot {
                    let _waiting = self.snapshots_wait();
                    if let Err(e) = self.drop_snapshot(&copy.share, time) {
                        eprintln!("paritasd: the snapshot of share {}: {e}", copy.share);
                    }
                }
                sent
            }
            Err(why) if stop.load(Ordering::SeqCst) => (JobState::Cancelled, why, 0),
            Err(why) => (JobState::Failed, why, 0),
        };
        let mut message = message;
        if state == JobState::Done {
            match options.sending.remove_old(copy, &options.files, id, &stop) {
                Some(Ok(words)) => message.push_str(&format!(". And {words}")),
                // The copy is there all the same.
                Some(Err(why)) => {
                    message.push_str(&format!(". Old versions there were not removed: {why}"));
                }
                None => {}
            }
        }
        let result = match state {
            JobState::Done => Ended::Done,
            // Cancelled by the array's stop: at once when it is back.
            JobState::Cancelled if self.stopping() => Ended::CutShort,
            JobState::Cancelled => Ended::Cancelled,
            _ => Ended::Failed,
        };
        eprintln!("paritasd: share {}: {message}", copy.share);
        let run = Sent {
            started,
            ended: crate::notify::now(),
            result,
            message: message.clone(),
            bytes,
        };
        let tell = options.sending.end(copy, run, began);
        options.files.end(id, state, message);
        if let Some((bad, subject, body)) = tell {
            let level = if bad { Level::Warning } else { Level::Info };
            options.notifier.notify(level, subject, body);
        }
    }

    /// What `share` is sent from.
    fn source_of(
        &self,
        share: &str,
        root: &Path,
        stop: &AtomicBool,
    ) -> std::result::Result<Source, String> {
        let book = &self.options.snapshots;
        let known = |label: &&(u64, String)| label.1 == LABEL;
        let ours = || -> Vec<(u64, String)> { book.labels(share).into_iter().collect() };
        let before: Vec<u64> = ours().iter().filter(known).map(|l| l.0).collect();
        // One at a time is taken: someone else's may be waited for.
        while let Err(why) = book.ask(share, Some(LABEL)) {
            if !book.state(share).0 {
                return Err(why);
            }
            wait_for(stop)?;
        }
        while book.state(share).0 {
            wait_for(stop)?;
        }
        let taken = ours()
            .into_iter()
            .find(|l| l.1 == LABEL && !before.contains(&l.0));
        if let Some((time, _)) = taken {
            let folder = root.join(snapping::VIEW).join(share).join(name_of(time));
            return Ok(Source {
                folder,
                snapshot: Some(time),
            });
        }
        let why = book.state(share).1.unwrap_or_default();
        let folder = root.join(crate::shares::USER_DIR).join(share);
        if why.contains("ext4 cannot") && crate::shares::is_mount_point(&folder) {
            return Ok(Source {
                folder,
                snapshot: None,
            });
        }
        Err(if why.is_empty() {
            "no snapshot of it could be taken".into()
        } else {
            why
        })
    }
}

/// A moment, unless it was stopped.
fn wait_for(stop: &AtomicBool) -> std::result::Result<(), String> {
    if stop.load(Ordering::SeqCst) {
        return Err("stopped before anything was sent".into());
    }
    thread::sleep(Duration::from_millis(200));
    Ok(())
}

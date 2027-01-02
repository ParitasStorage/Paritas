//! Getting deleted files back from a data disk while the array is served
//! (see [`crate::undelete`]): the disk's device is only read, beside whoever
//! uses the disk, and what is found is written to a share, on another disk:
//! on the same one it could overwrite what is still to be found.

use super::*;
use crate::shares::host_path;
use crate::undelete::{Act, Deleted, UndeleteInfo, UndeletePage, xfs};
use std::collections::BTreeSet;
use std::io::{Error as IoError, ErrorKind};
use std::os::fd::AsRawFd as _;

/// How long a filesystem may take to write to the disk what was deleted last.
const SETTLES: Duration = Duration::from_secs(40);
/// The most files shown at once, and the most that are said to have failed.
const SHOWN: usize = 500;
const FAILED: usize = 20;
/// A search and what it found.
#[derive(Default)]
pub(super) struct Undeleting {
    info: UndeleteInfo,
    files: Vec<Deleted>,
    /// The device's slot.
    slot: usize,
    /// What is to be done next.
    wanted: Option<Act>,
    stop: bool,
}

/// Does what is asked for, until the array stops.
pub(super) fn run(shared: &Shared<'_>) {
    while !shared.finished.load(Ordering::SeqCst) {
        thread::sleep(Duration::from_millis(500));
        let Some(act) = shared.undeleting.lock().unwrap().wanted.take() else {
            continue;
        };
        let done = match act {
            Act::Find { thorough, .. } => shared.find_deleted(thorough),
            Act::Restore {
                inodes,
                filter,
                share,
                damaged,
            } => shared.restore_deleted(&inodes, &filter, &share, damaged),
            Act::Stop | Act::Forget => Ok(()),
        };
        let mut un = shared.undeleting.lock().unwrap();
        un.info.running = None;
        un.info.error = match done {
            Err(e) if un.stop && e.kind() == ErrorKind::Interrupted => {
                Some("it was stopped".into())
            }
            Err(e) => Some(e.to_string()),
            Ok(()) => None,
        };
        un.stop = false;
    }
}

/// Which of `files` have all words of `filter` in their path or kind.
fn matching<'a>(files: &'a [Deleted], filter: &str) -> impl Iterator<Item = &'a Deleted> {
    let words: Vec<String> = filter.split_whitespace().map(str::to_lowercase).collect();
    files.iter().filter(move |f| {
        let text = f.shown().to_lowercase();
        words.iter().all(|w| text.contains(w))
    })
}

impl Shared<'_> {
    /// Answers [`Request::Undelete`].
    pub(super) fn undelete_page(&self, filter: &str) -> UndeletePage {
        let un = self.undeleting.lock().unwrap();
        let mut found = matching(&un.files, filter);
        let files: Vec<Deleted> = found.by_ref().take(SHOWN).cloned().collect();
        UndeletePage {
            info: un.info.clone(),
            matching: (files.len() + found.count()) as u64,
            files,
        }
    }

    /// Whether the disk is read, or a share written to, now.
    pub(super) fn undelete_runs(&self) -> bool {
        self.undeleting.lock().unwrap().info.running.is_some()
    }

    /// Has it end soon.
    pub(super) fn stop_undelete(&self) {
        let mut un = self.undeleting.lock().unwrap();
        un.stop = un.info.running.is_some();
        un.wanted = None;
    }

    /// Answers [`Request::UndeleteAct`].
    pub(super) fn undelete_act(&self, act: Act) -> std::result::Result<String, String> {
        if let Act::Stop = act {
            if !self.undelete_runs() {
                return Err("nothing is being looked for".into());
            }
            self.undeleting.lock().unwrap().stop = true;
            return Ok("it is being stopped".into());
        }
        let mut un = self.undeleting.lock().unwrap();
        if un.info.running.is_some() {
            return Err("it is at work already: wait, or stop it".into());
        }
        match &act {
            Act::Stop => unreachable!("answered above"),
            Act::Forget => {
                *un = Undeleting::default();
                return Ok("what was found is forgotten: the files stay as they are".into());
            }
            Act::Find { disk, thorough } => {
                let slot = match parse_member(disk)? {
                    Member::Data(slot) if self.has_slot(slot) => slot,
                    _ => return Err(format!("{disk} is not a data disk that is there")),
                };
                let device = self.device_of(slot)?;
                let kind = match crate::fs::probe(&device)? {
                    crate::fs::Contents::Filesystem(kind) => Some(kind),
                    crate::fs::Contents::Encrypted => {
                        return Err(format!(
                            "{disk} is encrypted, and not open: unlock it first"
                        ));
                    }
                    _ => None,
                };
                if kind.as_deref() != Some("xfs") {
                    let kind = kind.unwrap_or_else(|| "no filesystem".into());
                    return Err(format!(
                        "{} has {kind}: deleted files are found on XFS only for now",
                        member_name(Member::Data(slot))
                    ));
                }
                *un = Undeleting {
                    slot,
                    info: UndeleteInfo {
                        running: Some("search".into()),
                        disk: Some(member_name(Member::Data(slot))),
                        thorough: *thorough,
                        ..UndeleteInfo::default()
                    },
                    ..Undeleting::default()
                };
            }
            Act::Restore { share, .. } => {
                if un.files.is_empty() {
                    return Err("nothing was found that could be brought back".into());
                }
                self.share_configs()?
                    .iter()
                    .find(|(c, _)| c.name == *share)
                    .ok_or_else(|| format!("there is no share {share}"))?;
                un.info.running = Some("restore".into());
                (un.info.restored, un.info.percent) = (0, 0);
                (un.info.failed, un.info.to) = (Vec::new(), None);
            }
        }
        un.info.error = None;
        un.stop = false;
        let said = match &act {
            Act::Find { .. } => "it is being looked for deleted files, in the background",
            _ => "the files are being brought back, in the background",
        };
        un.wanted = Some(act);
        Ok(said.into())
    }

    fn device_of(&self, slot: usize) -> std::result::Result<PathBuf, String> {
        let devices = self.devices();
        let device = devices.into_iter().find(|(s, _)| *s == slot);
        device
            .map(|(_, d)| locking::inner(&d))
            .ok_or_else(|| "the disk is not served".into())
    }

    /// Ends what is under way, if it is asked to stop.
    fn undelete_goes_on(&self) -> std::io::Result<()> {
        let stop = self.stopping() || self.undeleting.lock().unwrap().stop;
        match stop {
            true => Err(IoError::new(ErrorKind::Interrupted, "it was stopped")),
            false => Ok(()),
        }
    }

    /// Opens the device, with what was read of it before forgotten: the
    /// filesystem does not write through that.
    fn open_undeleted(&self, slot: usize) -> std::io::Result<std::fs::File> {
        let device = self.device_of(slot).map_err(IoError::other)?;
        let file = std::fs::File::open(device)?;
        // SAFETY: plain system calls on an open descriptor.
        unsafe { libc::posix_fadvise(file.as_raw_fd(), 0, 0, libc::POSIX_FADV_DONTNEED) };
        Ok(file)
    }

    fn find_deleted(&self, thorough: bool) -> std::io::Result<()> {
        let slot = self.undeleting.lock().unwrap().slot;
        let mounted = self.mounted_disks();
        if let Some((_, point)) = mounted.iter().find(|(s, _)| *s == slot) {
            let top = std::fs::File::open(host_path(point))?;
            // SAFETY: as above.
            unsafe { libc::syncfs(top.as_raw_fd()) };
            drop(top);
            // What was deleted last goes from the log to its place by itself.
            let since = Instant::now();
            while since.elapsed() < SETTLES {
                self.undelete_goes_on()?;
                thread::sleep(Duration::from_millis(200));
            }
        }
        let mut disk = self.open_undeleted(slot)?;
        let files = xfs::find(&mut disk, thorough, &mut |percent| {
            self.undeleting.lock().unwrap().info.percent = percent;
            self.undelete_goes_on().is_ok()
        })?;
        let mut un = self.undeleting.lock().unwrap();
        un.info.found = files.len() as u64;
        un.info.whole = files.iter().filter(|f| f.overwritten == 0).count() as u64;
        un.info.bytes = files.iter().map(|f| f.size.unwrap_or(f.bytes)).sum();
        un.info.percent = 100;
        un.files = files;
        Ok(())
    }

    fn restore_deleted(
        &self,
        inodes: &[u64],
        filter: &str,
        share: &str,
        damaged: bool,
    ) -> std::io::Result<()> {
        let (slot, mut files) = {
            let un = self.undeleting.lock().unwrap();
            let chosen: BTreeSet<u64> = inodes.iter().copied().collect();
            let files = matching(&un.files, filter);
            let files = files.filter(|f| chosen.is_empty() || chosen.contains(&f.inode));
            (un.slot, files.cloned().collect::<Vec<_>>())
        };
        let mut disk = self.open_undeleted(slot)?;
        // Something may have been written there since the search.
        xfs::look_again(&mut disk, &mut files)?;
        files.retain(|f| damaged || f.overwritten == 0);
        if files.is_empty() {
            let why = "none of them is whole any more: other files were written there since";
            return Err(IoError::other(why));
        }
        let config = self.share_configs().map_err(IoError::other)?;
        let config = config.into_iter().find(|(c, _)| c.name == share);
        let (config, _) = config.ok_or_else(|| IoError::other("the share is gone"))?;
        let bytes: u64 = files.iter().map(|f| f.size.unwrap_or(f.bytes)).sum();
        let room = |point: &PathBuf| crate::fs::space(point).map_or(0, |s| s.free);
        let disks = self.mounted_disks().into_iter();
        let (to_slot, to) = disks
            .filter(|(s, _)| *s != slot && self.may_use(&config, *s))
            .max_by_key(|(_, point)| room(point))
            .ok_or_else(|| {
                IoError::other(format!(
                    "the share {share} has no other disk than the one that they were on: choose \
                     another share. Written there, they could overwrite each other"
                ))
            })?;
        if room(&to) < bytes.saturating_add(config.min_free) {
            return Err(IoError::other(format!(
                "they need {}, and {} has {} free",
                crate::notify::human_bytes(bytes),
                member_name(Member::Data(to_slot)),
                crate::notify::human_bytes(room(&to))
            )));
        }
        let top = to.join(share);
        self.hands.make_share_dir(&top).map_err(IoError::other)?;
        let top = host_path(&top);
        self.undeleting.lock().unwrap().info.to =
            Some(format!("{share}/{}", crate::undelete::FOLDER));
        drop(disk);
        let device = self.device_of(slot).map_err(IoError::other)?;
        let mut done = 0;
        for file in &files {
            self.undelete_goes_on()?;
            let part = file.size.unwrap_or(file.bytes);
            let back = self
                .hands
                .bring_back(&device, file, &top, &|| self.undelete_goes_on().is_err());
            done += part;
            let mut un = self.undeleting.lock().unwrap();
            un.info.percent = (done.saturating_mul(100) / bytes.max(1)).min(100) as u8;
            match back {
                Ok(()) => un.info.restored += 1,
                Err(e) if e.kind() == ErrorKind::Interrupted => return Err(e),
                Err(e) => {
                    let line = format!("{}: {e}", file.shown());
                    eprintln!("paritasd: bringing back {line}");
                    if un.info.failed.len() < FAILED {
                        un.info.failed.push(line);
                    }
                }
            }
        }
        Ok(())
    }
}

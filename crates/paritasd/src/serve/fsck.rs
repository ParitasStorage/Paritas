//! Checking and repairing the filesystems of data disks while the array is
//! served (see [`crate::fscheck`]).

use super::*;
use crate::fscheck::{FsCheck, KEPT_LINES, Outcome, command, judge, words};
use std::io::BufRead;

/// Does what is asked, one disk after another, until the array stops.
pub(super) fn run(shared: &Shared<'_>) {
    while !shared.finished.load(Ordering::SeqCst) {
        let next = shared
            .fs_checks
            .lock()
            .unwrap()
            .iter()
            .find(|(_, c)| c.ended.is_none())
            .map(|(slot, c)| (*slot, c.clone()));
        match next {
            Some((slot, check)) => shared.check_fs_now(slot, &check),
            None => thread::sleep(Duration::from_millis(300)),
        }
    }
}

impl Shared<'_> {
    /// The disk whose filesystem is being checked or repaired, and which.
    pub(super) fn fs_check_running(&self) -> Option<(usize, bool)> {
        let checks = self.fs_checks.lock().unwrap();
        checks
            .iter()
            .find(|(_, c)| c.ended.is_none())
            .map(|(slot, c)| (*slot, c.repair))
    }

    /// The device and the name of the data disk in `slot`, if nothing else
    /// is being done with it, or to the disks, so that it can be taken away
    /// from the shares.
    pub(super) fn free_data_disk(
        &self,
        slot: usize,
    ) -> std::result::Result<(PathBuf, String), String> {
        let name = member_name(Member::Data(slot));
        let path = self
            .devices()
            .iter()
            .find(|(s, _)| *s == slot)
            .filter(|_| self.has_slot(slot))
            .map(|(_, p)| p.clone())
            .ok_or_else(|| format!("{name} is not served, or is being checked already"))?;
        if let Some(why) = self.away(slot) {
            return Err(format!("{why}: put it back first"));
        }
        if let Some((other, _)) = self.fs_check_running() {
            return Err(format!(
                "{} is being checked: that has to end first",
                member_name(Member::Data(other))
            ));
        }
        if self.stopping() {
            return Err("the array is stopping".into());
        }
        if self.formatting.lock().unwrap().is_some() {
            return Err("a disk is being formatted: that has to end first".into());
        }
        if self.options.mover.is_running() || self.mover_wanted.load(Ordering::SeqCst) {
            return Err("the cache's mover is running: stop it, or wait for it, first".into());
        }
        if self
            .emptying()
            .is_some_and(|s| s.phase == crate::empty::Phase::Moving)
        {
            return Err("a disk is being emptied: that has to end first".into());
        }
        Ok((path, name))
    }

    /// Takes the disk out of the shares and unmounts it, so that its
    /// filesystem can be worked on: [`back_in_use`](Self::back_in_use) undoes
    /// it. Where that cannot be, it is as it was.
    pub(super) fn take_away(
        &self,
        slot: usize,
        path: &Path,
        name: &str,
    ) -> std::result::Result<(), String> {
        if let Some((_, point)) = self.mounted_disks().into_iter().find(|(s, _)| *s == slot) {
            let point = crate::shares::host_path(&point);
            if let Some(why) = self.guests_on(name, &point).first() {
                return Err(why.clone());
            }
        }
        if !self.leaving.lock().unwrap().insert(slot) {
            return Err(format!("{name} is being taken out"));
        }
        self.sync_shares_quietly();
        let free = (|| {
            for point in crate::fs::mount_points(&device_name(path)) {
                unmount_busy(&point)?;
            }
            if held_exclusively(&locking::inner(path)) {
                return Err(format!("{name} ({}) is held open", path.display()));
            }
            Ok(())
        })();
        if free.is_err() {
            self.back_in_use(slot, path);
        }
        free
    }

    /// Starts checking (or, with `repair`, repairing) the filesystem of
    /// `member`: takes the disk out of the shares and unmounts it.
    pub(super) fn check_filesystem(
        &self,
        member: &str,
        repair: bool,
        drop_log: bool,
    ) -> std::result::Result<String, String> {
        let Member::Data(slot) = parse_member(member)? else {
            return Err("only data disks hold filesystems".into());
        };
        let (path, name) = self.free_data_disk(slot)?;
        let filesystem = match self.probe(slot, &path)? {
            crate::fs::Contents::Filesystem(t) => t,
            crate::fs::Contents::Encrypted => {
                return Err(format!(
                    "{name} is encrypted, and not open: unlock it first"
                ));
            }
            _ => {
                // A superblock that is gone: as it was when last seen.
                let states = self.filesystems.lock().unwrap();
                states
                    .get(&slot)
                    .and_then(|s| s.mountable.clone())
                    .ok_or_else(|| format!("no filesystem was found on {name}"))?
            }
        };
        // Refused before the disk leaves the shares.
        command(&filesystem, "", repair, drop_log, 0)?;
        let _waiting = self.snapshots_wait();
        self.take_away(slot, &path, &name)?;
        let check = FsCheck {
            filesystem,
            repair,
            drop_log,
            started: crate::notify::now(),
            ended: None,
            outcome: None,
            message: String::new(),
            said: Vec::new(),
        };
        self.fs_checks.lock().unwrap().insert(slot, check);
        Ok(format!(
            "the filesystem on {name} is being {}; its files are not in the shares until that is \
             done",
            if repair { "repaired" } else { "checked" }
        ))
    }

    /// Mounts the disk again, and gives it back to the shares.
    pub(super) fn back_in_use(&self, slot: usize, path: &Path) {
        self.leaving.lock().unwrap().remove(&slot);
        if let Err(e) = self.probe_and_mount(slot, path) {
            eprintln!(
                "paritasd: {} is not mounted again: {e}",
                member_name(Member::Data(slot))
            );
        }
        self.sync_shares_quietly();
    }

    fn check_fs_now(&self, slot: usize, check: &FsCheck) {
        let name = member_name(Member::Data(slot));
        let devices = self.devices();
        let Some((_, path)) = devices.iter().find(|(s, _)| *s == slot) else {
            return;
        };
        // What a disk that went missing left in the log would look like
        // damage. Mounting it after the check writes it too.
        if !check.drop_log {
            self.replay_log(slot, path, &check.filesystem);
        }
        let outcome = self.run_tool(slot, path, check);
        // Mounted again before it is told, so that what is told is so.
        self.back_in_use(slot, path);
        let mut message = words(outcome, &name, &check.filesystem, check.repair);
        let mounted = self
            .mounted_disks()
            .into_iter()
            .find(|(s, _)| *s == slot)
            .map(|(_, p)| p);
        match &mounted {
            Some(point) if outcome == Outcome::Repaired => {
                let found = crate::shares::host_path(&point.join("lost+found"));
                let some = std::fs::read_dir(found).is_ok_and(|mut d| d.next().is_some());
                if some {
                    message += &format!(
                        " Files whose folder was lost are in {}/lost+found, named by number.",
                        point.display()
                    );
                }
            }
            Some(_) => {}
            None => message += " It is not mounted: its files are not in the shares.",
        }
        eprintln!("paritasd: {message}");
        let level = match (outcome, &mounted) {
            (Outcome::Clean | Outcome::Repaired, Some(_)) => crate::notify::Level::Info,
            (_, Some(_)) => crate::notify::Level::Warning,
            (_, None) => crate::notify::Level::Alert,
        };
        let subject = format!(
            "{}: filesystem {}",
            crate::names::capitalise(&name),
            match outcome {
                Outcome::Clean => "in order",
                Outcome::Damaged => "damaged",
                Outcome::Repaired => "repaired",
                Outcome::LogLeft | Outcome::Failed if check.repair => "not repaired",
                Outcome::LogLeft | Outcome::Failed => "not checked",
            }
        );
        self.options
            .notifier
            .notify(level, subject, message.clone());
        if let Some(c) = self.fs_checks.lock().unwrap().get_mut(&slot) {
            c.message = message;
            c.outcome = Some(outcome);
            c.ended = Some(crate::notify::now());
        }
    }

    /// Mounts and unmounts it, which puts what is in its log in effect.
    fn replay_log(&self, slot: usize, path: &Path, filesystem: &str) {
        let Some(root) = &self.mount_root else {
            return;
        };
        let point = crate::fs::mount_point(root, slot);
        if crate::fs::mount(&locking::inner(path), &point, filesystem).is_ok() {
            if let Err(e) = unmount_busy(&point) {
                eprintln!("paritasd: {e}");
            }
        }
    }

    // The two outputs in one pipe (Rust 1.87): this program is built with a
    // current Rust.
    #[allow(clippy::incompatible_msrv)]
    fn run_tool(&self, slot: usize, path: &Path, check: &FsCheck) -> Outcome {
        let say = |line: String| {
            if let Some(c) = self.fs_checks.lock().unwrap().get_mut(&slot) {
                c.said.push(line);
                let over = c.said.len().saturating_sub(KEPT_LINES);
                c.said.drain(..over);
            }
        };
        // Half of what is free, in MiB.
        let memory = (std::fs::read_to_string("/proc/meminfo")
            .ok()
            .and_then(|t| crate::hardware::parse_meminfo(&t).1)
            .unwrap_or(1 << 30))
            >> 21;
        let device = locking::inner(path).display().to_string();
        let started = command(
            &check.filesystem,
            &device,
            check.repair,
            check.drop_log,
            memory,
        )
        .and_then(|(program, args)| {
            // Both of its outputs in one, as they came.
            let (read, write) = std::io::pipe().map_err(|e| e.to_string())?;
            let errors = write.try_clone().map_err(|e| e.to_string())?;
            std::process::Command::new(program)
                .args(&args)
                .env("LC_ALL", "C")
                .stdin(std::process::Stdio::null())
                .stdout(write)
                .stderr(errors)
                .spawn()
                .map(|child| (child, read))
                .map_err(|e| format!("cannot run {program}: {e}"))
        });
        let (mut child, read) = match started {
            Ok(started) => started,
            Err(e) => {
                say(e);
                return Outcome::Failed;
            }
        };
        thread::scope(|s| {
            s.spawn(|| {
                let mut lines = std::io::BufReader::new(read);
                let mut line = Vec::new();
                while lines.read_until(b'\n', &mut line).is_ok_and(|n| n > 0) {
                    let text = String::from_utf8_lossy(&line);
                    let text = text.rsplit('\r').next().unwrap_or("").trim_end();
                    if !text.is_empty() {
                        say(text.chars().take(300).collect());
                    }
                    line.clear();
                }
            });
            loop {
                match child.try_wait() {
                    Ok(Some(status)) => {
                        break judge(&check.filesystem, check.repair, status.code());
                    }
                    Ok(None) => {}
                    Err(_) => break Outcome::Failed,
                }
                // A look can end at any moment; a repair is let end.
                if !check.repair && self.stopping() {
                    let _ = child.kill();
                }
                thread::sleep(Duration::from_millis(300));
            }
        })
    }
}

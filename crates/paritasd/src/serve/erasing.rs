//! Erasing a disk that is not in the array, or the filesystem of a data
//! disk (see [`crate::erase`]).

use super::*;
use crate::control::DiskInfo;
use crate::erase::{Target, another_disk, partitions, refusal, still_a_member, superblock, wipe};
use paritas_core::format::superblock::Superblock;

/// Erases `disk`, one of `disks` (those that are not in the array or the
/// cache), and not in use: the one with the serial number `seen`, if that is
/// given. `ours` is the array's superblock, if it is known.
pub(super) fn erase_disk(
    (disk, seen): (&Path, Option<&str>),
    disks: &[DiskInfo],
    ours: Option<&Superblock>,
    options: &ServeOptions,
) -> std::result::Result<String, String> {
    let real = std::fs::canonicalize(disk).map_err(|e| format!("{}: {e}", disk.display()))?;
    let Some(info) = disks.iter().find(|d| d.path == real) else {
        return Err(if crate::scan::is_boot_disk(&real) {
            format!(
                "{} is the Paritas boot stick: it is not erased here",
                real.display()
            )
        } else {
            format!(
                "{} is not an unassigned disk: a disk of the array, or the cache's, is not \
                 erased here",
                real.display()
            )
        });
    };
    let why = another_disk(info, seen).or_else(|| refusal(info, ours, options.changes.any()));
    if let Some(why) = why {
        return Err(why);
    }
    // Refused by the kernel if it, or a partition, is mounted or held; and
    // nothing else can take it until this is done.
    let dev = BlockDevice::open(&real, true).map_err(|e| e.to_string())?;
    if let Some(why) = superblock(&dev).and_then(|sb| still_a_member(&real, &sb, ours)) {
        return Err(why);
    }
    let what = [info.model.as_deref(), info.serial.as_deref()];
    let what: Vec<&str> = what.into_iter().flatten().collect();
    let what = match what.is_empty() {
        true => real.display().to_string(),
        false => format!("{} ({})", real.display(), what.join(", ")),
    };
    eprintln!("paritasd: erasing {what}");
    wipe(&dev, &partitions(&real)).map_err(|e| format!("not erased, or not all of it: {e}"))?;
    if let Err(e) = dev.reread_partitions() {
        eprintln!("paritasd: {e}");
    }
    drop(dev);
    match crate::array::is_blank(&real) {
        Ok(true) => Ok(format!("{what} is erased: it is blank now")),
        Ok(false) => Err(format!(
            "{what} still holds what was erased from it: it is failing, or cannot be written to"
        )),
        Err(e) => Err(e.to_string()),
    }
}

impl Shared<'_> {
    pub(super) fn erase(
        &self,
        disk: &str,
        confirm: &str,
        seen: Option<&str>,
    ) -> std::result::Result<String, String> {
        let done = match Target::parse(disk, confirm)? {
            Target::Slot(slot) => self.erase_filesystem(slot),
            Target::Disk(disk) => {
                let sb = self.main.array.superblock();
                self.others(&self.disks_to_spare())
                    .and_then(|disks| erase_disk((&disk, seen), &disks, Some(&sb), self.options))
            }
        };
        self.disks.forget();
        if let Ok(said) = &done {
            eprintln!("paritasd: {said}");
        }
        done
    }

    /// Erases the filesystem of the data disk in `slot`, through the array,
    /// so that parity goes with it: it is taken out of the shares, unmounted,
    /// and is as a disk just added after that.
    fn erase_filesystem(&self, slot: usize) -> std::result::Result<String, String> {
        let (path, name) = self.free_data_disk(slot)?;
        let sb = self.whose(slot).array.superblock();
        let entry = sb.members.iter().find(|e| e.member == Member::Data(slot));
        if entry.is_some_and(|e| e.state.is_missing()) {
            return Err(format!(
                "{name} is missing: its files are made from the other disks. Replace it first"
            ));
        }
        if self.probe(slot, &path)? == crate::fs::Contents::Nothing
            && !self.lost_header(slot, &path)
        {
            return Err(format!("{name} has no filesystem: it can be formatted"));
        }
        {
            let mut formatting = self.formatting.lock().unwrap();
            if formatting.is_some() {
                return Err("a disk is being formatted: that has to end first".into());
            }
            *formatting = Some(slot);
        }
        let done = (|| {
            let _waiting = self.snapshots_wait();
            self.take_away(slot, &path, &name)?;
            if let Err(why) = self.let_go(slot, &path) {
                self.back_in_use(slot, &path);
                return Err(why);
            }
            let encrypted = crate::crypt::has_header(&path);
            let erased = BlockDevice::open(&path, true)
                .and_then(|dev| {
                    eprintln!("paritasd: erasing the filesystem on {name}");
                    if encrypted {
                        // Its keys, without which nobody reads the rest.
                        dev.zero(0, crate::crypt::DATA_OFFSET.min(dev.size()))?;
                    }
                    wipe(&dev, &[])
                })
                .map_err(|e| format!("not erased, or not all of it: {e}"));
            // What was found by a check of it is of the old one.
            if erased.is_ok() {
                self.fs_checks.lock().unwrap().remove(&slot);
                self.forget_header(slot);
            }
            // Whatever is there now: nothing, or, had it failed, all of it.
            self.back_in_use(slot, &path);
            erased.map(|()| {
                format!("the filesystem on {name} is erased, with all its files: format it anew")
            })
        })();
        *self.formatting.lock().unwrap() = None;
        done
    }
}

impl Idle<'_> {
    pub(super) fn erase(
        &self,
        disk: &str,
        confirm: &str,
        seen: Option<&str>,
    ) -> std::result::Result<String, String> {
        let Target::Disk(disk) = Target::parse(disk, confirm)? else {
            return Err(ARRAY_STOPPED.into());
        };
        if self.wanted.lock().unwrap().is_some() {
            return Err("the array is starting".into());
        }
        let find = self.find.lock().unwrap().clone();
        let (sb, mut in_use) = find.array_disks();
        in_use.extend(configured_cache_disks(&self.options.shares_file));
        let done = crate::scan::inventory(sb.as_ref(), &in_use)
            .map_err(|e| e.to_string())
            .and_then(|disks| erase_disk((&disk, seen), &disks, sb.as_ref(), self.options));
        self.stopped.forget();
        self.disks.forget();
        if let Ok(said) = &done {
            eprintln!("paritasd: {said}");
        }
        done
    }
}

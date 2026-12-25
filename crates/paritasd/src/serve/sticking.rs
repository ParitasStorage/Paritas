//! Copying the boot stick to a new one (see [`crate::stick_copy`]).

use super::erasing::erase_disk;
use super::*;
use crate::control::{DiskContents, DiskInfo};
use crate::erase::another_disk;
use crate::notify::Level;
use crate::stick_copy as copy;
use paritas_core::format::superblock::Superblock;

/// Has `disk`, one of `disks` (those that are in no use), become a copy of
/// the boot stick, in the background. `confirm` is its name as typed, and
/// `seen` its serial number as shown.
fn copy_stick(
    (disk, confirm, seen): (&Path, &str, Option<&str>),
    disks: &[DiskInfo],
    ours: Option<&Superblock>,
    options: &ServeOptions,
) -> std::result::Result<String, String> {
    if !crate::stick::status(None).present {
        return Err("this system did not start from a Paritas boot drive".into());
    }
    if confirm.trim() != disk.to_string_lossy() {
        return Err(format!(
            "type the disk's name ({}) to confirm: everything on it is lost",
            disk.display()
        ));
    }
    let real = std::fs::canonicalize(disk).map_err(|e| format!("{}: {e}", disk.display()))?;
    let info = disks.iter().find(|d| d.path == real);
    if let Some(why) = info.and_then(|i| another_disk(i, seen)) {
        return Err(why);
    }
    let needed = copy::total(&crate::shares::host_path(Path::new("/boot")))
        .map_err(|e| format!("/boot: {e}"))?;
    if let Some(why) = info.and_then(|i| copy::too_small(&real, i.bytes, needed)) {
        return Err(why);
    }
    let what = info
        .map(|i| [i.model.as_deref(), i.serial.as_deref()])
        .map(|w| w.into_iter().flatten().collect::<Vec<_>>().join(", "))
        .filter(|w| !w.is_empty())
        .map_or(real.display().to_string(), |w| {
            format!("{} ({w})", real.display())
        });
    options.stick_copy.begin(&what)?;
    // What may be erased is decided there. A blank one has nothing on it.
    let blank = info.is_some_and(|i| i.contents == DiskContents::Blank);
    if !blank && let Err(e) = erase_disk((disk, seen), disks, ours, options) {
        options.stick_copy.end(&Err(e.clone()));
        return Err(e);
    }
    let (copier, notifier) = (options.stick_copy.clone(), options.notifier.clone());
    let said = format!("the boot drive is being copied to {what}");
    eprintln!("paritasd: {said}");
    let started = thread::Builder::new()
        .name("stick-copy".into())
        .spawn(move || {
            let how = copy::make(&real, &copier);
            copier.end(&how);
            match how {
                Ok(()) => notifier.notify(
                    Level::Info,
                    "The new boot drive is ready",
                    format!(
                        "{what} has the system and every setting. Shut the server down, take the \
                         old one out, and start from the new one. Keep the old one: it starts too. \
                         What is changed until then is not on the new one."
                    ),
                ),
                Err(why) => notifier.notify(
                    Level::Warning,
                    "The boot drive was not copied",
                    format!("{what}: {why}. The one in use is as it was."),
                ),
            }
        });
    if let Err(e) = started {
        let why = format!("cannot start a thread: {e}");
        options.stick_copy.end(&Err(why.clone()));
        return Err(why);
    }
    Ok(format!("{said}, in the background"))
}

impl Shared<'_> {
    pub(super) fn copy_stick(
        &self,
        asked: (&Path, &str, Option<&str>),
    ) -> std::result::Result<String, String> {
        let mut in_use: Vec<PathBuf> = self.array.devices().into_iter().map(|(_, p)| p).collect();
        in_use.extend(self.cache_disks());
        in_use.extend(configured_cache_disks(&self.shares_file));
        let sb = self.array.superblock();
        let done = crate::scan::inventory(Some(&sb), &in_use)
            .map_err(|e| e.to_string())
            .and_then(|disks| copy_stick(asked, &disks, Some(&sb), self.options));
        self.disks.forget();
        done
    }
}

impl Idle<'_> {
    pub(super) fn copy_stick(
        &self,
        asked: (&Path, &str, Option<&str>),
    ) -> std::result::Result<String, String> {
        let find = self.find.lock().unwrap().clone();
        let (sb, mut in_use) = find.array_disks();
        in_use.extend(configured_cache_disks(&self.options.shares_file));
        let done = crate::scan::inventory(sb.as_ref(), &in_use)
            .map_err(|e| e.to_string())
            .and_then(|disks| copy_stick(asked, &disks, sb.as_ref(), self.options));
        self.disks.forget();
        done
    }
}

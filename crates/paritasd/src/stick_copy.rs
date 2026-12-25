//! A copy of the boot stick, made while the system runs: for a new one, a
//! larger one, or one to keep in a drawer. The system and every setting are on
//! it, and it starts in the old one's place.
//!
//! The new one gets what the image has (`os/pack.sh`): a GPT with one EFI
//! system partition, FAT32 and called `PARITAS`, by which the system finds
//! it. So only one of the two may be in the server when that starts.
//!
//! Settings can be saved while it is made. Every file is read back from the
//! new stick and compared with the old one's, and what differs is copied
//! again, until nothing does.

use crate::device::BlockDevice;
use crate::gpt::{self, Geometry, Partition};
use crate::random::uuid_v4;
use paritas_core::format::Uuid;
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

const MIB: u64 = 1 << 20;

/// The smallest disk taken: one sold as 8 GB, as the installer has it.
pub const LEAST: u64 = 7 << 30;

/// No more of a disk is used: FAT32 gets slow, and later impossible.
const MOST: u64 = 128 << 30;

/// Room there has to be beside the files: for an update.
const SPARE: u64 = 1 << 30;

/// The name of the filesystem and of the partition, which the system looks
/// for.
const LABEL: &str = "PARITAS";

/// An EFI system partition, as firmware looks for it.
const EFI_SYSTEM: Uuid = Uuid([
    0xc1, 0x2a, 0x73, 0x28, 0xf8, 0x1f, 0x11, 0xd2, 0xba, 0x4b, 0x00, 0xa0, 0xc9, 0x3e, 0xc9, 0x3b,
]);

/// How often what changed meanwhile is copied again.
const ROUNDS: usize = 5;

/// How far a copy is, or how the last one went.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CopyStatus {
    /// The new stick: its path, model and serial number.
    pub disk: String,
    /// What is done of it now, in words.
    pub doing: String,
    /// Bytes copied and compared, and how many that will be.
    pub done: u64,
    /// As above.
    pub total: u64,
    /// When it ended, in seconds since 1970.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished: Option<u64>,
    /// Why it is no copy, if it went wrong.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
}

/// The copy that is made, or was made last. One at a time.
#[derive(Debug, Default)]
pub struct Copier(Mutex<Option<CopyStatus>>);

impl Copier {
    /// How far it is.
    pub fn status(&self) -> Option<CopyStatus> {
        self.0.lock().unwrap().clone()
    }

    /// Takes the turn for a copy to `disk`.
    pub fn begin(&self, disk: &str) -> Result<(), String> {
        let mut now = self.0.lock().unwrap();
        if now.as_ref().is_some_and(|s| s.finished.is_none()) {
            return Err("a boot drive is being copied already: wait until that is done".into());
        }
        *now = Some(CopyStatus {
            disk: disk.into(),
            doing: "Preparing it".into(),
            ..CopyStatus::default()
        });
        Ok(())
    }

    fn update(&self, change: impl FnOnce(&mut CopyStatus)) {
        if let Some(s) = self.0.lock().unwrap().as_mut() {
            change(s);
        }
    }

    /// It is done, or cannot be.
    pub fn end(&self, how: &Result<(), String>) {
        self.update(|s| {
            s.finished = Some(crate::notify::now());
            s.problem = how.as_ref().err().cloned();
        });
    }
}

/// The partition of a stick of `size` bytes with blocks of `block_size`.
fn partition(size: u64, block_size: u32) -> Option<Partition> {
    let g = Geometry::new(size, block_size)?;
    let bs = u64::from(block_size);
    let end = ((g.last_usable_lba + 1) * bs).min(MIB + MOST) / MIB * MIB;
    (end > 2 * MIB).then(|| Partition {
        number: 1,
        type_guid: EFI_SYSTEM,
        unique_guid: uuid_v4(),
        first_lba: MIB / bs,
        last_lba: end / bs - 1,
        name: LABEL.into(),
    })
}

/// Writes the partition table onto `dev`. The disk is blank, or was erased.
pub fn partition_disk(dev: &BlockDevice) -> crate::Result<()> {
    let part = partition(dev.size(), dev.logical_block_size())
        .ok_or_else(|| crate::Error::Invalid(format!("{}: too small", dev.path().display())))?;
    gpt::write(dev, uuid_v4(), &[part])?;
    dev.flush()
}

/// The first partition of `disk`: `/dev/sdb1`, `/dev/nvme0n1p1`.
pub fn first_partition(disk: &Path) -> PathBuf {
    let mut name = disk.as_os_str().to_owned();
    let digit = disk
        .to_string_lossy()
        .ends_with(|c: char| c.is_ascii_digit());
    name.push(if digit { "p1" } else { "1" });
    name.into()
}

/// Every file and folder below `root`, folders before what is in them, with
/// the files' sizes.
fn listed(root: &Path) -> io::Result<Vec<(PathBuf, Option<u64>)>> {
    let mut out = Vec::new();
    let mut todo = vec![PathBuf::new()];
    while let Some(folder) = todo.pop() {
        for e in std::fs::read_dir(root.join(&folder))? {
            let e = e?;
            let rel = folder.join(e.file_name());
            // FAT has nothing but these.
            if e.file_type()?.is_dir() {
                out.push((rel.clone(), None));
                todo.push(rel);
            } else {
                out.push((rel, Some(e.metadata()?.len())));
            }
        }
    }
    Ok(out)
}

/// What the files of `root` take together.
pub fn total(root: &Path) -> io::Result<u64> {
    Ok(listed(root)?.iter().filter_map(|(_, n)| *n).sum())
}

/// Copies a file, durably, and lets go of what the system keeps of it, so
/// that it is read back from the stick.
fn copy_file(from: &Path, to: &Path, moved: &mut dyn FnMut(u64)) -> io::Result<()> {
    let mut source = File::open(from)?;
    let mut target = File::create(to)?;
    let mut buf = vec![0; MIB as usize];
    loop {
        let n = source.read(&mut buf)?;
        if n == 0 {
            break;
        }
        target.write_all(&buf[..n])?;
        moved(n as u64);
    }
    if let Ok(t) = source.metadata().and_then(|m| m.modified()) {
        let _ = target.set_modified(t);
    }
    target.sync_all()?;
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd;
        // SAFETY: an open descriptor.
        unsafe { libc::posix_fadvise(target.as_raw_fd(), 0, 0, libc::POSIX_FADV_DONTNEED) };
    }
    Ok(())
}

/// Whether two files have the same contents.
fn same(a: &Path, b: &Path, moved: &mut dyn FnMut(u64)) -> io::Result<bool> {
    let (mut a, mut b) = (File::open(a)?, File::open(b)?);
    if a.metadata()?.len() != b.metadata()?.len() {
        return Ok(false);
    }
    let (mut x, mut y) = (vec![0; MIB as usize], vec![0; MIB as usize]);
    loop {
        let n = a.read(&mut x)?;
        if n == 0 {
            return Ok(true);
        }
        // Shorter by now, or not readable: not the same.
        if b.read_exact(&mut y[..n]).is_err() || x[..n] != y[..n] {
            return Ok(false);
        }
        moved(n as u64);
    }
}

/// Makes `to` have what `from` has, and nothing else, and compares every
/// file. `from` may be written to meanwhile. `say` is told what is done, and
/// of every piece copied or compared.
pub fn mirror(from: &Path, to: &Path, say: &mut dyn FnMut(&str, u64)) -> Result<(), String> {
    let at = |p: &Path, e: io::Error| format!("{}: {e}", p.display());
    let gone = |e: &io::Error| e.kind() == io::ErrorKind::NotFound;
    let mut left = listed(from).map_err(|e| at(from, e))?;
    for round in 0..ROUNDS {
        for (rel, size) in &left {
            let (source, target) = (from.join(rel), to.join(rel));
            if size.is_none() {
                std::fs::create_dir_all(&target).map_err(|e| at(&target, e))?;
                continue;
            }
            match copy_file(&source, &target, &mut |n| say("Copying", n)) {
                // Removed since: seen when all is compared.
                Err(e) if gone(&e) && !source.exists() => {}
                done => done.map_err(|e| at(&target, e))?,
            }
        }
        // What is there now, and what the new one has of it.
        let now = listed(from).map_err(|e| at(from, e))?;
        let there = listed(to).map_err(|e| at(to, e))?;
        for (rel, _) in there.iter().rev() {
            if !now.iter().any(|(r, _)| r == rel) {
                let old = to.join(rel);
                let removed = std::fs::remove_file(&old).or_else(|_| std::fs::remove_dir_all(&old));
                removed.map_err(|e| at(&old, e))?;
            }
        }
        left.clear();
        for (rel, size) in now {
            let (source, target) = (from.join(&rel), to.join(&rel));
            let right = match size {
                None => target.is_dir(),
                Some(_) => match same(&source, &target, &mut |n| {
                    say(
                        if round == 0 {
                            "Reading it back"
                        } else {
                            "Comparing"
                        },
                        n,
                    )
                }) {
                    Err(e) if gone(&e) => false,
                    done => done.map_err(|e| at(&target, e))?,
                },
            };
            if !right {
                left.push((rel, size));
            }
        }
        if left.is_empty() {
            return Ok(());
        }
    }
    Err(format!(
        "{} is not on the new drive as it is on the old one: the drive is failing, or the file \
         changes all the time",
        left[0].0.display()
    ))
}

/// Why `disk`, of `bytes`, cannot take the `needed` bytes of the stick.
pub fn too_small(disk: &Path, bytes: u64, needed: u64) -> Option<String> {
    let least = LEAST.max(needed + SPARE);
    (bytes < least).then(|| {
        format!(
            "{} is too small: it has {}, and {} are needed",
            disk.display(),
            crate::notify::human_bytes(bytes),
            crate::notify::human_bytes(least)
        )
    })
}

/// Where the new one is mounted while it is made.
#[cfg(target_os = "linux")]
const POINT: &str = "/run/paritas/new-boot-drive";

/// Makes the blank disk `disk` a copy of the stick mounted at `/boot`.
#[cfg(target_os = "linux")]
pub fn make(disk: &Path, copier: &Copier) -> Result<(), String> {
    use crate::fs::{host_run, mount_with, unmount, unmount_lazy};
    use crate::shares::host_path;
    let boot = host_path(Path::new("/boot"));
    let needed = total(&boot).map_err(|e| format!("/boot: {e}"))?;
    copier.update(|s| s.total = 2 * needed);
    {
        let dev = BlockDevice::open(disk, true).map_err(|e| e.to_string())?;
        partition_disk(&dev)
            .and_then(|()| dev.reread_partitions())
            .map_err(|e| e.to_string())?;
    }
    let part = first_partition(disk);
    for _ in 0..100 {
        if part.exists() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let _ = host_run("udevadm", &["settle".as_ref(), "--timeout=10".as_ref()]);
    host_run(
        "mkfs.vfat",
        &[
            "-F".as_ref(),
            "32".as_ref(),
            "-n".as_ref(),
            LABEL.as_ref(),
            part.as_os_str(),
        ],
    )?;
    let point = Path::new(POINT);
    // The settings have secrets: for root only.
    mount_with(&part, point, "vfat", "noatime,umask=077")?;
    let done = mirror(&boot, &host_path(point), &mut |what, n| {
        copier.update(|s| {
            if s.doing != what {
                s.doing = what.into();
            }
            s.done = (s.done + n).min(s.total);
        });
    });
    // Written out, or it is no copy.
    let off = unmount(point);
    if off.is_err() {
        let _ = unmount_lazy(point);
    }
    let _ = std::fs::remove_dir(host_path(point));
    done.and(off)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::tests::TempDisk;

    #[test]
    fn the_partition_is_as_the_image_has_it() {
        let disk = TempDisk::new(200 * MIB);
        let dev = disk.open(true);
        partition_disk(&dev).unwrap();
        let table = gpt::read(&dev).unwrap().unwrap();
        assert_eq!(table.partitions.len(), 1);
        let p = &table.partitions[0];
        assert_eq!(
            p.type_guid.to_string(),
            "c12a7328-f81f-11d2-ba4b-00a0c93ec93b"
        );
        assert_eq!((p.first_lba, p.name.as_str()), (2048, "PARITAS"));
        assert_eq!((p.last_lba + 1) * 512, 199 * MIB);
        // Of a large disk, a part.
        let large = partition(4 << 40, 4096).unwrap();
        assert_eq!((large.last_lba + 1 - large.first_lba) * 4096, MOST);
        assert!(partition(MIB, 512).is_none());
        for (disk, part) in [
            ("/dev/sdb", "/dev/sdb1"),
            ("/dev/nvme0n1", "/dev/nvme0n1p1"),
        ] {
            assert_eq!(first_partition(Path::new(disk)), Path::new(part));
        }
        let small = |bytes, needed| too_small(Path::new("/dev/sdx"), bytes, needed);
        assert!(small(8_000_000_000, 1 << 30).is_none() && small(4 << 30, 1 << 30).is_some());
        assert!(
            small((8 << 30) - 1, 7 << 30)
                .unwrap()
                .contains("8.0 GiB are needed")
        );
    }

    #[test]
    fn a_copy_of_what_changes_meanwhile() {
        let top = std::env::temp_dir().join(format!("paritas-stick-copy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&top);
        let (from, to) = (top.join("old"), top.join("new"));
        std::fs::create_dir_all(from.join("config/state")).unwrap();
        std::fs::create_dir_all(from.join("empty")).unwrap();
        std::fs::create_dir_all(&to).unwrap();
        let large = vec![7; 3 * MIB as usize + 5];
        std::fs::write(from.join("system"), &large).unwrap();
        std::fs::write(from.join("config/state/a"), "1").unwrap();
        std::fs::write(from.join("config/state/b"), "1").unwrap();
        // Left by a round before.
        std::fs::create_dir_all(to.join("old/x")).unwrap();
        assert_eq!(total(&from).unwrap(), large.len() as u64 + 2);
        let (mut told, mut changed) = (0, false);
        mirror(&from, &to, &mut |what, n| {
            told += n;
            if what == "Reading it back" && !changed {
                // Settings are saved, one goes, and one comes.
                changed = true;
                std::fs::write(from.join("config/state/a"), "22").unwrap();
                std::fs::remove_file(from.join("config/state/b")).unwrap();
                std::fs::write(from.join("config/new"), "3").unwrap();
            }
        })
        .unwrap();
        assert!(changed && told >= 2 * large.len() as u64);
        let mut a = listed(&from).unwrap();
        let mut b = listed(&to).unwrap();
        a.sort();
        b.sort();
        assert_eq!(a, b);
        assert_eq!(std::fs::read(to.join("system")).unwrap(), large);
        assert_eq!(std::fs::read(to.join("config/state/a")).unwrap(), b"22");
        std::fs::remove_dir_all(&top).unwrap();
    }

    #[test]
    fn one_at_a_time() {
        let c = Copier::default();
        assert_eq!(c.status(), None);
        c.begin("/dev/sdx").unwrap();
        assert!(c.begin("/dev/sdy").is_err());
        c.end(&Err("it went".into()));
        let s = c.status().unwrap();
        assert!(s.finished.is_some() && s.problem.as_deref() == Some("it went"));
        c.begin("/dev/sdy").unwrap();
        assert_eq!(c.status().unwrap().finished, None);
    }
}

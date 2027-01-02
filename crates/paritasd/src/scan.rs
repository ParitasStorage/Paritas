//! Finding member disks.
//!
//! A disk is a member if its GPT has a Paritas metadata partition. Members
//! are identified by the UUIDs in their superblocks, never by device name,
//! which can change between boots.

use crate::member::MemberDisk;
use crate::{Error, Result};
use paritas_core::format::filling::Filling;
use paritas_core::format::superblock::{CopyStatus, Superblock};
use std::path::{Path, PathBuf};

/// What was found on one disk.
#[derive(Debug)]
pub enum Probe {
    /// Not a Paritas member: no GPT, or no metadata partition.
    NotMember,
    /// A member disk with a valid superblock.
    Member {
        /// The chosen superblock.
        superblock: Superblock,
        /// Whether a copy needs rewriting.
        copies: CopyStatus,
        /// Whether the primary GPT is damaged.
        gpt_needs_repair: bool,
    },
    /// A disk being filled to take a member's place (see
    /// [`paritas_core::format::filling`]): no member yet.
    Filling(Filling),
    /// Looks like a member but cannot be used.
    Unusable(Error),
}

/// Probes one disk, read-only.
pub fn probe(path: &Path) -> Probe {
    let disk = match MemberDisk::open(path, false) {
        Ok(d) => d,
        Err(Error::NotMember(_)) => return Probe::NotMember,
        Err(e) => return Probe::Unusable(e),
    };
    let checked = disk
        .read_superblock()
        .and_then(|(sb, copies)| disk.check_against(&sb).map(|_| (sb, copies)));
    match checked {
        Ok((superblock, copies)) => Probe::Member {
            superblock,
            copies,
            gpt_needs_repair: disk.gpt_needs_repair(),
        },
        // Only without a superblock: a disk that has one is a member.
        Err(e) => match disk.read_filling() {
            Ok(Some(f)) if f.total == disk.layout().data_bytes => Probe::Filling(f),
            _ => Probe::Unusable(e),
        },
    }
}

/// Whether `path` is the disk the system started from (its `/boot`), or, with
/// no disk mounted there, looks like it: a Paritas boot stick that was pulled
/// out and put back.
pub fn is_boot_disk(path: &Path) -> bool {
    sys::is_boot(path)
}

/// The label of the boot stick's partition, by which the Paritas OS finds it.
#[cfg(target_os = "linux")]
const STICK_LABEL: &str = "PARITAS";

/// The numbers ("major:minor") of the devices mounted at `point`, in a
/// `mountinfo` listing.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn mounted_at<'a>(mountinfo: &'a str, point: &str) -> Vec<&'a str> {
    let mounts = mountinfo.lines().filter_map(|l| {
        let mut fields = l.split(' ').skip(2);
        let (device, _root, at) = (fields.next()?, fields.next()?, fields.next()?);
        (at == point).then_some(device)
    });
    mounts.collect()
}

/// What a disk says of itself: its model, serial number, connection
/// (`usb`, `sata`, …) and, on USB, its link speed in Mbit/s.
pub fn describe(path: &Path) -> (Option<String>, Option<String>, Option<String>, Option<u32>) {
    (
        sys::model(path),
        sys::serial(path),
        sys::transport(path),
        sys::link_mbps(path),
    )
}

/// Probes each of `paths`.
pub fn probe_all(paths: &[PathBuf]) -> Vec<(PathBuf, Probe)> {
    paths.iter().map(|p| (p.clone(), probe(p))).collect()
}

/// Whole-disk block devices worth probing, as `/dev/<name>` paths. Skips
/// partitions, empty devices, optical drives, RAM disks and Paritas's own
/// array devices.
pub fn candidates() -> Result<Vec<PathBuf>> {
    sys::candidates()
}

/// The disks on this system other than `in_use` (the running array's
/// disks), with what is on them, for the array `array`, if there is one.
pub fn inventory(
    array: Option<&paritas_core::format::superblock::Superblock>,
    in_use: &[PathBuf],
) -> Result<Vec<crate::control::DiskInfo>> {
    use crate::control::{DiskContents, DiskInfo};
    use crate::names::member_name;
    let canonical = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let in_use: Vec<PathBuf> = in_use.iter().map(|p| canonical(p)).collect();
    let info = |path: PathBuf, bytes: u64, contents: DiskContents| DiskInfo {
        model: sys::model(&path),
        serial: sys::serial(&path),
        transport: sys::transport(&path),
        link_mbps: sys::link_mbps(&path),
        path,
        bytes,
        contents,
        data_bytes: None,
        health: None,
    };
    let mut out = Vec::new();
    for path in candidates()? {
        // The array's disks, and the boot stick: the system's own, shown
        // on its own (Settings › Boot Disk), never a disk to use.
        if in_use.contains(&canonical(&path)) || sys::is_boot(&path) {
            continue;
        }
        if let Some(why) = sys::busy(&path) {
            // A read-only loop device in use is the system's own (such as
            // its root file system image), not a disk that was attached.
            if sys::is_read_only_loop(&path) {
                continue;
            }
            let bytes = crate::device::BlockDevice::open(&path, false).map_or(0, |d| d.size());
            out.push(info(path, bytes, DiskContents::InUse { why }));
            continue;
        }
        let (bytes, data_bytes) = match crate::device::BlockDevice::open(&path, false) {
            Ok(dev) => (
                dev.size(),
                crate::member::Layout::plan(
                    dev.size(),
                    dev.logical_block_size(),
                    crate::member::Role::Data,
                )
                .map_or(0, |l| l.data_bytes),
            ),
            Err(e) => {
                out.push(info(
                    path,
                    0,
                    DiskContents::Unreadable { why: e.to_string() },
                ));
                continue;
            }
        };
        let contents = match probe(&path) {
            Probe::Member { superblock, .. } => {
                let member = member_name(superblock.this_member().member);
                if array.is_some_and(|a| a.array_uuid == superblock.array_uuid) {
                    // Its place is another disk's if the array does not name
                    // it any more.
                    let named = array.is_some_and(|a| {
                        a.members.iter().any(|m| m.uuid == superblock.member_uuid)
                    });
                    if named {
                        DiskContents::ThisArray { member }
                    } else {
                        DiskContents::Replaced { member }
                    }
                } else {
                    DiskContents::OtherArray {
                        array_uuid: superblock.array_uuid.to_string(),
                        member,
                    }
                }
            }
            Probe::Filling(f) => DiskContents::Filling {
                member: member_name(f.member),
            },
            Probe::Unusable(e) => DiskContents::Unreadable { why: e.to_string() },
            Probe::NotMember => match crate::array::is_blank(&path) {
                Ok(true) => DiskContents::Blank,
                Ok(false) => DiskContents::Data,
                Err(e) => DiskContents::Unreadable { why: e.to_string() },
            },
        };
        out.push(DiskInfo {
            data_bytes: Some(data_bytes),
            ..info(path, bytes, contents)
        });
    }
    Ok(out)
}

/// Whether `device` is what is opened of an array's encrypted disk.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn is_an_arrays(device: &Path) -> bool {
    let name = device.strip_prefix("/dev/mapper").ok();
    let name = name.and_then(Path::to_str);
    name.is_some_and(|n| crate::crypt::slot_of(n).is_some())
}

#[cfg(target_os = "linux")]
pub use sys::tagged;

#[cfg(target_os = "linux")]
mod sys {
    use crate::{Error, Result};
    use std::path::{Path, PathBuf};

    const SKIP_PREFIXES: &[&str] = &["ublk", "ram", "zram", "sr", "fd"];

    pub(super) fn candidates() -> Result<Vec<PathBuf>> {
        let class = Path::new("/sys/class/block");
        let mut out = Vec::new();
        for entry in std::fs::read_dir(class).map_err(Error::io(class, "list block devices"))? {
            let entry = entry.map_err(Error::io(class, "list block devices"))?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let sys = entry.path();
            if SKIP_PREFIXES.iter().any(|p| name.starts_with(p))
                || sys.join("partition").exists()
                || super::is_mmc_hardware_area(&name)
            {
                continue;
            }
            let sectors: u64 = std::fs::read_to_string(sys.join("size"))
                .ok()
                .and_then(|s| s.trim().parse().ok())
                .unwrap_or(0);
            if sectors == 0 {
                continue;
            }
            let path = Path::new("/dev").join(name);
            // What is opened of an encrypted disk is no disk of its own.
            if crate::crypt::named(&path) != path {
                continue;
            }
            out.push(path);
        }
        out.sort();
        Ok(out)
    }

    /// The disks and partitions that have `tag` (such as `UUID=…`, as `blkid`
    /// names them): also what is opened of encrypted ones of the cache and the
    /// pools. Never an array's own devices: while this server is not there yet,
    /// whoever reads them waits for it, and it would wait for them.
    pub fn tagged(tag: &str) -> Vec<PathBuf> {
        let all = std::fs::read_dir("/sys/class/block").into_iter().flatten();
        let mut devices: Vec<PathBuf> = all
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|name| !SKIP_PREFIXES.iter().any(|p| name.starts_with(p)))
            .map(|name| crate::crypt::named(&Path::new("/dev").join(name)))
            .filter(|at| !super::is_an_arrays(at))
            .collect();
        devices.sort();
        if devices.is_empty() {
            // Without any named, all would be read.
            return Vec::new();
        }
        let out = std::process::Command::new("blkid")
            .args(["-c", "/dev/null", "-t", tag, "-o", "device"])
            .args(&devices)
            .stdin(std::process::Stdio::null())
            .output();
        let said = out.map(|o| String::from_utf8_lossy(&o.stdout).into_owned());
        said.unwrap_or_default()
            .lines()
            .map(|l| PathBuf::from(l.trim()))
            .filter(|p| !p.as_os_str().is_empty())
            .collect()
    }

    /// Why a disk is in use, if it is: the kernel refuses to open it
    /// exclusively while it or a partition is mounted or held by another
    /// device.
    pub(super) fn busy(path: &Path) -> Option<String> {
        use std::os::unix::fs::OpenOptionsExt;
        let open = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_EXCL | libc::O_CLOEXEC)
            .open(path);
        match open {
            Err(e) if e.raw_os_error() == Some(libc::EBUSY) => {}
            _ => return None,
        }
        let name = path.file_name()?.to_str()?;
        let mounts = mount_points(name);
        if mounts.iter().any(|m| m == "/boot") {
            return Some("the boot stick: mounted at /boot".into());
        }
        if !mounts.is_empty() {
            return Some(format!("mounted at {}", mounts.join(", ")));
        }
        let holders: Vec<String> =
            std::fs::read_dir(Path::new("/sys/class/block").join(name).join("holders"))
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| {
                    let holder = e.file_name().to_string_lossy().into_owned();
                    model(&Path::new("/dev").join(&holder)).unwrap_or(holder)
                })
                .collect();
        Some(if holders.is_empty() {
            "it or a partition on it is mounted or in use".into()
        } else {
            format!("{} is built on it", holders.join(", "))
        })
    }

    /// Whether the system started from this disk: it or a partition is
    /// mounted at `/boot` (the Paritas OS's stick), or no disk is, and it has
    /// a partition labelled as that stick's is. One that was pulled out stays
    /// mounted there, though it is gone; put back, it is another device.
    pub(super) fn is_boot(path: &Path) -> bool {
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            return false;
        };
        if mount_points(name).iter().any(|m| m == "/boot") {
            return true;
        }
        let there = |number: &&str| Path::new("/sys/dev/block").join(number).exists();
        !super::mounted_at(&mountinfo(), "/boot").iter().any(there) && has_stick_partition(name)
    }

    /// Whether the disk `name` has the partition that the Paritas OS looks
    /// for when it starts, by its label.
    fn has_stick_partition(name: &str) -> bool {
        let sys = Path::new("/sys/class/block").join(name);
        let entries = std::fs::read_dir(sys).into_iter().flatten().flatten();
        entries
            .filter(|e| e.path().join("partition").exists())
            .any(|e| {
                let label = std::process::Command::new("blkid")
                    .args(["-p", "-o", "value", "-s", "LABEL"])
                    .arg(Path::new("/dev").join(e.file_name()))
                    .stdin(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .output();
                label.is_ok_and(|l| String::from_utf8_lossy(&l.stdout).trim() == super::STICK_LABEL)
            })
    }

    /// The system's mounts as well as this process's own: `paritas serve`
    /// runs in a mount namespace of its own, made when it starts, which does
    /// not see mounts made later (such as the boot stick's /boot).
    fn mountinfo() -> String {
        ["/proc/1/mountinfo", "/proc/self/mountinfo"]
            .iter()
            .filter_map(|p| std::fs::read_to_string(p).ok())
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Where the disk `name` or its partitions are mounted.
    fn mount_points(name: &str) -> Vec<String> {
        let sys = Path::new("/sys/class/block").join(name);
        let read = |p: &Path| std::fs::read_to_string(p).ok().map(|s| s.trim().to_owned());
        let mut devs: Vec<String> = read(&sys.join("dev")).into_iter().collect();
        for entry in std::fs::read_dir(&sys).into_iter().flatten().flatten() {
            if entry.path().join("partition").exists() {
                devs.extend(read(&entry.path().join("dev")));
            }
        }
        let mut out = Vec::new();
        for line in mountinfo().lines() {
            let fields: Vec<&str> = line.split(' ').collect();
            if fields.len() > 4 && devs.iter().any(|d| d == fields[2]) {
                let point = fields[4].replace("\\040", " ");
                if !out.contains(&point) {
                    out.push(point);
                }
            }
        }
        out
    }

    /// The first non-empty line of a sysfs or udev file.
    fn read_trimmed(path: &Path) -> Option<String> {
        std::fs::read_to_string(path)
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
    }

    /// The disk's serial number: from udev's record (as lsblk shows it),
    /// or the device's own (NVMe, SD and eMMC).
    pub(super) fn serial(path: &Path) -> Option<String> {
        let name = path.file_name()?.to_str()?;
        let sys = Path::new("/sys/class/block").join(name);
        if let Some(dev) = read_trimmed(&sys.join("dev")) {
            let db = std::fs::read_to_string(format!("/run/udev/data/b{dev}")).unwrap_or_default();
            for key in ["E:ID_SERIAL_SHORT=", "E:ID_SCSI_SERIAL="] {
                if let Some(v) = db.lines().find_map(|l| l.strip_prefix(key)) {
                    if !v.trim().is_empty() {
                        return Some(v.trim().to_owned());
                    }
                }
            }
        }
        [sys.join("device/serial"), sys.join("device/device/serial")]
            .iter()
            .find_map(|p| read_trimmed(p))
    }

    /// How the disk is attached, from where it sits in /sys/devices.
    pub(super) fn transport(path: &Path) -> Option<String> {
        let name = path.file_name()?.to_str()?;
        let real = std::fs::canonicalize(Path::new("/sys/class/block").join(name)).ok()?;
        Some(super::transport_of(&real.to_string_lossy())?.into())
    }

    /// The speed of the USB link of the device under `/sys/class/block`,
    /// in Mbit/s.
    pub(super) fn link_mbps(path: &Path) -> Option<u32> {
        let name = path.file_name()?.to_str()?;
        let real = std::fs::canonicalize(Path::new("/sys/class/block").join(name)).ok()?;
        real.ancestors()
            .find(|dir| dir.join("idVendor").exists() && dir.join("speed").exists())
            .and_then(|dir| read_trimmed(&dir.join("speed")))
            .and_then(|s| s.parse::<f64>().ok())
            .map(|mbps| mbps.round() as u32)
    }

    pub(super) fn is_read_only_loop(path: &Path) -> bool {
        path.file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|name| {
                name.starts_with("loop")
                    && read_trimmed(&Path::new("/sys/class/block").join(name).join("ro")).as_deref()
                        == Some("1")
            })
    }

    /// A disk's model, or a device-mapper device's name.
    pub(super) fn model(path: &Path) -> Option<String> {
        let name = path.file_name()?.to_str()?;
        let sys = Path::new("/sys/class/block").join(name);
        [
            sys.join("device/model"),
            sys.join("device/name"),
            sys.join("dm/name"),
        ]
        .iter()
        .find_map(|p| std::fs::read_to_string(p).ok())
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
    }
}

/// Whether `name` is one of an eMMC's hardware boot or replay-protected
/// areas (`mmcblk0boot0`, `mmcblk0rpmb`): small, and not for data.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn is_mmc_hardware_area(name: &str) -> bool {
    name.strip_prefix("mmcblk").is_some_and(|rest| {
        let rest = rest.trim_start_matches(|c: char| c.is_ascii_digit());
        rest.starts_with("boot") || rest.starts_with("rpmb")
    })
}

/// How a block device whose /sys/devices path is `real` is attached.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn transport_of(real: &str) -> Option<&'static str> {
    Some(if real.contains("/usb") {
        "usb"
    } else if real.contains("/nvme") {
        "nvme"
    } else if real.contains("/mmc_host/") {
        "mmc"
    } else if real.contains("/virtio") {
        "virtio"
    } else if real.contains("/end_device-") || real.contains("/sas_") {
        "sas"
    } else if real.contains("/ata") {
        "sata"
    } else {
        return None;
    })
}

#[cfg(not(target_os = "linux"))]
mod sys {
    use crate::{Error, Result};
    use std::path::PathBuf;

    pub(super) fn candidates() -> Result<Vec<PathBuf>> {
        Err(Error::Invalid(
            "scanning for disks is only supported on Linux; name the devices instead".into(),
        ))
    }

    pub(super) fn model(_path: &std::path::Path) -> Option<String> {
        None
    }

    pub(super) fn is_read_only_loop(_path: &std::path::Path) -> bool {
        false
    }

    pub(super) fn serial(_path: &std::path::Path) -> Option<String> {
        None
    }

    pub(super) fn transport(_path: &std::path::Path) -> Option<String> {
        None
    }

    pub(super) fn link_mbps(_path: &std::path::Path) -> Option<u32> {
        None
    }

    pub(super) fn is_boot(_path: &std::path::Path) -> bool {
        false
    }

    pub(super) fn busy(_path: &std::path::Path) -> Option<String> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::{is_mmc_hardware_area, mounted_at, transport_of};

    #[test]
    fn what_an_arrays_encrypted_disk_is_called() {
        use super::is_an_arrays;
        use std::path::Path;
        assert!(is_an_arrays(Path::new("/dev/mapper/paritas-disk3")));
        for other in [
            "/dev/mapper/paritas-fast-6a0c1f0e-1111-4222-8333-444455556666",
            "/dev/mapper/vg-root",
            "/dev/sda1",
        ] {
            assert!(!is_an_arrays(Path::new(other)), "{other}");
        }
    }

    #[test]
    fn what_is_mounted_where() {
        let info = "22 1 8:1 / / rw - ext4 /dev/sda1 rw\n\
                    40 22 8:17 / /boot rw,noatime shared:5 - vfat /dev/sdb1 rw\n\
                    41 22 8:17 /x /boot/config rw - vfat /dev/sdb1 rw\n";
        assert_eq!(mounted_at(info, "/boot"), ["8:17"]);
        assert_eq!(mounted_at(info, "/"), ["8:1"]);
        assert!(mounted_at(info, "/bo").is_empty() && mounted_at(info, "/mnt").is_empty());
        // A folder below it, or a source of that name, is not it; lines cut
        // short are nothing.
        let none = "41 22 8:17 /boot /srv rw - vfat /boot rw\n\n42 22\n43 22 8:17 /boot";
        assert!(mounted_at(none, "/boot").is_empty());
        // One that was pulled out, with another mounted over it.
        let two = "40 22 8:17 / /boot rw - vfat /dev/sdb1 rw\n\
                   44 40 8:33 / /boot rw - vfat /dev/sdc1 rw";
        assert_eq!(mounted_at(two, "/boot"), ["8:17", "8:33"]);
    }

    #[test]
    fn mmc_hardware_areas() {
        assert!(is_mmc_hardware_area("mmcblk0boot0"));
        assert!(is_mmc_hardware_area("mmcblk1boot1"));
        assert!(is_mmc_hardware_area("mmcblk0rpmb"));
        assert!(!is_mmc_hardware_area("mmcblk0"));
        assert!(!is_mmc_hardware_area("sda"));
    }

    #[test]
    fn transports() {
        let cases = [
            (
                "/sys/devices/pci0000:00/0000:00:15.0/usb1/1-1/1-1.3/1-1.3:1.0/host2/target2:0:0/2:0:0:0/block/sdb",
                Some("usb"),
            ),
            (
                "/sys/devices/pci0000:00/0000:00:12.0/ata1/host0/target0:0:0/0:0:0:0/block/sda",
                Some("sata"),
            ),
            (
                "/sys/devices/pci0000:00/0000:00:1d.0/0000:02:00.0/nvme/nvme0/nvme0n1",
                Some("nvme"),
            ),
            (
                "/sys/devices/pci0000:00/0000:00:01.0/0000:01:00.0/host0/port-0:0/end_device-0:0/target0:0:0/0:0:0:0/block/sdc",
                Some("sas"),
            ),
            (
                "/sys/devices/pci0000:00/0000:00:1c.0/mmc_host/mmc0/mmc0:0001/block/mmcblk0",
                Some("mmc"),
            ),
            (
                "/sys/devices/pci0000:00/0000:00:04.0/virtio1/block/vda",
                Some("virtio"),
            ),
            ("/sys/devices/virtual/block/dm-0", None),
        ];
        for (path, want) in cases {
            assert_eq!(transport_of(path), want, "{path}");
        }
    }
}

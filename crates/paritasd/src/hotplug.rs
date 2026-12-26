//! Hot-swapping disks: spinning a disk down and detaching it from the
//! kernel so it can be pulled out, and rescanning for disks put in.
//!
//! Detaching works on SCSI and SATA disks (`sd`): their cache is flushed and
//! they are told to stop (SCSI START STOP UNIT, which the kernel's ATA layer
//! turns into STANDBY IMMEDIATE), then removed through
//! `/sys/block/<disk>/device/delete`. Rescanning asks every SCSI host to
//! look for new disks.

use crate::{Error, Result};
use std::path::Path;

/// Spins `disk` down and detaches it. Refused if it is mounted, held by
/// another device, or open exclusively (as the array's disks are). A disk
/// that cannot be spun down (one that is failing, say) is detached anyway,
/// and the message says so.
pub fn spin_down_and_detach(disk: &Path) -> Result<String> {
    sys::spin_down_and_detach(disk)
}

/// Asks every SCSI host to look for disks put in since. Returns how many
/// hosts were asked.
pub fn rescan() -> Result<usize> {
    sys::rescan()
}

/// Sends a SCSI command that moves no data to the device open as `file`
/// (through `SG_IO`), waiting up to a minute.
#[cfg(target_os = "linux")]
pub(crate) fn scsi_command(file: &std::fs::File, cdb: &[u8]) -> std::result::Result<(), String> {
    sys::scsi(file, cdb)
}

/// Whether the disk open as `file` sleeps, which does not wake it: `None` if
/// it does not say (ATA CHECK POWER MODE, which SAS disks do not know).
#[cfg(target_os = "linux")]
pub(crate) fn sleeps(file: &std::fs::File) -> Option<bool> {
    // ATA PASS-THROUGH (16), non-data, with the registers handed back.
    let mut ata = [0u8; 16];
    ata[0] = 0x85;
    ata[1] = 3 << 1;
    ata[2] = 0x20;
    ata[14] = 0xe5;
    let (_, sense) = sys::send(file, &ata, 5_000).ok()?;
    power_mode(&sense)
}

/// What the sense data of CHECK POWER MODE says: whether the disk sleeps.
#[cfg(any(test, target_os = "linux"))]
fn power_mode(sense: &[u8]) -> Option<bool> {
    let (status, count) = match sense.first()? & 0x7f {
        // Descriptors, the first of them the ATA status one.
        0x72 if sense.get(8..10)? == [0x09, 0x0c] => (*sense.get(21)?, *sense.get(13)?),
        0x70 => (*sense.get(4)?, *sense.get(6)?),
        _ => return None,
    };
    // Ready, and without an error.
    if status & 0x41 != 0x40 {
        return None;
    }
    // Standby (also by a timer of its own), or spun down with a cache in use.
    Some(matches!(count, 0x00 | 0x01 | 0x40))
}

#[cfg(target_os = "linux")]
mod sys {
    use super::*;
    use std::fs::OpenOptions;
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::OpenOptionsExt;
    use std::path::PathBuf;

    /// `SG_IO` from <scsi/sg.h>.
    const SG_IO: libc::c_ulong = 0x2285;
    const SG_DXFER_NONE: libc::c_int = -1;
    /// Commands get this long, in milliseconds (a disk can take a while to
    /// flush a large cache).
    const TIMEOUT_MS: libc::c_uint = 60_000;

    /// `struct sg_io_hdr` from <scsi/sg.h>.
    #[repr(C)]
    pub(super) struct SgIoHdr {
        interface_id: libc::c_int,
        dxfer_direction: libc::c_int,
        cmd_len: libc::c_uchar,
        mx_sb_len: libc::c_uchar,
        iovec_count: libc::c_ushort,
        dxfer_len: libc::c_uint,
        dxferp: *mut libc::c_void,
        cmdp: *const libc::c_uchar,
        sbp: *mut libc::c_uchar,
        timeout: libc::c_uint,
        flags: libc::c_uint,
        pack_id: libc::c_int,
        usr_ptr: *mut libc::c_void,
        status: libc::c_uchar,
        masked_status: libc::c_uchar,
        msg_status: libc::c_uchar,
        sb_len_wr: libc::c_uchar,
        host_status: libc::c_ushort,
        driver_status: libc::c_ushort,
        resid: libc::c_int,
        duration: libc::c_uint,
        info: libc::c_uint,
    }

    /// Sends a SCSI command that moves no data.
    pub(super) fn scsi(file: &std::fs::File, cdb: &[u8]) -> std::result::Result<(), String> {
        let (hdr, sense) = send(file, cdb, TIMEOUT_MS)?;
        if hdr.status != 0 || hdr.host_status != 0 || (hdr.driver_status & !0x08) != 0 {
            let sense_key = if hdr.sb_len_wr > 2 {
                sense[2] & 0x0f
            } else {
                0
            };
            return Err(format!(
                "status {:#x}, host status {:#x}, driver status {:#x}, sense key {sense_key:#x}",
                hdr.status, hdr.host_status, hdr.driver_status
            ));
        }
        Ok(())
    }

    /// Sends a SCSI command that moves no data: what came of it, and the sense
    /// data.
    pub(super) fn send(
        file: &std::fs::File,
        cdb: &[u8],
        timeout: libc::c_uint,
    ) -> std::result::Result<(SgIoHdr, [u8; 32]), String> {
        let mut sense = [0u8; 32];
        let mut hdr = SgIoHdr {
            interface_id: b'S' as libc::c_int,
            dxfer_direction: SG_DXFER_NONE,
            cmd_len: cdb.len() as u8,
            mx_sb_len: sense.len() as u8,
            iovec_count: 0,
            dxfer_len: 0,
            dxferp: std::ptr::null_mut(),
            cmdp: cdb.as_ptr(),
            sbp: sense.as_mut_ptr(),
            timeout,
            flags: 0,
            pack_id: 0,
            usr_ptr: std::ptr::null_mut(),
            status: 0,
            masked_status: 0,
            msg_status: 0,
            sb_len_wr: 0,
            host_status: 0,
            driver_status: 0,
            resid: 0,
            duration: 0,
            info: 0,
        };
        // SAFETY: SG_IO reads `hdr` and the command, and writes `hdr` and at
        // most `mx_sb_len` bytes of sense data; all outlive the call.
        let r = unsafe { libc::ioctl(file.as_raw_fd(), SG_IO, &mut hdr) };
        if r < 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
        Ok((hdr, sense))
    }

    /// The kernel name of a whole disk (`sdb` for `/dev/sdb` or a link to
    /// it).
    fn kernel_name(disk: &Path) -> Result<String> {
        let real: PathBuf = std::fs::canonicalize(disk).map_err(Error::io(disk, "find"))?;
        let name = real
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| Error::Invalid(format!("{} is not a disk", disk.display())))?
            .to_owned();
        let sys = Path::new("/sys/class/block").join(&name);
        if sys.join("partition").exists() {
            return Err(Error::Invalid(format!(
                "{} is a partition; name the whole disk",
                disk.display()
            )));
        }
        if !sys.exists() {
            return Err(Error::Invalid(format!(
                "{} is not a block device",
                disk.display()
            )));
        }
        Ok(name)
    }

    pub(super) fn spin_down_and_detach(disk: &Path) -> Result<String> {
        let name = kernel_name(disk)?;
        let delete = Path::new("/sys/block").join(&name).join("device/delete");
        if !delete.exists() {
            return Err(Error::Invalid(format!(
                "{} cannot be detached: only SCSI and SATA disks (sd) can",
                disk.display()
            )));
        }
        let dev = Path::new("/dev").join(&name);
        // An exclusive open fails while the disk is mounted, held by another
        // device, or open exclusively elsewhere, and keeps it so meanwhile.
        let file = match OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_EXCL | libc::O_CLOEXEC | libc::O_NONBLOCK)
            .open(&dev)
        {
            Ok(f) => f,
            Err(e) if e.raw_os_error() == Some(libc::EBUSY) => {
                return Err(Error::State(format!(
                    "{} is in use (mounted, part of the array, or under another device); \
                     it cannot be detached",
                    dev.display()
                )));
            }
            Err(e) => return Err(Error::io(&dev, "open")(e)),
        };
        // SYNCHRONIZE CACHE (10), then START STOP UNIT with START = 0.
        let flushed = scsi(&file, &[0x35, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        let stopped = flushed
            .clone()
            .and_then(|()| scsi(&file, &[0x1b, 0, 0, 0, 0x00, 0]));
        drop(file);
        std::fs::write(&delete, "1").map_err(Error::io(&delete, "detach"))?;
        Ok(match stopped {
            Ok(()) => format!(
                "{} is spun down and detached: it can be pulled out now",
                dev.display()
            ),
            Err(why) => format!(
                "{} is detached, but could not be spun down first ({why}); \
                 it can be pulled out now (hot-swap bays allow a spinning disk to be pulled)",
                dev.display()
            ),
        })
    }

    pub(super) fn rescan() -> Result<usize> {
        let hosts = Path::new("/sys/class/scsi_host");
        let mut asked = 0;
        let mut last_error = None;
        for entry in std::fs::read_dir(hosts).map_err(Error::io(hosts, "list"))? {
            let scan = entry.map_err(Error::io(hosts, "list"))?.path().join("scan");
            match std::fs::write(&scan, "- - -") {
                Ok(()) => asked += 1,
                Err(e) => last_error = Some(Error::io(&scan, "rescan")(e)),
            }
        }
        match (asked, last_error) {
            (0, Some(e)) => Err(e),
            _ => Ok(asked),
        }
    }
}

#[cfg(not(target_os = "linux"))]
mod sys {
    use super::*;

    pub(super) fn spin_down_and_detach(_disk: &Path) -> Result<String> {
        Err(Error::Invalid(
            "detaching disks is only supported on Linux".into(),
        ))
    }

    pub(super) fn rescan() -> Result<usize> {
        Err(Error::Invalid(
            "rescanning for disks is only supported on Linux".into(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_disk_says_of_its_sleep() {
        let mut sense = [0u8; 32];
        sense[..10].copy_from_slice(&[0x72, 1, 0, 0x1d, 0, 0, 0, 14, 0x09, 0x0c]);
        sense[21] = 0x50;
        for (count, sleeps) in [
            (0, true),
            (1, true),
            (0x40, true),
            (0x80, false),
            (0xff, false),
        ] {
            sense[13] = count;
            assert_eq!(power_mode(&sense), Some(sleeps), "{count:#x}");
        }
        // The command failed, or this is another kind of answer.
        sense[21] = 0x51;
        assert_eq!(power_mode(&sense), None);
        let mut fixed = [0u8; 18];
        fixed[0] = 0x70;
        fixed[4] = 0x50;
        assert_eq!(power_mode(&fixed), Some(true));
        fixed[6] = 0xff;
        assert_eq!(power_mode(&fixed), Some(false));
        // Two USB bridges that do not take the command, as they said so.
        for why in [0x24, 0x20] {
            let mut refused = [0u8; 18];
            refused[..13].copy_from_slice(&[0x70, 0, 5, 0, 0, 0, 0, 10, 0, 0, 0, 0, why]);
            assert_eq!(power_mode(&refused), None);
        }
        assert_eq!(power_mode(&[]), None);
        assert_eq!(power_mode(&[0; 32]), None);
    }
}

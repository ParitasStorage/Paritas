//! Positional I/O on a block device, or on a plain file standing in for one.
//!
//! On Linux, block devices are opened with `O_DIRECT`, so reads and writes
//! bypass the page cache and [`BlockDevice::flush`] makes them durable. A
//! device opened for writing is also opened with `O_EXCL`, which the kernel
//! refuses if the disk or any of its partitions is mounted or claimed (for
//! example by md, LVM or another Paritas process).
//!
//! Reads, writes and flushes run on a worker thread, through an aligned
//! buffer of their own, and are given up after a deadline (see
//! [`crate::deadline`]): a disk that hangs fails with an error (see
//! [`Error::is_hung`]) instead of holding its caller.
//!
//! A member disk's partitions are made read-only ([`BlockDevice::protect_partitions`]):
//! writing to one directly (mounting its filesystem is enough) would change
//! the data under parity without updating it. Paritas writes through the
//! whole disk, which the flag does not affect.

use crate::aligned::AlignedBuf;
use crate::{Error, Result};
use std::fs::{File, OpenOptions};
use std::io::{Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// Logical block size assumed for plain files.
pub const FILE_BLOCK_SIZE: u32 = 512;

/// An open block device (or file).
#[derive(Debug)]
pub struct BlockDevice {
    file: Arc<File>,
    path: PathBuf,
    size: u64,
    logical_block_size: u32,
    is_block_device: bool,
    /// How long an I/O may take, in milliseconds (see [`crate::deadline`]).
    deadline_ms: AtomicU64,
    /// A delay before every I/O, in milliseconds, to simulate a hang in tests.
    stall_ms: Arc<AtomicU64>,
    /// When it was last used, in milliseconds since [`began`]; 0 if never.
    used_ms: AtomicU64,
}

/// The time that [`BlockDevice`] counts from.
fn began() -> std::time::Instant {
    static BEGAN: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    *BEGAN.get_or_init(std::time::Instant::now)
}

impl BlockDevice {
    /// Opens a device. `writable` also requests exclusive access on Linux.
    pub fn open(path: &Path, writable: bool) -> Result<BlockDevice> {
        let mut options = OpenOptions::new();
        options.read(true).write(writable);
        let is_block_device = sys::is_block_device(path);
        sys::set_flags(&mut options, is_block_device, writable);
        let mut file = options.open(path).map_err(|e| {
            if writable && e.raw_os_error() == Some(16) {
                // EBUSY: the exclusive open found the disk held.
                Error::State(format!(
                    "{} is in use by something else (mounted, part of another \
                     device, or held by another paritas command such as an \
                     offline check)",
                    path.display()
                ))
            } else {
                Error::io(path, if writable { "open for writing" } else { "open" })(e)
            }
        })?;
        let size = file
            .seek(SeekFrom::End(0))
            .map_err(Error::io(path, "get size"))?;
        let logical_block_size = if is_block_device {
            sys::logical_block_size(&file).map_err(Error::io(path, "get logical block size"))?
        } else {
            FILE_BLOCK_SIZE
        };
        Ok(BlockDevice {
            file: Arc::new(file),
            path: path.to_path_buf(),
            size,
            logical_block_size,
            is_block_device,
            deadline_ms: AtomicU64::new(crate::deadline::IO_DEADLINE.as_millis() as u64),
            stall_ms: Arc::new(AtomicU64::new(0)),
            used_ms: AtomicU64::new(0),
        })
    }

    /// Overrides the logical block size of a plain file, to test 4 KiB-sector layouts.
    pub fn with_file_block_size(mut self, block_size: u32) -> BlockDevice {
        assert!(
            !self.is_block_device,
            "only plain files can override the block size"
        );
        assert!(block_size.is_power_of_two() && (512..=4096).contains(&block_size));
        self.logical_block_size = block_size;
        self
    }

    /// The path it was opened by.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Size in bytes.
    pub fn size(&self) -> u64 {
        self.size
    }

    /// Logical block (sector) size in bytes: the unit of addressing and of direct I/O.
    pub fn logical_block_size(&self) -> u32 {
        self.logical_block_size
    }

    /// Whether this is a real block device rather than a file.
    pub fn is_block_device(&self) -> bool {
        self.is_block_device
    }

    fn check_range(&self, offset: u64, len: usize, action: &'static str) -> Result<()> {
        let bs = self.logical_block_size as u64;
        let end = offset.checked_add(len as u64);
        if offset % bs != 0 || len as u64 % bs != 0 || end.is_none_or(|e| e > self.size) {
            return Err(Error::Invalid(format!(
                "{}: {action} of {len} bytes at {offset} is unaligned or past the end ({} bytes, {bs}-byte blocks)",
                self.path.display(),
                self.size
            )));
        }
        Ok(())
    }

    /// Makes every I/O wait `stall` first and give up after `deadline`
    /// (zero: never), to simulate a disk that hangs. For tests.
    #[doc(hidden)]
    pub fn simulate_hang(&self, stall: Duration, deadline: Duration) {
        self.stall_ms
            .store(stall.as_millis() as u64, Ordering::SeqCst);
        self.deadline_ms
            .store(deadline.as_millis() as u64, Ordering::SeqCst);
    }

    /// Before a disk that may sleep is used: waits for its turn to spin up,
    /// if disks have to do so in turn (see [`crate::spinup`]). This is not
    /// counted as the disk hanging.
    fn come_up(&self) -> Option<crate::spinup::Starting<'static>> {
        let gate = crate::spinup::gate();
        if !self.is_block_device || !gate.limits() {
            return None;
        }
        let used = self.used_ms.load(Ordering::Relaxed);
        let now = began().elapsed().as_millis() as u64;
        if used > 0 && now.saturating_sub(used) < crate::spinup::AWAKE_FOR.as_millis() as u64 {
            return None;
        }
        let file = self.file.clone();
        let says = crate::deadline::within(Duration::from_secs(10), move || sys::sleeps(&file));
        // One that does not say: as the server had it last.
        let sleeps = says.flatten().unwrap_or_else(|| gate.slept(&self.path));
        gate.wait(&self.path, sleeps)
    }

    /// Runs `op` with the file on a worker thread, waiting for it up to the
    /// deadline: past that, fails with a timeout (see [`Error::is_hung`]).
    fn within<T: Send + 'static>(
        &self,
        action: &'static str,
        op: impl FnOnce(&File) -> std::io::Result<T> + Send + 'static,
    ) -> Result<T> {
        let deadline = Duration::from_millis(self.deadline_ms.load(Ordering::SeqCst));
        let file = self.file.clone();
        let stall = self.stall_ms.clone();
        let coming_up = self.come_up();
        let r = crate::deadline::within(deadline, move || {
            let stall = stall.load(Ordering::SeqCst);
            if stall > 0 {
                std::thread::sleep(Duration::from_millis(stall));
            }
            op(&file)
        });
        let now = began().elapsed().as_millis() as u64;
        self.used_ms.store(now.max(1), Ordering::Relaxed);
        drop(coming_up);
        match r {
            Some(r) => r.map_err(Error::io(&self.path, action)),
            None => Err(Error::Io {
                path: self.path.clone(),
                action,
                source: std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    format!(
                        "no answer in {} s: the disk hangs",
                        deadline.as_secs_f64().round()
                    ),
                ),
            }),
        }
    }

    /// Reads exactly `buf.len()` bytes at `offset`. Both must be multiples of
    /// the logical block size.
    pub fn read_at(&self, buf: &mut [u8], offset: u64) -> Result<()> {
        self.check_range(offset, buf.len(), "read")?;
        let len = buf.len();
        let data = self.within(crate::error::READ, move |file| {
            let mut data = AlignedBuf::zeroed(len);
            sys::read_exact_at(file, &mut data, offset).map(|()| data)
        })?;
        buf.copy_from_slice(&data);
        Ok(())
    }

    /// Writes all of `buf` at `offset`. Both must be multiples of the logical
    /// block size. Not durable until [`flush`](Self::flush).
    pub fn write_at(&self, buf: &[u8], offset: u64) -> Result<()> {
        self.check_range(offset, buf.len(), "write")?;
        let data = AlignedBuf::padded_copy(buf, self.logical_block_size as usize);
        self.within(crate::error::WRITE, move |file| {
            sys::write_all_at(file, &data, offset)
        })
    }

    /// Writes zeros over `[offset, offset + len)`.
    pub fn zero(&self, offset: u64, len: u64) -> Result<()> {
        const CHUNK: u64 = 1 << 20;
        let zeros = AlignedBuf::zeroed(CHUNK as usize);
        let mut at = offset;
        while at < offset + len {
            let n = CHUNK.min(offset + len - at) as usize;
            self.write_at(&zeros[..n], at)?;
            at += n as u64;
        }
        Ok(())
    }

    /// Makes every completed write durable (fdatasync, which flushes the disk's cache).
    pub fn flush(&self) -> Result<()> {
        self.within("flush", |file| file.sync_data())
    }

    /// Asks the kernel to re-read the partition table, so partition devices
    /// appear. Does nothing for plain files, devices that cannot have
    /// partitions, or outside Linux.
    pub fn reread_partitions(&self) -> Result<()> {
        if self.is_block_device {
            // Whoever looks at what was just written there, such as udev, holds a
            // partition for a moment.
            let since = std::time::Instant::now();
            loop {
                match sys::reread_partitions(&self.file) {
                    Err(e)
                        if e.kind() == std::io::ErrorKind::ResourceBusy
                            && since.elapsed() < std::time::Duration::from_secs(5) =>
                    {
                        std::thread::sleep(std::time::Duration::from_millis(200));
                    }
                    done => return done.map_err(Error::io(&self.path, "re-read partitions")),
                }
            }
        } else {
            Ok(())
        }
    }

    /// Makes the device's partitions read-only in the kernel (`blockdev
    /// --setro`), so that nothing writes to them directly: a filesystem on
    /// one then mounts read-only, or not at all if its journal needs
    /// replaying. The whole device stays writable. The flag lasts until the
    /// partitions are created again (a re-read of the partition table), and
    /// the udev rule Paritas ships sets it again then. Does nothing for
    /// plain files or outside Linux. Returns how many partitions it set.
    pub fn protect_partitions(&self) -> Result<usize> {
        match self.device_number() {
            Some(number) if self.is_block_device => sys::protect_partitions(number)
                .map_err(Error::io(&self.path, "make its partitions read-only")),
            _ => Ok(0),
        }
    }

    /// The device number (major, minor) of a block device.
    pub fn device_number(&self) -> Option<(u32, u32)> {
        if self.is_block_device {
            sys::device_number(&self.file)
        } else {
            None
        }
    }
}

#[cfg(target_os = "linux")]
mod sys {
    use std::fs::{File, OpenOptions};
    use std::io;
    use std::os::unix::fs::{FileExt, FileTypeExt, MetadataExt, OpenOptionsExt};
    use std::os::unix::io::AsRawFd;
    use std::path::Path;

    const BLKSSZGET: libc::c_ulong = 0x1268;
    const BLKRRPART: libc::c_ulong = 0x125f;

    pub(super) fn is_block_device(path: &Path) -> bool {
        std::fs::metadata(path).is_ok_and(|m| m.file_type().is_block_device())
    }

    /// Whether the disk sleeps, as far as it says. A solid-state one never does.
    pub(super) fn sleeps(file: &File) -> Option<bool> {
        let number = file.metadata().ok()?.rdev();
        let (major, minor) = (libc::major(number), libc::minor(number));
        let queue = format!("/sys/dev/block/{major}:{minor}/queue/rotational");
        if std::fs::read_to_string(queue).is_ok_and(|t| t.trim() == "0") {
            return Some(false);
        }
        crate::hotplug::sleeps(file)
    }

    pub(super) fn set_flags(options: &mut OpenOptions, block_device: bool, writable: bool) {
        let mut flags = libc::O_CLOEXEC;
        if block_device {
            flags |= libc::O_DIRECT;
            if writable {
                flags |= libc::O_EXCL;
            }
        }
        options.custom_flags(flags);
    }

    pub(super) fn logical_block_size(file: &File) -> io::Result<u32> {
        let mut size: libc::c_int = 0;
        // SAFETY: BLKSSZGET writes one int through the pointer, which is valid.
        let r = unsafe { libc::ioctl(file.as_raw_fd(), BLKSSZGET, &mut size) };
        if r < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(size as u32)
    }

    pub(super) fn reread_partitions(file: &File) -> io::Result<()> {
        // SAFETY: BLKRRPART takes no argument.
        let r = unsafe { libc::ioctl(file.as_raw_fd(), BLKRRPART) };
        if r < 0 {
            let e = io::Error::last_os_error();
            // EINVAL: the device cannot have partitions (device-mapper, or a
            // loop device without partition scanning), so there is nothing
            // to re-read.
            if e.raw_os_error() != Some(libc::EINVAL) {
                return Err(e);
            }
        }
        Ok(())
    }

    pub(super) fn device_number(file: &File) -> Option<(u32, u32)> {
        let rdev = file.metadata().ok()?.rdev();
        Some((libc::major(rdev), libc::minor(rdev)))
    }

    const BLKROSET: libc::c_ulong = 0x125d;

    pub(super) fn protect_partitions((major, minor): (u32, u32)) -> io::Result<usize> {
        let dir = Path::new("/sys/dev/block").join(format!("{major}:{minor}"));
        let mut set = 0;
        for entry in std::fs::read_dir(&dir)? {
            let entry = entry?;
            if !entry.path().join("partition").exists() {
                continue;
            }
            let node = Path::new("/dev").join(entry.file_name());
            let file = OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_CLOEXEC)
                .open(&node)?;
            let on: libc::c_int = 1;
            // SAFETY: BLKROSET reads one int through the pointer, which is valid.
            let r = unsafe { libc::ioctl(file.as_raw_fd(), BLKROSET, &on) };
            if r < 0 {
                return Err(io::Error::last_os_error());
            }
            set += 1;
        }
        Ok(set)
    }

    pub(super) fn read_exact_at(file: &File, buf: &mut [u8], offset: u64) -> io::Result<()> {
        file.read_exact_at(buf, offset)
    }

    pub(super) fn write_all_at(file: &File, buf: &[u8], offset: u64) -> io::Result<()> {
        file.write_all_at(buf, offset)
    }
}

#[cfg(not(target_os = "linux"))]
mod sys {
    use std::fs::{File, OpenOptions};
    use std::io;
    use std::path::Path;

    pub(super) fn is_block_device(_path: &Path) -> bool {
        false
    }

    pub(super) fn sleeps(_file: &File) -> Option<bool> {
        None
    }

    pub(super) fn set_flags(_options: &mut OpenOptions, _block_device: bool, _writable: bool) {}

    pub(super) fn logical_block_size(_file: &File) -> io::Result<u32> {
        Ok(super::FILE_BLOCK_SIZE)
    }

    pub(super) fn reread_partitions(_file: &File) -> io::Result<()> {
        Ok(())
    }

    pub(super) fn device_number(_file: &File) -> Option<(u32, u32)> {
        None
    }

    pub(super) fn protect_partitions(_number: (u32, u32)) -> io::Result<usize> {
        Ok(0)
    }

    #[cfg(unix)]
    pub(super) fn read_exact_at(file: &File, buf: &mut [u8], offset: u64) -> io::Result<()> {
        std::os::unix::fs::FileExt::read_exact_at(file, buf, offset)
    }

    #[cfg(unix)]
    pub(super) fn write_all_at(file: &File, buf: &[u8], offset: u64) -> io::Result<()> {
        std::os::unix::fs::FileExt::write_all_at(file, buf, offset)
    }

    #[cfg(windows)]
    pub(super) fn read_exact_at(
        file: &File,
        mut buf: &mut [u8],
        mut offset: u64,
    ) -> io::Result<()> {
        use std::os::windows::fs::FileExt;
        while !buf.is_empty() {
            match file.seek_read(buf, offset)? {
                0 => return Err(io::ErrorKind::UnexpectedEof.into()),
                n => {
                    buf = &mut buf[n..];
                    offset += n as u64;
                }
            }
        }
        Ok(())
    }

    #[cfg(windows)]
    pub(super) fn write_all_at(file: &File, mut buf: &[u8], mut offset: u64) -> io::Result<()> {
        use std::os::windows::fs::FileExt;
        while !buf.is_empty() {
            match file.seek_write(buf, offset)? {
                0 => return Err(io::ErrorKind::WriteZero.into()),
                n => {
                    buf = &buf[n..];
                    offset += n as u64;
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    /// A temporary file standing in for a disk, deleted on drop.
    pub(crate) struct TempDisk {
        pub(crate) path: PathBuf,
    }

    impl TempDisk {
        pub(crate) fn new(size: u64) -> TempDisk {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let path = std::env::temp_dir().join(format!(
                "paritas-test-{}-{}.img",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            File::create(&path).unwrap().set_len(size).unwrap();
            TempDisk { path }
        }

        pub(crate) fn open(&self, writable: bool) -> BlockDevice {
            BlockDevice::open(&self.path, writable).unwrap()
        }
    }

    impl Drop for TempDisk {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.path);
        }
    }

    #[test]
    fn positional_io() {
        let disk = TempDisk::new(1 << 20);
        let dev = disk.open(true);
        assert_eq!(dev.size(), 1 << 20);
        assert!(!dev.is_block_device());
        let data: Vec<u8> = (0..1024).map(|i| i as u8).collect();
        dev.write_at(&data, 4096).unwrap();
        let mut back = vec![0u8; 1024];
        dev.read_at(&mut back, 4096).unwrap();
        assert_eq!(back, data);
        dev.zero(4096, 512).unwrap();
        dev.read_at(&mut back, 4096).unwrap();
        assert!(back[..512].iter().all(|&b| b == 0));
        assert_eq!(&back[512..], &data[512..]);
        // Unaligned or out of range.
        assert!(dev.read_at(&mut back[..100], 0).is_err());
        assert!(dev.read_at(&mut back, 1).is_err());
        assert!(dev.read_at(&mut back, (1 << 20) - 512).is_err());
        dev.flush().unwrap();
    }
}

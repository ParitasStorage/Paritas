//! Making a damaged file anew from parity.
//!
//! A file whose bytes changed though nobody wrote to it (see [`crate::sums`])
//! is damaged on its own disk, or on its way from there. Parity was worked out
//! when it was still right, so parity and the other disks give its contents
//! back, if they are right themselves. Nothing but the file's old checksum can
//! tell that, and it does: what is made is compared with it first, and only
//! if it is the same is anything written, and only where the disk holds
//! something else. Parity is not written: it agrees with the file as it was.

use std::fs::File;

/// Files are made anew in pieces of this size.
const PIECE: usize = 1 << 20;
/// What is compared, and written, at a time.
const BLOCK: usize = 4096;
/// The most that is put right in one file. It is kept in memory until the
/// whole file is known to be right.
const MOST: usize = 256 << 20;

/// A part of a file, and where its disk's data region has it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Extent {
    /// Where it begins in the file.
    pub logical: u64,
    /// Where it begins on the disk.
    pub physical: u64,
    /// Its length in bytes.
    pub length: u64,
    /// Whether it reads as zeros, whatever the disk holds there.
    pub zeros: bool,
}

/// The disk a file is on, for [`mend`].
pub trait Disk {
    /// What it holds.
    fn held(&self, offset: u64, buf: &mut [u8]) -> Result<(), String>;
    /// What it should hold, made from parity and the other disks.
    fn made(&self, offset: u64, buf: &mut [u8]) -> Result<(), String>;
    /// Writes `right` where it holds `wrong`; `false` if it holds something
    /// else by now, and nothing was written.
    fn put(&self, offset: u64, wrong: &[u8], right: &[u8]) -> Result<bool, String>;
}

/// How it went.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// This many bytes were put right.
    Mended(u64),
    /// The disk holds the right contents already.
    Right,
    /// Parity does not give the old contents back.
    Not,
    /// Asked to stop.
    Stopped,
}

fn hex(sum: ring::digest::Context) -> String {
    let sum = sum.finish();
    sum.as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

/// Makes the file of `size` bytes that lies at `extents` of `disk` anew, if
/// that gives contents with the SHA-256 `wanted`. `go` is told the bytes done
/// and says whether to go on; `unchanged` is asked before anything is
/// written, whether the file is still the one that was asked about.
pub fn mend(
    disk: &dyn Disk,
    extents: &[Extent],
    size: u64,
    wanted: &str,
    go: &mut dyn FnMut(u64) -> bool,
    unchanged: &dyn Fn() -> bool,
) -> Result<Outcome, String> {
    use ring::digest::{Context, SHA256};
    let (mut held_sum, mut made_sum) = (Context::new(&SHA256), Context::new(&SHA256));
    let mut wrong: Vec<(u64, Vec<u8>, Vec<u8>)> = Vec::new();
    let mut much = 0;
    let zeros = vec![0u8; PIECE];
    let mut at = 0;
    let skip = |to: u64, at: &mut u64, sums: [&mut Context; 2]| {
        let [a, b] = sums;
        while *at < to {
            let n = (to - *at).min(PIECE as u64) as usize;
            a.update(&zeros[..n]);
            b.update(&zeros[..n]);
            *at += n as u64;
        }
    };
    let (mut held, mut made) = (vec![0u8; PIECE], vec![0u8; PIECE]);
    for e in extents.iter().filter(|e| e.logical < size) {
        if e.logical < at {
            return Err("its place on the disk is not known for sure".into());
        }
        // A hole before it.
        skip(e.logical, &mut at, [&mut held_sum, &mut made_sum]);
        if e.zeros {
            let to = (e.logical + e.length).min(size);
            skip(to, &mut at, [&mut held_sum, &mut made_sum]);
            continue;
        }
        let mut done = 0;
        while done < e.length && at < size {
            let n = (e.length - done).min(PIECE as u64) as usize;
            if !go(n as u64) {
                return Ok(Outcome::Stopped);
            }
            let from = e.physical + done;
            disk.held(from, &mut held[..n])?;
            disk.made(from, &mut made[..n])?;
            // The last block is whole on the disk, but not in the file.
            let used = (n as u64).min(size - at) as usize;
            held_sum.update(&held[..used]);
            made_sum.update(&made[..used]);
            if held[..n] != made[..n] {
                for b in (0..used).step_by(BLOCK) {
                    let end = (b + BLOCK).min(n);
                    if held[b..end] != made[b..end] {
                        much += end - b;
                        if much > MOST {
                            return Err(format!("more than {} MiB of it are damaged", MOST >> 20));
                        }
                        wrong.push((
                            from + b as u64,
                            held[b..end].to_vec(),
                            made[b..end].to_vec(),
                        ));
                    }
                }
            }
            done += n as u64;
            at += used as u64;
        }
    }
    skip(size, &mut at, [&mut held_sum, &mut made_sum]);
    if hex(held_sum) == wanted {
        return Ok(Outcome::Right);
    }
    if hex(made_sum) != wanted {
        return Ok(Outcome::Not);
    }
    if !unchanged() {
        return Err("it was written to meanwhile".into());
    }
    for (offset, was, right) in &wrong {
        if !disk.put(*offset, was, right)? {
            return Err("it was written to meanwhile".into());
        }
    }
    Ok(Outcome::Mended(much as u64))
}

/// Where `file` lies on its device: XFS and ext4 only, as Btrfs answers with
/// places of its own.
#[cfg(target_os = "linux")]
pub fn extents(file: &File) -> Result<Vec<Extent>, String> {
    use std::os::fd::AsRawFd;
    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct FiemapExtent {
        logical: u64,
        physical: u64,
        length: u64,
        reserved64: [u64; 2],
        flags: u32,
        reserved: [u32; 3],
    }
    const COUNT: usize = 256;
    #[repr(C)]
    struct Fiemap {
        start: u64,
        length: u64,
        flags: u32,
        mapped: u32,
        count: u32,
        reserved: u32,
        extents: [FiemapExtent; COUNT],
    }
    /// `_IOWR('f', 11, struct fiemap)`, whose size leaves the extents out.
    const FS_IOC_FIEMAP: libc::Ioctl = 0xC020_660B_u32 as libc::Ioctl;
    const SYNC: u32 = 1;
    const LAST: u32 = 0x1;
    const UNWRITTEN: u32 = 0x800;
    // Not known, not written yet, compressed, encrypted, not aligned, inside
    // the inode, or packed with others.
    const ELSEWHERE: u32 = 0x2 | 0x4 | 0x8 | 0x80 | 0x100 | 0x200 | 0x400;
    let mut out = Vec::new();
    let mut start = 0;
    loop {
        let mut map = Fiemap {
            start,
            length: u64::MAX - start,
            flags: SYNC,
            mapped: 0,
            count: COUNT as u32,
            reserved: 0,
            extents: [FiemapExtent::default(); COUNT],
        };
        // SAFETY: the kernel writes at most `count` extents into `map`.
        if unsafe { libc::ioctl(file.as_raw_fd(), FS_IOC_FIEMAP, &raw mut map) } != 0 {
            return Err(format!(
                "its place on the disk is not known: {}",
                std::io::Error::last_os_error()
            ));
        }
        let found = &map.extents[..(map.mapped as usize).min(COUNT)];
        for e in found {
            if e.flags & ELSEWHERE != 0 {
                return Err("its place on the disk is not known for sure".into());
            }
            out.push(Extent {
                logical: e.logical,
                physical: e.physical,
                length: e.length,
                zeros: e.flags & UNWRITTEN != 0,
            });
        }
        match found.last() {
            Some(e) if e.flags & LAST == 0 => start = e.logical + e.length,
            _ => return Ok(out),
        }
    }
}

/// Where `file` lies on its device: known on Linux only.
#[cfg(not(target_os = "linux"))]
pub fn extents(_: &File) -> Result<Vec<Extent>, String> {
    Err("Linux only".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    struct Fake {
        held: RefCell<Vec<u8>>,
        made: Vec<u8>,
    }

    impl Disk for Fake {
        fn held(&self, offset: u64, buf: &mut [u8]) -> Result<(), String> {
            let at = offset as usize;
            buf.copy_from_slice(&self.held.borrow()[at..at + buf.len()]);
            Ok(())
        }
        fn made(&self, offset: u64, buf: &mut [u8]) -> Result<(), String> {
            let at = offset as usize;
            buf.copy_from_slice(&self.made[at..at + buf.len()]);
            Ok(())
        }
        fn put(&self, offset: u64, wrong: &[u8], right: &[u8]) -> Result<bool, String> {
            let at = offset as usize;
            let mut held = self.held.borrow_mut();
            if &held[at..at + wrong.len()] != wrong {
                return Ok(false);
            }
            held[at..at + right.len()].copy_from_slice(right);
            Ok(true)
        }
    }

    fn sum(bytes: &[u8]) -> String {
        let mut c = ring::digest::Context::new(&ring::digest::SHA256);
        c.update(bytes);
        hex(c)
    }

    /// A file in two parts, out of order on its disk, with a hole, a part
    /// that reads as zeros, and an end within a block.
    #[test]
    fn a_damaged_file_is_made_anew() {
        const MIB: usize = 1 << 20;
        let good: Vec<u8> = (0..8 * MIB).map(|i| (i * 7 + i / 4099) as u8).collect();
        let extents = [
            Extent {
                logical: 0,
                physical: 5 << 20,
                length: 2 << 20,
                zeros: false,
            },
            Extent {
                logical: 3 << 20,
                physical: 1 << 20,
                length: 1 << 20,
                zeros: true,
            },
            Extent {
                logical: 4 << 20,
                physical: 2 << 20,
                length: 1 << 20,
                zeros: false,
            },
        ];
        let size = 4 * MIB + 10_000;
        let mut file = vec![0u8; size];
        file[..2 * MIB].copy_from_slice(&good[5 * MIB..7 * MIB]);
        file[4 * MIB..].copy_from_slice(&good[2 * MIB..2 * MIB + 10_000]);
        let wanted = sum(&file);
        let run = |held: &[u8], made: &[u8], wanted: &str, unchanged: bool| {
            let disk = Fake {
                held: RefCell::new(held.to_vec()),
                made: made.to_vec(),
            };
            let out = mend(&disk, &extents, size as u64, wanted, &mut |_| true, &|| {
                unchanged
            });
            (out, disk.held.into_inner())
        };
        assert_eq!(run(&good, &good, &wanted, true).0, Ok(Outcome::Right));
        // One bit in the first part, and a few bytes across two blocks of the last.
        let mut bad = good.clone();
        bad[5 * MIB + 77] ^= 4;
        bad[2 * MIB + 4090..2 * MIB + 4100].fill(1);
        let (out, after) = run(&bad, &good, &wanted, true);
        assert_eq!(out, Ok(Outcome::Mended(3 * 4096)));
        assert!(after == good);
        // Past the file's end is no part of it, and is left alone.
        let mut past = good.clone();
        past[2 * MIB + 3 * 4096] ^= 1;
        past[5 * MIB] ^= 1;
        let (out, after) = run(&past, &good, &wanted, true);
        assert_eq!(out, Ok(Outcome::Mended(4096)));
        assert_eq!(after[2 * MIB + 3 * 4096], past[2 * MIB + 3 * 4096]);
        // Parity is wrong too, in the file: nothing is written.
        let mut other = good.clone();
        other[6 * MIB] ^= 1;
        let (out, after) = run(&bad, &other, &wanted, true);
        assert!(out == Ok(Outcome::Not) && after == bad);
        // Written to since.
        let (out, after) = run(&bad, &good, &wanted, false);
        assert!(out.is_err() && after == bad);
        // Stopped.
        let disk = Fake {
            held: RefCell::new(bad.clone()),
            made: good.clone(),
        };
        let out = mend(
            &disk,
            &extents,
            size as u64,
            &wanted,
            &mut |_| false,
            &|| true,
        );
        assert_eq!(out, Ok(Outcome::Stopped));
    }
}

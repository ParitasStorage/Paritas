//! What an XFS filesystem still knows of its deleted files.
//!
//! A deleted file's inode is marked free, and its size and the number of its
//! pieces are set to 0; the list of the pieces stays in it until the inode is
//! used again. A name taken out of a folder leaves the entry's room free,
//! with the name and the lower half of the inode's number still in it. A small
//! folder, kept in its own inode, closes up at once; but behind what it is
//! now, the end of what it was is left, also in a deleted one, and even where
//! a file uses the inode since.
//!
//! Where a whole folder is deleted, XFS may give the room of its inodes free
//! too, and no list has them any more. They are still there, mostly as they
//! were while the files existed, with their sizes: by the numbers
//! beside the names, or, where those are gone, by looking through all free
//! room, which takes as long as reading it.
//!
//! The filesystem has to be unmounted, frozen or read-only, or what was
//! deleted last is in its log only. Nothing here writes.

use std::collections::{HashMap, HashSet};
use std::io::{self, Read, Seek};

use super::{Deleted, Piece, kind_of, read_at};

/// The most levels a B-tree has, and folders one inside the other: more is
/// damage.
const DEEPEST: usize = 256;
/// Inodes come in chunks of so many.
const CHUNK: u64 = 64;

/// The bytes of a big-endian number.
fn be(buf: &[u8], at: usize, len: usize) -> u64 {
    let bytes = buf.get(at..at + len).unwrap_or_default();
    bytes.iter().fold(0, |n, b| (n << 8) | u64::from(*b))
}

fn bad(why: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, why.into())
}

/// The shape of a filesystem, from its superblock.
#[derive(Clone, Debug)]
struct Shape {
    block: u64,
    blocks: u64,
    ag_blocks: u64,
    ags: u64,
    sector: u64,
    inode: usize,
    inodes_per_block_log: u32,
    ag_block_log: u32,
    folder_block: u64,
    root: u64,
    /// The format with checksums, that is made since 2015.
    v5: bool,
    /// Folders' entries say what kind of thing each is.
    kinds: bool,
    /// Chunks of inodes may have holes.
    holes: bool,
}

impl Shape {
    fn read(disk: &mut (impl Read + Seek)) -> io::Result<Shape> {
        let mut sb = [0; 512];
        read_at(disk, 0, &mut sb)?;
        if &sb[..4] != b"XFSB" {
            return Err(bad("no XFS filesystem is on it"));
        }
        let version = be(&sb, 100, 2);
        let v5 = version & 0xf == 5;
        let shape = Shape {
            block: be(&sb, 4, 4),
            blocks: be(&sb, 8, 8),
            ag_blocks: be(&sb, 84, 4),
            ags: be(&sb, 88, 4),
            sector: be(&sb, 102, 2),
            inode: be(&sb, 104, 2) as usize,
            inodes_per_block_log: be(&sb, 123, 1) as u32,
            ag_block_log: be(&sb, 124, 1) as u32,
            folder_block: be(&sb, 4, 4) << be(&sb, 192, 1).min(16),
            root: be(&sb, 56, 8),
            v5,
            kinds: v5 || be(&sb, 200, 4) & 0x200 != 0,
            holes: v5 && be(&sb, 216, 4) & 2 != 0,
        };
        let sane = shape.block.is_power_of_two()
            && (512..=65536).contains(&shape.block)
            && shape.inode.is_power_of_two()
            && (256..=2048).contains(&shape.inode)
            && shape.block >= shape.inode as u64
            && shape.folder_block <= 65536
            && shape.sector >= 512
            && shape.ag_blocks > 0
            && shape.ags > 0
            && shape.ag_block_log < 32
            && shape.inodes_per_block_log <= 8
            && 1 << shape.ag_block_log >= shape.ag_blocks
            && shape.blocks <= shape.ags * shape.ag_blocks;
        match sane {
            true => Ok(shape),
            false => Err(bad("its superblock is damaged")),
        }
    }

    /// Where the block `number` of the group `ag` begins.
    fn block_at(&self, ag: u64, number: u64) -> u64 {
        (ag * self.ag_blocks + number) * self.block
    }

    /// The group and block in a filesystem-wide block number.
    fn split(&self, block: u64) -> (u64, u64) {
        (
            block >> self.ag_block_log,
            block & ((1 << self.ag_block_log) - 1),
        )
    }

    fn inode_number(&self, ag: u64, in_ag: u64) -> u64 {
        (ag << (self.ag_block_log + self.inodes_per_block_log)) | in_ag
    }

    /// Where the inode with that number in its group begins.
    fn inode_at(&self, ag: u64, in_ag: u64) -> u64 {
        let per_block = 1 << self.inodes_per_block_log;
        self.block_at(ag, in_ag / per_block) + in_ag % per_block * self.inode as u64
    }

    /// Whether an inode may have that number.
    fn may_be_inode(&self, number: u64) -> bool {
        let bits = self.ag_block_log + self.inodes_per_block_log;
        let block = (number & ((1 << bits) - 1)) >> self.inodes_per_block_log;
        number >= self.root && number >> bits < self.ags && block < self.ag_blocks
    }

    /// The size of a header in front of the tree blocks of a group.
    fn tree_header(&self) -> usize {
        if self.v5 { 56 } else { 16 }
    }

    /// Where an inode's list of pieces begins.
    fn fork(&self, version: u8) -> usize {
        if version >= 3 { 176 } else { 100 }
    }
}

/// The leaf records of a group's B-tree, `record` bytes each, with keys of
/// `key` bytes in its nodes.
fn tree(
    disk: &mut (impl Read + Seek),
    shape: &Shape,
    ag: u64,
    root: u64,
    magics: [&[u8; 4]; 2],
    (record, key): (usize, usize),
    each: &mut dyn FnMut(&[u8]),
) -> io::Result<()> {
    let mut todo = vec![(root, None)];
    let mut looked = 0;
    let head = shape.tree_header();
    let mut buf = vec![0; shape.block as usize];
    while let Some((number, level)) = todo.pop() {
        looked += 1;
        if number >= shape.ag_blocks || looked > shape.ag_blocks {
            return Err(bad(format!("group {ag}: a list of it is damaged")));
        }
        read_at(disk, shape.block_at(ag, number), &mut buf)?;
        let at = be(&buf, 4, 2);
        let fits = level.is_none_or(|l: u64| l == at + 1) && at < DEEPEST as u64;
        if !magics.iter().any(|m| buf.starts_with(*m)) || !fits {
            return Err(bad(format!("group {ag}: a list of it is damaged")));
        }
        let count = be(&buf, 6, 2) as usize;
        if at == 0 {
            let most = (buf.len() - head) / record;
            buf[head..]
                .chunks_exact(record)
                .take(count.min(most))
                .for_each(&mut *each);
        } else {
            let most = (buf.len() - head) / (key + 4);
            let first = head + most * key;
            for n in 0..count.min(most) {
                todo.push((be(&buf, first + n * 4, 4), Some(at)));
            }
        }
    }
    Ok(())
}

/// The free room of the filesystem: first block and count, sorted, by group.
fn free_room(disk: &mut (impl Read + Seek), shape: &Shape) -> io::Result<Vec<Vec<(u64, u64)>>> {
    let mut all = Vec::new();
    for ag in 0..shape.ags {
        let mut agf = [0; 64];
        read_at(disk, shape.block_at(ag, 0) + shape.sector, &mut agf)?;
        if &agf[..4] != b"XAGF" {
            return Err(bad(format!("group {ag} is damaged")));
        }
        let mut free = Vec::new();
        let magics = [b"AB3B", b"ABTB"];
        let sizes = (8, 8);
        tree(disk, shape, ag, be(&agf, 16, 4), magics, sizes, &mut |r| {
            free.push((be(r, 0, 4), be(r, 4, 4)));
        })?;
        free.sort_unstable();
        all.push(free);
    }
    Ok(all)
}

/// How many of the `count` blocks from `start` are in the sorted `free`.
fn still_free(free: &[(u64, u64)], start: u64, count: u64) -> u64 {
    let end = start + count;
    let first = free.partition_point(|(s, n)| s + n <= start);
    free[first..]
        .iter()
        .take_while(|(s, _)| *s < end)
        .map(|(s, n)| (s + n).min(end) - (*s).max(start))
        .sum()
}

/// One chunk of inodes: the first one's number in its group, which are free,
/// and which are not there at all.
struct Chunk {
    first: u64,
    free: u64,
    holes: u64,
}

fn chunks(disk: &mut (impl Read + Seek), shape: &Shape, ag: u64) -> io::Result<Vec<Chunk>> {
    let mut agi = [0; 64];
    read_at(disk, shape.block_at(ag, 0) + 2 * shape.sector, &mut agi)?;
    if &agi[..4] != b"XAGI" {
        return Err(bad(format!("group {ag} is damaged")));
    }
    let mut found = Vec::new();
    let magics = [b"IAB3", b"IABT"];
    tree(
        disk,
        shape,
        ag,
        be(&agi, 20, 4),
        magics,
        (16, 4),
        &mut |r| {
            // Each of 16 bits stands for 4 inodes.
            let mask = if shape.holes { be(r, 4, 2) } else { 0 };
            let in_hole = |n: &u64| (mask >> (n / 4)) & 1 == 1;
            found.push(Chunk {
                first: be(r, 0, 4),
                free: be(r, 8, 8),
                holes: (0..CHUNK).filter(in_hole).fold(0, |h, n| h | 1 << n),
            });
        },
    )?;
    Ok(found)
}

/// The pieces in an inode's list: `count`, or as many as make sense.
fn pieces(shape: &Shape, list: &[u8], count: Option<usize>) -> Vec<Piece> {
    let mut found: Vec<Piece> = Vec::new();
    for r in list.chunks_exact(16).take(count.unwrap_or(usize::MAX)) {
        let (high, low) = (be(r, 0, 8), be(r, 8, 8));
        let offset = (high & !(1 << 63)) >> 9;
        let start = ((high & 0x1ff) << 43) | (low >> 21);
        let blocks = low & 0x1f_ffff;
        let (ag, number) = shape.split(start);
        let end = found.last().map_or(0, |p| p.at + p.bytes);
        let sane = blocks > 0
            && ag < shape.ags
            && number > 0
            && number + blocks <= shape.ag_blocks
            && ag * shape.ag_blocks + number + blocks <= shape.blocks
            && offset < 1 << 51
            && offset * shape.block >= end;
        if !sane {
            break;
        }
        found.push(Piece {
            at: offset * shape.block,
            from: shape.block_at(ag, number),
            bytes: blocks * shape.block,
            unwritten: high >> 63 == 1,
        });
    }
    found
}

/// What a name is of, as its entry says. An inode's number is given again, so
/// that names of a folder and of a file may lead to the same one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Of {
    Folder,
    Other,
    /// The filesystem is too old to say.
    Unknown,
}

impl Of {
    fn read(shape: &Shape, data: &[u8], at: usize) -> Of {
        match data.get(at).filter(|_| shape.kinds) {
            Some(2) => Of::Folder,
            Some(1 | 3..=7) => Of::Other,
            _ => Of::Unknown,
        }
    }
}

/// The entries of a folder.
#[derive(Default)]
struct Folder {
    parent: Option<u64>,
    /// Names there are, with their inodes.
    live: Vec<(u64, String, Of)>,
    /// Names that were: with the lower half of the inode's number.
    gone: Vec<(u32, String, Of)>,
}

impl Folder {
    /// All of a deleted folder's names are deleted.
    fn is_gone(&mut self) {
        let live = std::mem::take(&mut self.live);
        let gone = live.into_iter().map(|(i, n, of)| (i as u32, n, of));
        self.gone.extend(gone);
    }
}

/// Reads one entry at `at`: the inode's number (the upper half is garbage in a
/// deleted one), its name, its size, and where it says that it is.
fn entry(shape: &Shape, block: &[u8], at: usize) -> Option<(u64, String, usize, usize)> {
    let len = be(block, at + 8, 1) as usize;
    let size = (8 + 1 + len + usize::from(shape.kinds) + 2).next_multiple_of(8);
    let name = block.get(at + 9..at + 9 + len)?;
    if len == 0 || at + size > block.len() || name.iter().any(|b| *b == 0 || *b == b'/') {
        return None;
    }
    let name = String::from_utf8_lossy(name).into_owned();
    let tag = be(block, at + size - 2, 2) as usize;
    Some((be(block, at, 8), name, size, tag))
}

/// How long the name of the entry at `at` is.
fn name_len(block: &[u8], at: usize) -> usize {
    be(block, at + 8, 1) as usize
}

/// Reads a block of a folder's entries.
fn folder_block(shape: &Shape, block: &[u8], into: &mut Folder) {
    let (mut at, whole) = match block.get(..4) {
        Some(b"XDB3") => (64, true),
        Some(b"XDD3") => (64, false),
        Some(b"XD2B") => (16, true),
        Some(b"XD2D") => (16, false),
        _ => return,
    };
    // A folder of one block has its index at the block's end.
    let end = match whole {
        true => {
            let index = be(block, block.len() - 8, 4) as usize * 8 + 8;
            block.len().saturating_sub(index)
        }
        false => block.len(),
    };
    while at + 16 <= end {
        if be(block, at, 2) != 0xffff {
            let Some((inode, name, size, _)) = entry(shape, block, at) else {
                return;
            };
            match name.as_str() {
                "." => {}
                ".." => into.parent = Some(inode),
                _ => {
                    let of = Of::read(shape, block, at + 9 + name_len(block, at));
                    into.live.push((inode, name, of));
                }
            }
            at += size;
            continue;
        }
        let room = be(block, at + 2, 2) as usize;
        if room < 8 || room % 8 != 0 || at + room > end {
            return;
        }
        // Each entry says at its end where it begins; the last one of joined
        // room says where the room does.
        let mut inside = at;
        while inside + 16 <= at + room {
            let found = entry(shape, &block[..at + room], inside);
            let found = found.filter(|(_, _, size, tag)| {
                *tag == inside || (inside + size == at + room && *tag == at)
            });
            match found {
                Some((inode, name, size, _)) if name != "." && name != ".." => {
                    let of = Of::read(shape, block, inside + 9 + name_len(block, inside));
                    into.gone.push((inode as u32, name, of));
                    inside += size;
                }
                _ => inside += 8,
            }
        }
        at += room;
    }
}

/// Reads a small folder, which is in its inode. Returns where its entries end.
fn small_folder(shape: &Shape, data: &[u8], into: &mut Folder) -> usize {
    let long = data.get(1).is_some_and(|n| *n > 0);
    let wide = if long { 8 } else { 4 };
    into.parent = Some(be(data, 2, wide));
    let mut at = 2 + wide;
    for _ in 0..data.first().copied().unwrap_or(0) {
        let len = be(data, at, 1) as usize;
        let Some(name) = data.get(at + 3..at + 3 + len).filter(|n| !n.is_empty()) else {
            return at;
        };
        let name = String::from_utf8_lossy(name).into_owned();
        let of = Of::read(shape, data, at + 3 + len);
        at += 3 + len + usize::from(shape.kinds);
        into.live.push((be(data, at, wide), name, of));
        at += wide;
    }
    at
}

/// Reads the names that a small folder left in its inode from `at` on, where
/// nothing is now, or something else is.
fn left_of_small(shape: &Shape, data: &[u8], mut at: usize, into: &mut Folder) {
    while at < data.len() {
        match small_entry(shape, data, at) {
            Some((inode, name, of, size)) => {
                into.gone.push((inode as u32, name, of));
                at += size;
            }
            None => at += 1,
        }
    }
}

/// Reads one entry of a small folder at `at`, if there is one: garbage must
/// not pass for it.
fn small_entry(shape: &Shape, data: &[u8], at: usize) -> Option<(u64, String, Of, usize)> {
    let len = usize::from(*data.get(at)?);
    // Where it would be in a block, behind the header and the two dots.
    let place = be(data.get(at + 1..at + 3)?, 0, 2);
    if len == 0 || place < 48 || place % 8 != 0 {
        return None;
    }
    let name = std::str::from_utf8(data.get(at + 3..at + 3 + len)?).ok()?;
    if name.contains(|c: char| c.is_control() || c == '/') {
        return None;
    }
    let mut end = at + 3 + len;
    let of = Of::read(shape, data, end);
    if shape.kinds {
        if of == Of::Unknown {
            return None;
        }
        end += 1;
    }
    // Numbers are short, or, if one of the folder's is not, all long.
    let (inode, wide) = [4, 8].into_iter().find_map(|wide| {
        let inode = be(data.get(end..end + wide)?, 0, wide);
        shape.may_be_inode(inode).then_some((inode, wide))
    })?;
    Some((inode, name.to_owned(), of, end + wide - at))
}

/// The deleted files that the filesystem on `disk` still knows, by path; if
/// `thorough`, all free room is looked through too. `told` is given how far
/// the search is, of 100, and ends it with `false`.
pub fn find(
    disk: &mut (impl Read + Seek),
    thorough: bool,
    told: &mut dyn FnMut(u8) -> bool,
) -> io::Result<Vec<Deleted>> {
    let shape = Shape::read(disk)?;
    let free = free_room(disk, &shape)?;
    let mut search = Search {
        disk,
        shape,
        free,
        files: Vec::new(),
        folders: HashMap::new(),
        seen: HashSet::new(),
    };
    let all = if thorough { 10.0 } else { 100.0 };
    search.lists(&mut |part| go_on(told(part_of(all, part))))?;
    search.follow_names();
    if thorough {
        search.free_room(&mut |part| go_on(told(10 + part_of(90.0, part))))?;
        search.follow_names();
    }
    let Search {
        shape,
        folders,
        mut files,
        ..
    } = search;
    name(&shape, &folders, &mut files);
    let key = |f: &Deleted| (f.path.is_none(), f.path.clone(), f.inode);
    files.sort_by_cached_key(key);
    told(100);
    Ok(files)
}

/// Looks again how much of `files` was given to others.
pub fn look_again(disk: &mut (impl Read + Seek), files: &mut [Deleted]) -> io::Result<()> {
    let shape = Shape::read(disk)?;
    let free = free_room(disk, &shape)?;
    for file in files {
        file.overwritten = file.bytes - left(&shape, &free, &file.pieces);
    }
    Ok(())
}

/// How much of `pieces` is in free room.
fn left(shape: &Shape, free: &[Vec<(u64, u64)>], pieces: &[Piece]) -> u64 {
    let of = |p: &Piece| {
        let at = p.from / shape.block;
        let (ag, start) = (at / shape.ag_blocks, at % shape.ag_blocks);
        let free = free.get(ag as usize).map_or(&[][..], Vec::as_slice);
        still_free(free, start, p.bytes / shape.block) * shape.block
    };
    pieces.iter().map(of).sum()
}

fn part_of(all: f64, part: f64) -> u8 {
    (all * part.clamp(0.0, 1.0)) as u8
}

fn go_on(yes: bool) -> io::Result<()> {
    match yes {
        true => Ok(()),
        false => Err(io::Error::new(io::ErrorKind::Interrupted, "it was stopped")),
    }
}

/// What is known of an inode from where it was found.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Found {
    /// The filesystem lists it as used.
    Used,
    /// It lists it as free.
    Free,
    /// It is in free room: whatever it says, what it was is deleted.
    Dropped,
}

/// A search under way.
struct Search<'a, D> {
    disk: &'a mut D,
    shape: Shape,
    /// The free room, by group.
    free: Vec<Vec<(u64, u64)>>,
    files: Vec<Deleted>,
    folders: HashMap<u64, Folder>,
    /// The free inodes looked at.
    seen: HashSet<u64>,
}

impl<D: Read + Seek> Search<'_, D> {
    /// Looks at every inode that the filesystem lists.
    fn lists(&mut self, told: &mut dyn FnMut(f64) -> io::Result<()>) -> io::Result<()> {
        let size = self.shape.inode;
        let mut buf = vec![0; CHUNK as usize * size];
        for ag in 0..self.shape.ags {
            let chunks = chunks(self.disk, &self.shape, ag)?;
            let many = chunks.len();
            for (n, chunk) in chunks.into_iter().enumerate() {
                if n % 256 == 0 {
                    told((ag as f64 + n as f64 / many as f64) / self.shape.ags as f64)?;
                }
                let start = self.shape.inode_at(ag, chunk.first);
                // One with holes is read an inode at a time.
                let whole = chunk.holes == 0 && read_at(self.disk, start, &mut buf).is_ok();
                for i in (0..CHUNK).filter(|i| (chunk.holes >> i) & 1 == 0) {
                    let range = i as usize * size..(i as usize + 1) * size;
                    let from = start + range.start as u64;
                    if !whole && read_at(self.disk, from, &mut buf[range.clone()]).is_err() {
                        continue;
                    }
                    let number = self.shape.inode_number(ag, chunk.first + i);
                    let found = match (chunk.free >> i) & 1 {
                        0 => Found::Used,
                        _ => Found::Free,
                    };
                    self.look(number, &buf[range], found);
                }
            }
        }
        Ok(())
    }

    /// Looks at the inodes that deleted names are of, where the filesystem
    /// lists them no more; a deleted folder leads to more names.
    fn follow_names(&mut self) {
        let mut done: HashSet<(u64, u32)> = HashSet::new();
        loop {
            let folders = self.folders.iter();
            let names = folders.flat_map(|(f, all)| all.gone.iter().map(|(low, ..)| (*f, *low)));
            let new: Vec<(u64, u32)> = names.filter(|n| !done.contains(n)).collect();
            if new.is_empty() {
                return;
            }
            for (folder, low) in new {
                if !done.insert((folder, low)) {
                    continue;
                }
                // Its upper half is lost: each one there may be is looked at.
                let bits = self.shape.ag_block_log + self.shape.inodes_per_block_log;
                let most = (self.shape.ags << bits) >> 32;
                for high in 0..=most {
                    self.look_there((high << 32) | u64::from(low));
                }
            }
        }
    }

    /// Looks at the inode `number`, if it is in free room.
    fn look_there(&mut self, number: u64) {
        let bits = self.shape.ag_block_log + self.shape.inodes_per_block_log;
        let (ag, in_ag) = (number >> bits, number & ((1 << bits) - 1));
        let block = in_ag >> self.shape.inodes_per_block_log;
        if ag >= self.shape.ags || block >= self.shape.ag_blocks {
            return;
        }
        if still_free(&self.free[ag as usize], block, 1) == 0 {
            return;
        }
        let mut inode = vec![0; self.shape.inode];
        let at = self.shape.inode_at(ag, in_ag);
        if read_at(self.disk, at, &mut inode).is_ok() {
            self.look(number, &inode, Found::Dropped);
        }
    }

    /// Looks for inodes in all free room.
    fn free_room(&mut self, told: &mut dyn FnMut(f64) -> io::Result<()>) -> io::Result<()> {
        let all: u64 = self.free.iter().flatten().map(|(_, n)| n).sum();
        let mut done = 0;
        let step = (1 << 20) / self.shape.block;
        let mut buf = vec![0; 1 << 20];
        for ag in 0..self.shape.ags {
            for (start, count) in self.free[ag as usize].clone() {
                let mut at = 0;
                while at < count {
                    told(done as f64 / all.max(1) as f64)?;
                    let blocks = step.min(count - at);
                    let buf = &mut buf[..(blocks * self.shape.block) as usize];
                    let from = self.shape.block_at(ag, start + at);
                    // What cannot be read is left out.
                    if read_at(self.disk, from, buf).is_ok() {
                        let whole = buf.chunks_exact(self.shape.block as usize);
                        for (n, block) in whole.enumerate().filter(|(_, b)| b.starts_with(b"IN")) {
                            let first = (start + at + n as u64) << self.shape.inodes_per_block_log;
                            for (i, inode) in block.chunks_exact(self.shape.inode).enumerate() {
                                let number = self.shape.inode_number(ag, first + i as u64);
                                self.look(number, inode, Found::Dropped);
                            }
                        }
                    }
                    at += blocks;
                    done += blocks;
                }
            }
        }
        Ok(())
    }

    /// Looks at one inode: a folder's names are kept, and a deleted file is.
    fn look(&mut self, number: u64, inode: &[u8], found: Found) {
        let (mode, version, format) = (be(inode, 2, 2), inode[4], inode[5]);
        let fits = match found {
            Found::Used => mode != 0,
            Found::Free => mode == 0,
            Found::Dropped => true,
        };
        if &inode[..2] != b"IN" || !fits {
            return;
        }
        let is_free = found != Found::Used;
        // It says itself which one it is: not one of another filesystem,
        // that was here before.
        if self.shape.v5 && be(inode, 152, 8) != number {
            return;
        }
        if is_free && !self.seen.insert(number) {
            return;
        }
        let is_folder = mode & 0o170000 == 0o040000;
        // What says that it is there says what it is, too.
        let is_file = mode & 0o170000 == 0o100000;
        // Attributes, if it has any, come after the list.
        let list = &inode[self.shape.fork(version)..];
        let attributes = be(inode, 82, 1) as usize * 8;
        let list = match attributes > 0 && attributes < list.len() {
            true => &list[..attributes],
            false => list,
        };
        if is_folder && format == 1 {
            let folder = self.folders.entry(number).or_default();
            let end = small_folder(&self.shape, list, folder);
            left_of_small(&self.shape, list, end, folder);
            if is_free {
                folder.is_gone();
            }
            return;
        }
        // It may have been a small folder before.
        let mut before = Folder::default();
        left_of_small(&self.shape, list, 0, &mut before);
        if !before.gone.is_empty() {
            let folder = self.folders.entry(number).or_default();
            folder.gone.append(&mut before.gone);
        }
        if !is_folder && (!is_free || !(is_file || mode == 0)) {
            return;
        }
        if mode != 0 && format != 2 {
            // In a great many pieces, with their list elsewhere.
            return;
        }
        let count = (mode != 0).then(|| match self.shape.v5 && be(inode, 120, 8) & 16 != 0 {
            true => be(inode, 24, 8) as usize,
            false => be(inode, 76, 4) as usize,
        });
        let pieces = pieces(&self.shape, list, count);
        let Some(first) = pieces.first() else {
            return;
        };
        let mut head = vec![0; 40_000.min(first.bytes as usize)];
        if read_at(self.disk, first.from, &mut head).is_err() {
            return;
        }
        let magics = [b"XDB3", b"XDD3", b"XD2B", b"XD2D"];
        if is_folder || mode == 0 && magics.iter().any(|m| head.starts_with(*m)) {
            self.folder(number, &pieces, is_free);
            return;
        }
        let bytes = pieces.iter().map(|p| p.bytes).sum();
        let left = left(&self.shape, &self.free, &pieces);
        self.files.push(Deleted {
            inode: number,
            path: None,
            kind: kind_of(&head).map(str::to_owned),
            size: is_file.then(|| be(inode, 56, 8)),
            bytes,
            overwritten: bytes - left,
            cut: mode == 0 && pieces.len() >= list.len() / 16,
            pieces,
        });
    }

    /// Reads the names in a folder's pieces.
    fn folder(&mut self, number: u64, pieces: &[Piece], is_free: bool) {
        let folder = self.folders.entry(number).or_default();
        let size = self.shape.folder_block;
        // The index is far behind the entries.
        for piece in pieces.iter().filter(|p| p.at < 1 << 35) {
            for n in 0..piece.bytes / size {
                let mut block = vec![0; size as usize];
                if read_at(self.disk, piece.from + n * size, &mut block).is_ok() {
                    folder_block(&self.shape, &block, folder);
                }
            }
        }
        if is_free {
            folder.is_gone();
        }
    }
}

/// Gives the files the names that folders still have for them.
fn name(shape: &Shape, folders: &HashMap<u64, Folder>, files: &mut [Deleted]) {
    // A folder's name is in the one it is in; a deleted one's too.
    let mut names: HashMap<u64, (u64, &str)> = HashMap::new();
    let mut gone: HashMap<u32, Vec<(u64, &str, Of)>> = HashMap::new();
    for (number, folder) in folders {
        for (inode, name, of) in &folder.live {
            if *of != Of::Other {
                names.insert(*inode, (*number, name));
            }
        }
        for (low, name, of) in &folder.gone {
            gone.entry(*low).or_default().push((*number, name, *of));
        }
    }
    let deleted = |inode: u64, not: Of| -> Option<(u64, &str)> {
        let all = gone.get(&(inode as u32))?;
        let mut all = all.iter().filter(|(.., of)| *of != not).peekable();
        let first = all.peek().copied();
        // The upper half is not known: likely that of the folder.
        let near = all.find(|(f, ..)| f >> 32 == inode >> 32);
        near.or(first).map(|(f, name, _)| (*f, *name))
    };
    for file in files {
        let Some((mut at, name)) = deleted(file.inode, Of::Folder) else {
            continue;
        };
        let mut path = vec![name.to_owned()];
        while at != shape.root && path.len() < DEEPEST {
            let Some((parent, name)) = names.get(&at).copied().or_else(|| deleted(at, Of::Other))
            else {
                path.push(format!("folder {at}"));
                break;
            };
            path.push(name.to_owned());
            at = parent;
        }
        path.reverse();
        file.path = Some(path.join("/"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shape() -> Shape {
        Shape {
            block: 4096,
            blocks: 4 * 38400,
            ag_blocks: 38400,
            ags: 4,
            sector: 512,
            inode: 512,
            inodes_per_block_log: 3,
            ag_block_log: 16,
            folder_block: 4096,
            root: 128,
            v5: true,
            kinds: true,
            holes: true,
        }
    }

    #[test]
    fn the_list_of_a_deleted_file() {
        // As read from a disk, after the file was deleted.
        let mut list = vec![0; 336];
        list[12..16].copy_from_slice(&[0xc3, 0x00, 0x03, 0x00]);
        let found = pieces(&shape(), &list, None);
        let expected = Piece {
            at: 0,
            from: 1560 * 4096,
            bytes: 768 * 4096,
            unwritten: false,
        };
        assert_eq!(found, [expected]);
        assert!(pieces(&shape(), &[0; 336], None).is_empty());
        assert!(pieces(&shape(), &[0xff; 336], None).is_empty());
    }

    #[test]
    fn how_much_is_still_free() {
        let free = [(10, 10), (30, 5)];
        assert_eq!(still_free(&free, 10, 10), 10);
        assert_eq!(still_free(&free, 15, 20), 10);
        assert_eq!(still_free(&free, 20, 10), 0);
        assert_eq!(still_free(&free, 34, 100), 1);
        assert_eq!(still_free(&[], 0, 5), 0);
    }

    /// An entry as XFS writes it.
    fn put(block: &mut [u8], at: usize, inode: u64, name: &str) -> usize {
        let size = (12 + name.len()).next_multiple_of(8);
        block[at..at + 8].copy_from_slice(&inode.to_be_bytes());
        block[at + 8] = name.len() as u8;
        block[at + 9..at + 9 + name.len()].copy_from_slice(name.as_bytes());
        block[at + size - 2..at + size].copy_from_slice(&(at as u16).to_be_bytes());
        at + size
    }

    fn free(block: &mut [u8], from: usize, to: usize) {
        block[from..from + 2].copy_from_slice(&[0xff, 0xff]);
        block[from + 2..from + 4].copy_from_slice(&((to - from) as u16).to_be_bytes());
        block[to - 2..to].copy_from_slice(&(from as u16).to_be_bytes());
    }

    #[test]
    fn names_that_were_taken_out_of_a_folder() {
        let mut block = vec![0; 4096];
        block[..4].copy_from_slice(b"XDD3");
        let a = put(&mut block, 64, (5 << 32) | 131, ".");
        let b = put(&mut block, a, 128, "..");
        let c = put(&mut block, b, (5 << 32) | 200, "first film.mkv");
        let d = put(&mut block, c, (5 << 32) | 201, "second.mkv");
        let e = put(&mut block, d, (5 << 32) | 202, "third one of them.mkv");
        let f = put(&mut block, e, (5 << 32) | 203, "stays.mkv");
        free(&mut block, f, 4096);
        // One by one, and joined.
        free(&mut block, b, c);
        free(&mut block, c, d);
        free(&mut block, d, e);
        free(&mut block, b, e);
        let mut folder = Folder::default();
        folder_block(&shape(), &block, &mut folder);
        assert_eq!(folder.parent, Some(128));
        assert_eq!(
            folder.live,
            [((5 << 32) | 203, "stays.mkv".to_string(), Of::Unknown)]
        );
        let gone: Vec<(u32, &str)> = folder
            .gone
            .iter()
            .map(|(i, n, _)| (*i, n.as_str()))
            .collect();
        assert_eq!(
            gone,
            [
                (200, "first film.mkv"),
                (201, "second.mkv"),
                (202, "third one of them.mkv")
            ]
        );
    }

    /// As read from a disk: a folder of five photos was deleted whole, and its
    /// inode used again for a file, whose list is over the first name.
    #[test]
    fn names_that_a_small_folder_left() {
        let mut list = vec![0; 336];
        list[10..18].copy_from_slice(&[8, 0, 0x78, 0xa0, 1, 0x47, 0x20, 0xc3]);
        list[18..27].copy_from_slice(b"\xa4.jpg\x01\x02\0\0");
        list[27] = 0x8e;
        let mut at = 28;
        for n in 2..=5_u8 {
            list[at..at + 3].copy_from_slice(&[14, 0, 0x60 + 0x20 * (n - 1)]);
            let name = format!("photo {n} \u{e4}.jpg");
            list[at + 3..at + 17].copy_from_slice(name.as_bytes());
            list[at + 17..at + 22].copy_from_slice(&[1, 2, 0, 0, 0x8d + n]);
            at += 22;
        }
        let mut shape = shape();
        shape.ag_block_log = 22;
        let mut folder = Folder::default();
        left_of_small(&shape, &list, 0, &mut folder);
        let gone: Vec<(u32, &str)> = folder
            .gone
            .iter()
            .map(|(i, n, _)| (*i, n.as_str()))
            .collect();
        assert_eq!(
            gone,
            [
                (0x0200_008f, "photo 2 \u{e4}.jpg"),
                (0x0200_0090, "photo 3 \u{e4}.jpg"),
                (0x0200_0091, "photo 4 \u{e4}.jpg"),
                (0x0200_0092, "photo 5 \u{e4}.jpg"),
            ]
        );
        for garbage in [0, 0x20, 0x41, 0xff] {
            let mut folder = Folder::default();
            left_of_small(&shape, &[garbage; 336], 0, &mut folder);
            assert!(folder.gone.is_empty());
        }
    }

    /// A folder's inode was used again, for a file, which was deleted too.
    #[test]
    fn a_folder_is_not_called_by_a_files_name() {
        let gone = |list: &[(u32, &str, Of)]| Folder {
            gone: list
                .iter()
                .map(|(i, n, of)| (*i, n.to_string(), *of))
                .collect(),
            ..Folder::default()
        };
        let mut folders = HashMap::new();
        folders.insert(
            128,
            gone(&[(200, "backup.tar", Of::Other), (200, "photos", Of::Folder)]),
        );
        folders.insert(200, gone(&[(201, "a.jpg", Of::Other)]));
        let file = |inode| Deleted {
            inode,
            path: None,
            kind: None,
            size: None,
            bytes: 0,
            overwritten: 0,
            cut: false,
            pieces: Vec::new(),
        };
        let mut files = [file(201), file(200)];
        name(&shape(), &folders, &mut files);
        assert_eq!(files[0].path.as_deref(), Some("photos/a.jpg"));
        assert_eq!(files[1].path.as_deref(), Some("backup.tar"));
        // Its own name is not there any more: it is not guessed.
        folders.insert(128, gone(&[(200, "backup.tar", Of::Other)]));
        name(&shape(), &folders, &mut files);
        assert_eq!(files[0].path.as_deref(), Some("folder 200/a.jpg"));
    }

    #[test]
    fn garbage_ends_in_words() {
        let mut disk = std::io::Cursor::new(vec![0xa5; 1 << 20]);
        assert!(find(&mut disk, true, &mut |_| true).is_err());
        let mut sb = vec![0xff; 1 << 20];
        sb[..4].copy_from_slice(b"XFSB");
        assert!(find(&mut std::io::Cursor::new(sb), true, &mut |_| true).is_err());
    }
}

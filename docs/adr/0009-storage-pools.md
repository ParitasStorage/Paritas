# ADR 0009: Storage Pools Beside the Arrays

- **Status:** Accepted (2027-01-01): Btrfs; steps 1 to 5 are built, but for what is named under *As Built*
- **Date:** 2026-12-31

## Context

An array with parity gives each file to one disk. That is kind to disks that sleep and to disks of many sizes, and each file is read
at the speed of one disk. For virtual machines, containers, databases and photo work people want the other kind: several disks as
one, with a copy of everything on two of them, fast, and with checksums that repair by themselves. TrueNAS has only those (ZFS),
Unraid has both. [ADR 0008](0008-several-arrays.md) left room: a share belongs to a *place*, which is an array now.

What is there already: the mirrored cache is two Btrfs disks with everything on both (`mirror.rs`). It knows a half
that missed something, fills a disk again whole, and tells of one that fails.

## The Choice: Btrfs or ZFS

| | Btrfs | ZFS |
| --- | --- | --- |
| Licence | Part of the kernel | Held by many not to fit with the kernel's. Debian ships its source only, to be built on each machine |
| In the image | There | The image is ready-made and read-only: Paritas would have to ship a built module, as Ubuntu does, or have each server build one at each kernel |
| Two copies | Yes, of disks of different sizes too | Yes, of pairs of the same size |
| Parity | No: its own RAID 5 and 6 can lose data in a power cut (*write hole*) | RAID-Z, safe: its great advantage |
| Checksums, repairing by itself, snapshots | Yes | Yes |
| Adding one disk, taking one out | Yes, at any time | Adding to RAID-Z since 2.3; taking one out of mirrors only |
| Memory | As any filesystem | Its own cache, by default up to half of it and more |
| Pools of a TrueNAS or Proxmox server | Not read | Read as they are |
| Work here | Medium: grows out of the mirrored cache | Large: another set of tools, a module to build, sign and test with each kernel |

**Proposed: Btrfs, with two copies** (or three), and no pool with parity of its own. Whoever wants the room that parity saves has
the array for it. What only ZFS can do (RAID-Z, reading pools of other systems) is a later decision, which this does not close: a pool
is a place, whatever makes it.

## The Decision Otherwise

1. **A pool is a place for shares**, named by the user, mounted at `/mnt/pools/<name>`. It has at least two disks. Its state is worked out as an array's:
   protected, not protected, too few disks.
2. **A share is in one place.** It is moved to another as between arrays now. The cache does not stand before a pool: it is fast itself.
3. **Its own snapshots.** Shares in a pool use those of Btrfs, shown and kept as the ones that are there (*Previous Versions*, the page, the schedule).
4. **Its own checksums.** *File Checksums* leaves pools out; a check of the pool (scrub) takes its turn with the parity checks and is
   reported in the same place.
5. **Disks are added, changed and taken out from the page**, each a job in the background that goes on after a restart.
6. **A disk that was away is not trusted:** it is filled again, whole, as in the mirrored cache.
7. **Never by itself:** a pool that lacks a disk is mounted only if everything is on the others, and says so.

## What It Costs

| Step | What | Size |
| --- | --- | --- |
| 1 | A pool made, mounted, shown; its state; notifications | M |
| 2 | Shares in a pool; moving a share there and back | M |
| 3 | Adding, changing and taking out a disk; scrub | M |
| 4 | Snapshots by Btrfs | M |
| 5 | The page, the wiki, and the full-system test with failing disks and power cuts | M |

## Decided by the Maintainer

1. Btrfs (2027-01-01).

Taken as proposed: pools of two or three copies from the start, and the mirrored cache stays what it is.

## As Built

- `pools.rs` has the rules, and `serve/pooling.rs` the work. What is kept of a pool is in `pools.json` beside `shares.json`: its disks by
  Btrfs' number and ID, those that missed something, and the work to be done, which so goes on after a restart.
- **Which disks are trusted.** A disk that was away is noted before the pool is used without it, and erased and filled again when it is back. If
  nobody could note it, Btrfs' own count on each disk tells, as long as most disks agree. With two disks that differ nobody can say whose files are wanted: the pool
  is not mounted, and that is said.
- **Two disks with one ID.** One that takes another's place takes over its ID. If the old one is put in again, the one that is further is the pool's.
- **The kernel goes on** with filling, spreading and taking out when the server dies. The next server waits for that.
- **Each share in a pool is a volume of its own,** so that a snapshot is made at once and of one moment. Files cannot be renamed from one volume to another, so
  the mover prepares its copies in the share (`.paritas-mover`), not at the top of the disk.
- **A share whose disks are all away** shows an empty folder that takes nothing (`/mnt/user/.nothing`), for arrays too: so it has its files again in place, also for
  a container that uses it.
- `tools/vm-tests/pool-test.sh` tries it with loop devices, and the part `pools` of the OS's boot test with disks that are pulled out, and a power cut.
- **Not yet:** see *What pools cannot do yet* in [improvements.md](../improvements.md).

# ADR 0008: Several Arrays, and Room for Pools Beside Them

- **Status:** Accepted (2026-12-26); steps 1 to 5 are built. What is left is in
  [improvements.md](../improvements.md), *Several arrays are half built*
- **Date:** 2026-12-25

## Context

Paritas serves one array on a machine. Several are wanted: solid-state disks beside hard disks, important files with two parity
disks and others with one, a set of disks that is kept apart. Later, pools of another kind (ZFS, as TrueNAS has them) are to
stand beside the arrays.

What assumes one array today (read in the code, 2026-12-25):

- **Names.** `disk 3`, `/mnt/disk3` and `/dev/ublkb2` come from the disk's slot in its array. Shares, snapshots, the
  mover, health, spinning down, the command line and the page all speak of `disk 3`: about 390 places in the code.
- **The server.** One `Shared` holds the array, and with it all that is there once: Docker, the shares, the cache.
- **The page and the control socket** have one status.

What does not: the format on the disks. Each disk knows its array by a UUID. The slots of an array may be any of the 251 there
are, with gaps: an array whose fourth disk was taken out has disks 1, 2, 3 and 5, and a test makes arrays of any slots.

## Decision

1. **Disks are numbered through the whole machine.** The second array begins with a number that is free: with disks 1 to 5 in
   the first, it has disks 6, 7 and 8, on `/mnt/disk6` and so on. These *are* its slots. So every name stays unique,
   and what speaks of `disk 6` needs no change; nor does the format, and earlier versions of Paritas read each of the arrays.
2. **An array has a name** ("Main", "Fast"), kept with the settings beside its UUID. With one array it is not shown. Parity disks are
   named with it where there are several: *Parity P of Fast*.
3. **One server process serves all.** `Shared` is parted into what is there once (shares, cache, Docker, notifications) and
   what each array has (its engine, its checks, its rebuilds, its stop and start). A process for each would keep a crash
   to one array, but shares, the mover and snapshots need all of them, and the server comes back within seconds after a
   crash already.
4. **Each array starts, stops and fails by itself.** One that waits for a missing disk does not hold up the others.
5. **A share belongs to one array,** chosen when it is made, and is spread over that one's disks. Its protection is
   always that of its array. A share moves to another array by copying, as a job.
6. **One cache for all.** The mover takes each file to the array of its share.
7. **Work in the background takes turns:** one parity check or rebuild at a time for each array, scheduled checks of
   different arrays on different days.
8. **What a share belongs to is a *place*:** an array now, a pool later. Only what really needs parity asks which it is.

## What It Costs

| Step | What | Size |
| --- | --- | --- |
| 1 | An array made with free numbers; arrays found and listed apart; names | S |
| 2 | `Shared` parted, several arrays served at once | L |
| 3 | A share's array; mover, snapshots, checksums by it | M |
| 4 | `--array` for the commands that need it; the page's array switcher, shown only where there are two; making a second one | M |
| 5 | The full-system test: two arrays, one without a disk, a crash, an update from one array and back | M |

Steps 1 to 5 are one release. Each can be put on the branch `development` by itself, as long as one array works as before.

## What Can Go Wrong

- **Two arrays with the same numbers,** when disks from another server are put in: both have a disk 1. The second is not
  started, and said why. For an array with one parity disk its numbers can be changed safely, as they do not count in
  that parity; with two, the second parity has to be computed anew. That is a job of its own, later.
- **Going back to a version before this:** it serves one array, the one it is told of or the only one there. The others stay as they
  are. It must not take them for foreign disks and offer to erase them without saying what they are: it says already that they
  belong to an array.
- **251 data disks** in all, instead of in each array.

## Pools With ZFS, Later

A pool is a *place* for shares with its own ways to protect them. ZFS has snapshots, checksums and repairs itself, so those of Paritas
stand back there. To be decided then, and not now:

- **The licence.** ZFS' (CDDL) and the kernel's (GPL) are widely held not to fit together. Debian ships its source, built on each
  machine, and no ready module. Paritas' image is made ready and read-only, so it would have to ship one, as Ubuntu does,
  or build it at the first use. The same kinds of pools are there without that question: Btrfs or `md` and LVM, which are in the
  kernel.
- **Memory.** ZFS takes much of it, on servers that may have 4 GB.
- **Which shapes:** mirrors and RAID-Z, made and repaired from the page, disks changed and pools grown.

## Decided by the Maintainer

1. Disks are numbered through the whole machine (disks 6, 7, 8 in the second array).
2. A share is in one array only.
3. One cache serves all arrays. A second can be added later.

## As Built: Step 1

- `arrays.rs` finds the arrays apart and gives numbers. A new array's begin after the highest in use, so a gap that a disk left
  is not filled by another array; a disk added to an array gets the lowest number that no array has.
- Names, and the numbers of each array, are in `arrays.json` beside `shares.json`: the first is called *Main*, the next *Array 2*. So an
  array whose disks are not connected keeps its numbers, as long as another one is connected. The only array of a machine begins
  with disk 1.
- `paritas create` makes a second array while the server is stopped (`paritas stop --exit`), and `paritas scan` lists the arrays, with those that have a number
  in common.

## As Built: Step 2

- The server serves the first array and, beside it, every other that `arrays.json` names and whose disks are all there. One it does not know is
  left alone: its disks may have come from another server. One that lacks a disk it had at its last stop, or has a number of another's,
  is not started, and that is told; the others are.
- `serve/whose.rs`: what each array has for itself (its engine, its device threads, its parity checks, its pace), and which array a disk belongs to. Each
  is looked after by a thread of its own: its rebuilds and checks do not wait for another's.
- Parity checks are kept in a file for each array beside the first. A scheduled one waits while another runs.
- A parity disk of an array beside the first is called *Parity P of Fast*, in the status, the health readings and the messages.
- After a crash the devices of all are taken over, or of none.
- `paritas status` shows them all. `tools/vm-tests/two-arrays-test.sh` serves two, kills the server, takes a disk away.
- `paritas array` lists the arrays, lets one in (`add`), names it and forgets it. That counts from the next start on.
- **Not yet** (built with steps 4 and 5): they start and stop together, not each by itself. Adding, changing and growing a disk, replacing a parity disk and starting a check mean the first
  array.

## As Built: Step 3

- A share has the UUID of its array in `shares.json`; without one it belongs to the first, so what was set before stays as it is.
- New files go to the disks of its array only, also those that the mover brings from the cache. A share cannot be set to use another array's disks.
- Files of a folder with its name on another array's disks are seen in the share, and stay where they are. No new ones go there.
- A share found on the disks belongs to the array it is found in, the first one before the others.
- While its array is not in use, a share gets no new files on the disks of another.
- The page asks for the array only where there are several.
- **Not yet** (built with step 5): moving a share to another array.

## As Built: Step 4

- A disk is added, changed for another, replaced and grown, and parity is checked, in each array by itself; a disk can be changed in
  several at the same time. Each has a thread of its own for it, and `change.json` holds one change for each array. A
  single one is written as before, which a version for one array reads.
- A member is named with its array where that is needed (*Parity P of Fast*); requests about an array carry its name or UUID,
  and mean the first without one.
- What was told of an array is kept for each, so a restart does not tell it again.
- The page has a choice of the array on *Array*, *Assignment*, *Actions* and with the parity check in *Settings*; the Dashboard shows every array in an outline of its own, and
  what can fail in the one that is worst off.
- Which array is the first is what `arrays.json` lists first. With its disks away nothing starts in its place (`First`, `Find::choose`). The
  Paritas OS starts the server without `--array`, and with two arrays connected none started before this.

## As Built: Step 5

- An array beside the first is stopped and started by itself (`serve/apart.rs`): out of the shares, unmounted, its devices ended, closed
  cleanly; put back if one of its disks is in use. Its filesystems' signatures are kept in a file of its own meanwhile.
- One is made, let in and forgotten while the others go on, on the page too (*Storage › Array*, *Arrays*).
- The first does not stop by itself: shares without an array of their own, Docker and the virtual machines count on it.
- A share is given another array, and its files are brought along (`paritas share gather`): as a disk is emptied, by the same code, from every
  disk that is not of its array.

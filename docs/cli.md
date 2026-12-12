# `paritas` command-line reference

`paritas` creates, inspects and runs Paritas parity arrays from a shell. It
is a development and recovery tool; day-to-day administration will move to
the daemon and web UI as they are built.

This page is kept in step with the code: every change to a command, option
or default updates it in the same commit. `paritas help <command>` prints
the built-in help.

## General

- **Privileges.** Every command opens raw block devices, so run it as root
  (or with `sudo`). Without root, `scan` and `status` cannot read the disks.
- **Disks.** Commands that take `[DEVICES]...` probe only the named devices
  (e.g. `/dev/sdb /dev/sdc`). Without them, they scan every disk on the
  system, skipping partitions and virtual devices (ublk, ram, zram, optical,
  floppy).
- **Several arrays.** If disks from more than one array are present, pick
  one with `--array <UUID>`.
- **Exclusive access.** Commands that start an array open its disks
  exclusively. They fail if a disk is mounted or in use, and nothing else
  can open the disks while they run.
- **Sizes** accept a plain byte count or a `K`, `M` or `G` suffix (powers
  of 1024), e.g. `64M`.
- **Member names.** Parity disks are shown as P, Q, then by row number;
  data disks by their slot.
- **Exit status.** 0 on success, 1 on any error (with a message on stderr).
- **Disk errors.** Commands that start an array (`run`, `serve`, `check`,
  `replace`) correct unreadable sectors from parity as they meet them, and
  say so on stderr. Before stopping, they print a warning for each disk that
  had read errors corrected, with the count: such a disk may be starting to
  fail, so check its SMART data. A disk is failed (marked missing) after
  20 corrected read errors, or on any write error or sector that stays
  unreadable after being rewritten.

## Commands

### `paritas scan [DEVICES]...`

Lists disks that belong to a Paritas array, one line each: device, array
UUID, role (parity row or data slot), state as recorded on that disk,
superblock generation, data region size, and any metadata that needs repair
(a damaged or out-of-date superblock copy, a damaged primary GPT). Disks that look
like members but cannot be read are listed with the reason. Read-only.

### `paritas create --parity <DISK>... --data <DISK>... [--region-size <SIZE>] [--force]`

Creates a new array. **Destroys everything on the named disks.**

| Option | Meaning |
| --- | --- |
| `--parity <DISK>` | A parity disk. Repeat for more; the order gives P, Q, then further rows. At least one. |
| `--data <DISK>` | A data disk. Repeat for more; the order gives the slots. Each must be no larger than the smallest parity disk. |
| `--region-size <SIZE>` | Granularity of the dirty bitmap used for crash resync. Default `64M`. Smaller regions mean less to resync after a crash, at the cost of more bitmap writes. |
| `--force` | Allow disks that are not blank (have a partition table or other data). Without it, such disks are refused. |

Each disk gets a GPT with a 16 MiB metadata partition and a data partition
(see the design doc, §2). Data partitions are left empty for a file system;
parity starts in the *rebuilding* state, so run `paritas run` next to build
it.

### `paritas status [--array <UUID>] [DEVICES]...`

Shows an array as recorded on its disks, without starting it: every
member with its state (active, missing, rebuilding and how far, folding in
or out), size and device, whether the array was stopped cleanly, and its
health — how many more disk failures it can survive, or which data is
unprotected or lost. Read-only.

### `paritas run [--array <UUID>] [DEVICES]...`

Starts the array, then:

1. after an unclean stop, resynchronises parity in the regions the dirty
   bitmap marks (all of them if the bitmap was lost);
2. runs pending operations (parity builds, rebuilds, folds) to completion,
   showing progress and speed;
3. stops the array cleanly.

Ctrl-C (or SIGTERM) stops cleanly after the current step, which covers up to
512 MiB; the operation resumes from its checkpoint at the next `run`.

### `paritas serve [--write-mode <MODE>] [--queues <N>] [--array <UUID>] [DEVICES]...`

Linux only; needs the `ublk_drv` kernel module. Starts the array (resyncing
after an unclean stop, as `run` does) and serves each data slot as a block
device, `/dev/ublkb<slot>` (disk 1 is `/dev/ublkb0`). Mount filesystems from
these devices, never from the member disks: every write goes through the
parity engine, and a missing disk's device is emulated from parity.

While serving, pending operations (parity builds, rebuilds) run in the
background, one region at a time, and progress is shown. If a member disk
fails, it is marked missing and serving continues without it; the failure
is reported on stderr.

| Option | Meaning |
| --- | --- |
| `--write-mode rmw` (default) | Read-modify-write: a write reads the old data and parity, then writes the new. Touches only the target and parity disks. |
| `--write-mode reconstruct` | Reconstruct-write: a write reads the other data disks and computes parity from scratch. Never reads the target or parity disks; faster for large writes when every disk is spinning. |
| `--queues <N>` | Queues per device, each with its own thread and 16 workers. Default: the number of CPUs, at most 4. |

Ctrl-C (or SIGTERM) stops serving, but only when no array device is mounted
or held by another block device; otherwise it says which, and keeps
serving. Unmount, then press Ctrl-C again. The array is then stopped
cleanly.

If the server is killed instead, the devices disappear (mounted filesystems
get I/O errors) and the array is left unclean; the next start resyncs the
regions that were being written.

### `paritas replace <MEMBER> <DISK> [--force] [--array <UUID>] [DEVICES]...`

Replaces a missing member with a new disk, rebuilds it, and stops the array
cleanly. **Destroys everything on `DISK`.** The array must not be running
(stop `serve` first).

`MEMBER` is a name as `status` shows it: `disk1`, `disk2`, …, `P`, `Q`, or
`parity3` and up (case and spaces are ignored, so `"parity Q"` works too).
It must be missing: either recorded as missing, or not found among the
disks probed. `DISK` must not be in the `DEVICES` list.

1. Before starting the array, checks that the member is missing and that
   `DISK` is blank. A disk that is not blank is refused unless `--force` is
   given, except the member's own stale disk, which can be re-added without
   it (for example after a loose cable made it drop out).
2. Starts the array (resyncing after an unclean stop, as `run` does).
3. Partitions `DISK` with a data region of the member's recorded size. A
   larger disk's extra space is left unused for now. Refused if the disk
   is too small, or has larger logical blocks than the array's disks
   (4 KiB on an array of 512-byte disks).
4. Rebuilds the member from the other disks and parity, showing progress,
   and stops the array cleanly.

Until the rebuild passes an offset, the member's data there is still
emulated from parity, and the array counts it as unavailable. Ctrl-C (or
SIGTERM) stops cleanly after the current step; `run` or `serve` resumes
the rebuild from its checkpoint.

| Option | Meaning |
| --- | --- |
| `--force` | Allow a disk that is not blank, including a disk of another array. |

### `paritas check [--policy <POLICY>] [--array <UUID>] [DEVICES]...`

Starts the array, compares every data region against its parity, reports
the mismatches, and stops it cleanly.

| `--policy` | On a mismatch |
| --- | --- |
| `report` (default) | Only report. Nothing is written. |
| `rewrite` | Recompute parity from the data. |
| `repair` | Where two or more parity rows are valid, identify the single member (data or parity) that is corrupt and fix it; elsewhere, recompute parity from the data. |

Regions where no parity is complete yet cannot be checked, and are reported
as such rather than as matching.

# `paritas` command-line reference

`paritas` creates, inspects and runs Paritas parity arrays from a shell, and
does nearly all that the web page does. Day-to-day administration is easier on
the page; the command is for scripts, for SSH, and for when the page cannot be
reached.

This page is kept in step with the code: every change to a command, option
or default updates it in the same commit. `paritas help <command>` prints
the built-in help. `paritas-usb`, which writes the Paritas OS to a USB
stick, is described in [the OS guide](https://github.com/ParitasStorage/ParitasOS/blob/main/docs/os.md#writing-a-stick-paritas-usb).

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
- **The running server.** While `paritas serve` runs, the commands talk to it
  through its control socket, `--socket <PATH>`
  (default `/run/paritas/control.sock`, root only). It keeps running while
  the array is stopped. Most commands need it; `add`, `replace`, `trust` and `check` work
  without it too, on the disks themselves. `run` and a second `serve`, which start the
  array themselves, refuse while it runs, even with the array stopped: end it first with
  `paritas stop --exit`.
- **System tools.** `serve` and `format` use `blkid`, `mount` and
  `umount` (util-linux), `mkfs.xfs` (xfsprogs), `mkfs.btrfs` (btrfs-progs)
  or `mkfs.ext4` (e2fsprogs), shares use `mergerfs`, sharing them over the
  network uses Samba (`samba`) and the NFS server (`nfs-kernel-server`),
  users need `useradd` and `smbpasswd`, and disk health needs `smartctl`
  (`smartmontools`), all Debian packages.
- **Exit status.** 0 on success, 1 on any error (with a message on stderr).
  Output piped into a command that stops reading early (`| head`,
  `| grep -q`) ends the command quietly, as with other Unix tools.
- **Disk errors.** Commands that start an array (`run`, `serve`, `check`,
  `replace`) correct unreadable sectors from parity as they meet them, and
  say so on stderr. Before stopping, they print a warning for each disk that
  had read errors corrected, with the count: such a disk may be starting to
  fail, so check its SMART data. A disk is failed (marked missing) after more than
  20 corrected read errors, on a sector that stays unreadable after being rewritten, on a write that
  still fails when it is tried again, or after more than 10 failed writes.
- **Array disks' partitions are read-only.** Writing to a member's
  partition directly (mounting a data disk's filesystem is enough, since
  it replays its journal) would change data under parity without updating
  it. Commands that open members for writing make their partitions
  read-only in the kernel (`blockdev --setro`); Paritas itself writes
  through the whole disk, which stays writable. `contrib/udev/61-paritas.rules`
  (installed in Paritas OS) does the same as soon as the disks appear, and
  hides them from desktop automounters, so they are protected while the
  array is stopped too. A data disk's filesystem can still be mounted
  read-only by hand; to write to it anyway, `blockdev --setrw` it first,
  then run `paritas check --policy rewrite` before relying on parity.
- **Operations that cannot go on.** A rebuild or fold that meets
  something it cannot get past (a sector nothing can reconstruct, or too
  many disks missing there) is *set aside*, with why, and the other
  operations go on; it is tried again when a disk's state changes (one is
  replaced, comes back, fails, or another operation ends), or at the next
  start. `run` says so and goes on; `serve` sends an alert, and `status`
  shows it against the disk.

## Commands

### `paritas scan [DEVICES]...`

Lists disks that belong to a Paritas array, one line each: device, array
UUID, role (parity row or data slot), state as recorded on that disk,
superblock generation, data region size, and any metadata that needs repair
(a damaged or out-of-date superblock copy, a damaged primary GPT). A disk that was
replaced says so, if a disk of the array as it is now is among those looked at; one being filled
to take a member's place (`paritas swap`) says how far it is. Disks that look
like members but cannot be read are listed with the reason. Read-only.

Disks of several arrays are followed by a list of the arrays: UUID, name, the numbers of the data
disks, and which numbers two of them have in common. Those two cannot be served together.

### `paritas drives`

Shows what each disk is attached to, as a tree: the controllers in the computer, and behind them the SAS expanders,
SATA port multipliers and USB hubs, one inside the other as they are plugged. Each disk has its size, its bay if the backplane
numbers them, the speed of its link, its model and what it is used for. A USB 3 hub, which the
computer sees twice, is shown once. A controller for disks and a SAS expander are shown also while nothing is attached. Read-only, and does not need `paritas serve`; the uses of the disks do. The
page draws the same at the bottom of *Storage › Array*.

```text
SAS9300-8i  (Serial Attached SCSI controller, SAS3008, 01:00.0)
  Front Shelf  (LSI, 4 × 12 Gbit/s)
    /dev/sda  3.6 TiB, bay 3, 6 Gbit/s, disk 1
    Rear Shelf  (LSI, 4 × 12 Gbit/s)
      /dev/sdb  3.6 TiB, bay 0, 6 Gbit/s, disk 2
```

### `paritas open-files [--folders]`

Lists the files in use in the shares, on the array's disks, on the cache and in mounted remote shares: where each is, its size, whether
it is open to write or was deleted meanwhile, and who uses it: a user over SMB and their computer, a computer over NFS, a container, a virtual
machine, Paritas itself or another program. The page shows the same under *Tools › Open Files*. Read-only.

`--folders` adds the folders that programs are in: nothing is read from them, but a disk cannot be unmounted either while one is on it. NFS
clients are named with NFS 4 only. The files of containers that lie in Docker's own folder are not listed.

```text
/mnt/user/media/kids/birthday.mp4
  disk 1, 1.8 GiB
  used by alice over SMB from 192.168.1.42 (pid 1204)
```

### `paritas undelete find <DISK> [--thorough] | show [WORDS]... | restore --to <SHARE> [--damaged] [WORDS]... | stop | forget`

Gets deleted files back from a data disk with XFS, as long as nothing else was written where they were. **Write nothing to that disk until you have
them back.** Parity does not help here, as it follows what is deleted; look first in the share's recycle bin, its snapshots and your backups.

| | |
| --- | --- |
| `find <DISK>` | Looks for them. The disk is only read, and can be used meanwhile. It begins after 40 seconds, so that what was deleted last is on the disk. `--thorough` looks through all free room too, which folders that were deleted whole may need: it takes as long as reading that room. |
| `show [WORDS]...` | Lists what was found, those with all the words in their paths: the size, and whether it is whole or was written over in part. |
| `restore --to <SHARE> [WORDS]...` | Copies them to the folder `Recovered Files` in the share, below the folders they were in, on another disk than the one they were on; nothing there is replaced. Files that were written over in part are left out without `--damaged`. |
| `stop`, `forget` | Ends what is under way; forgets what was found. |

What cannot be known: the size of a file is lost with some of them, and the zeros at its end are left off then, which hardly any kind of file
minds. A file deleted straight from a folder with a few files only may have lost its name: it comes to `Without a Name`, called by its number and what its
contents look like, or has the name of an older deleted file that had the same number. A file that is written over with the same room given free again looks whole and is not: open what you got back. Files that were
deleted within half a minute after they were made, and those in thousands of pieces, are not found. The page has the same under *Tools › Deleted Files*.

### `paritas create --parity <DISK>...|--without-parity --data <DISK>... [--region-size <SIZE>] [--force]`

Creates a new array. **Destroys everything on the named disks.**

| Option | Meaning |
| --- | --- |
| `--parity <DISK>` | A parity disk. Repeat for more; the order gives P, Q, then further rows. |
| `--without-parity` | No parity disk: a disk that fails takes its files with it, until one is added (`paritas add --parity`), which may be at any time. For who begins with one disk, or empties an old NAS before its disks are free. Versions before 1.1.0 refuse such an array; with its first parity disk they take it. |
| `--data <DISK>` | A data disk. Repeat for more; the order gives the slots. One larger than the smallest parity disk is used only as far as that (the rest of it left unpartitioned and unused; the command says how much of it is used). |
| `--region-size <SIZE>` | Granularity of the dirty bitmap used for crash resync. Default `64M`. Smaller regions mean less to resync after a crash, at the cost of more bitmap writes. |
| `--force` | Allow disks that are not blank (have a partition table or other data). Without it, such disks are refused. |

Each disk gets a GPT with a 16 MiB metadata partition and a data partition
(see the design doc, §2). Data partitions are left empty for a file system;
parity starts in the *rebuilding* state, so run `paritas run` next to build
it.

While `paritas serve` runs, the server makes the array and starts it at once, beside those it serves (with the usual region
size only).

Data disks are numbered through the whole machine. With another array on the connected disks, the
new one's numbers begin after the highest that is in use, and the command says which they are. The
server serves the one named with `paritas serve --array <UUID>`, and beside it those that
`arrays.json`, beside `shares.json`, names.

Where several are served, a data disk's number says which array it is of. A parity disk of an array beside the
first is called by its array, in quotes for the shell: `paritas swap "parity P of Fast" /dev/sdx`. That goes for every
command that takes a member. `paritas add`, `paritas check` and `paritas swap --cancel` take `--array` with the name or the
UUID, and mean the first array without it.

### `paritas status [--array <UUID>] [DEVICES]...`

While `paritas serve` runs, shows its live state: every member with its
state, disk, size, rebuild progress, last health reading (see `paritas
health`), corrected read errors, failed writes that were tried again,
slow requests (any that took 10 seconds or more, with the slowest),
bytes lost (see `paritas lost`) and, for a disk that failed since the
start, why (`failed: …`, such as a disk that disappeared or stopped
answering); the number of
dirty regions; how much parity is in doubt after a crash while a data disk
was missing (the `doubt` line, shown only then); health, as the server
sums it up for every client (the web page's banner says the same): a
headline such as `Degraded: can survive 1 more disk failure`, then what
it means and what to do; and each array device, marked if it is emulated from
parity, with its filesystem: where it is mounted and the space free, or
why it is not mounted, or that it has none yet (`paritas format`); and
the cache, if there is one, as `paritas cache show` shows it.
With the array stopped because disks were missing at boot (`serve
--if-disks-missing hold`), a `held` line says which and what to do.
`--array` and `DEVICES` are then ignored, unless `--array` names another
array.

Otherwise, shows an array as recorded on its disks, without starting it: every
member with its state (active, missing, rebuilding and how far, folding in
or out), size and device, whether the array was stopped cleanly, and its
health — how many more disk failures it can survive, or that data is
unprotected or unavailable (more disks missing than parity covers: put
them back to read what they hold). A missing member whose disk is found again is shown
`(back)` if starting will bring it up to date (see *Disks that come back*
below), or `(stale)` if it is out of date everywhere and must be replaced
or accepted with `trust`; health counts the ones coming back. Read-only.

#### Disks that come back

While a disk is missing, the parity disks record where it falls behind:
where it is written, or would have been, while missing. When its disk is
found again, it is brought back: only those parts are rebuilt from the
other disks, often nothing at all for a cable or hub that failed and was
fixed. `paritas serve` takes it back as soon as it appears again while
the array runs (plugged in again, or found again after a bus reset: a
disk that failed and stayed attached is left alone until the next start,
so a failing disk is not tried again and again), and at a start; either way it brings the disk up to date in the background,
one piece at a time, while the shares stay available, and the disk's
data is read from parity until it is done (`status` shows how far it
is). `run` brings disks back before it goes on. A notification says
when the disk was found and when it is back in use; the server's log
says `disk 2 (/dev/sdb) is back: brought up to date in the background
(64.0 MiB out of date)`. Where several disks fell behind in the same place at once, too
many for parity to rebuild (a controller failing under load), they are
taken as they are and parity recomputed there: anything written there
while they were missing is lost, and the notification says so (a
warning): the files written last, and the filesystems (`paritas fsck`),
should be checked then. Until the last of them is there, one that is back may have to
wait for it: it is tried again when another one is back. A disk is out of date everywhere, as before, if it dropped out
while no parity disk was present, or after other software ran the array.

**With nothing to stand in for a disk** (an array without parity, or more disks
missing than parity covers) its files are away with it. Its filesystem stops at
once, and what was being written gets an error, rather than be called safe. The shares go on without it: new files
go to the other disks. No snapshot is taken and no share is sent meanwhile, nor is one deleted with its files. When
the disk is found again, its filesystem is unmounted and mounted anew, which
brings it in order from its own log, and its files are in the shares again. A
program that still uses the filesystem holds that up: it is tried again until
that program ends, and a notification names it.

### `paritas run [--array <UUID>] [DEVICES]...`

Starts the array, then:

1. brings back disks that were missing and are found again (see *Disks
   that come back* above); after an unclean stop, resynchronises parity in
   the regions the dirty bitmap marks (all of them if the bitmap was lost).
   Where a data disk is missing, parity there cannot be recomputed: those
   places are kept as *parity in doubt*, recomputed as soon as
   every data disk is back, with a warning (and a notification)
   until then, since the missing disk's data there, read from parity, may
   be wrong. A disk rebuilt meanwhile (replacing the missing one) gets its
   data there from that parity: `paritas serve` keeps those places, told
   when the rebuild starts and listed by `paritas lost` with the files
   using them, until checked;
2. runs pending operations (parity builds, rebuilds, folds) to completion,
   showing progress and speed (any set aside, see *Operations that cannot
   go on* above, are left as they are);
3. stops the array cleanly.

Ctrl-C (or SIGTERM) stops cleanly after the current step, which covers up to
512 MiB; the operation resumes from its checkpoint at the next `run`.

### `paritas serve [--no-start] [--health-interval <MINUTES>] [--hdd-temp <WARN,CRIT>] [--ssd-temp <WARN,CRIT>] [--write-mode <MODE>] [--queues <N>] [--wait <SECONDS>] [--if-disks-missing start|hold] [--array <UUID>] [--mount-root <DIR> | --no-mount] [--shares-file <PATH>] [--smb-conf <PATH>] [--exports <PATH>] [--notify-file <PATH>] [--state-dir <DIR>] [DEVICES]...`

Linux only; needs the `ublk_drv` kernel module. Starts the array and serves each data slot as a block
device, `/dev/ublkb<slot>` (disk 1 is `/dev/ublkb0`). Every write to these
devices goes through the parity engine, and a missing disk's device is
emulated from parity. Never write to the member disks themselves.

Once the devices are up, each one holding an XFS, Btrfs or ext4 filesystem
is mounted at `/mnt/disk1`, `/mnt/disk2`, … (`noatime`), for every program
on the system to see; one without a filesystem is left alone until
`paritas format` makes one. A device holding something else (another
filesystem type, a partition table) is not mounted, and `status` says why.
Then each share is mounted at `/mnt/user/<share>` (see `paritas share`),
and shared over SMB and NFS as set. Stopping ends the network sharing
first, then unmounts the shares and disks.

Disks found again are brought back, and after an unclean stop parity is
resynchronised where the dirty bitmap marks (as `run` does), but in the
background, while the array is served: the shares are available at once,
not after the resync, which can take hours after a crash. A region keeps
its mark until it is resynced, so a crash meanwhile resyncs what was
left, and so does a stop (which then counts as unclean). `status` shows
how far either is (`health` line), and a notification says when it is
done, with what it corrected.

A data disk is a plain filesystem, which another computer could mount
and write to while the array is stopped, leaving parity wrong where it
wrote. So at each clean stop the server keeps a fingerprint of each data
disk's filesystem superblock (XFS, ext4, Btrfs: a mount that writes
changes it; a read-only one does not), in `filesystems.json` in the state
folder; at the next start, before mounting, a disk whose superblock
differs was written to elsewhere: a notification says so, and a parity
check rewriting parity from the data starts by itself. Requests are answered while the array
starts: `status` says it is starting, and changes wait until it has.

While serving, pending operations (parity builds, rebuilds) run in the
background, one region at a time, and progress is shown, once disks
coming back and the resync are done. If a member disk
fails, it is marked missing and serving continues without it; the failure
is reported on stderr.

A failed write is not taken as a failed disk at once, as a cable that
glitches or a disk that resets would otherwise cost a rebuild: it is tried
again, up to twice per request, half a second apart. The disk is failed if
the write still fails, if the disk has gone from the system, or after more than 10
failed writes since the start. Each retry is counted in `status` and
notified (a warning). A request that takes 10 seconds or more is counted
too, and notified once per new slow request, as a slow disk often fails
soon; such a disk is not failed for it.

A disk that stops answering is failed: any read, write or flush with no
answer after 60 seconds is given up, the disk is taken out of the array
and its data served from parity, as when it fails, without trying it
again. The kernel's own timeouts (30 seconds per command for SATA and
SAS, then retries) can take minutes, and some USB bridges never answer;
60 seconds lets a disk that recovers from a single stall stay. The
request that was given up stays with the kernel until the disk answers,
if ever. The alert says why the disk was taken out.

A rebuild that meets bytes no disk can give back (a sector of another disk
that cannot be read, with no parity left to cover it) does not stop for
good: those bytes are recorded as lost on the disk being rebuilt and on
the disk that could not be read, the unreadable sectors are overwritten
(which makes most drives remap them), and the rebuild goes on. Lost bytes
read as an error, never as wrong data, until written again, which clears
them; the record is kept on every member disk. `paritas lost` lists them
and the files using them, and an alert is sent. The status says so too,
and the health summary turns to a warning.

It keeps running when the array is stopped (`paritas stop`, or *Stop
array* on the web page), showing the array as found on the disks, and
starts it again on `paritas start` (or *Start array*). Ctrl-C, SIGTERM or
`paritas stop --exit` ends it. A start after a stop looks at the same
disks (with `DEVICES` given: those and the disks the array last used, such
as a replacement), and is refused while a member is not found, unless
forced: see `paritas start`. If starting fails, the server stays up with
the array stopped and reports why.

| Option | Meaning |
| --- | --- |
| `--no-start` | Do not start the array: wait for `paritas start`. |
| `--health-interval <MINUTES>` | Read the member disks' health (see `paritas health`) at start and then every this many minutes. Default 30; 0 never. A disk that gets worse is reported on stderr and notified (see `paritas notify`), and each reading is added to the disk's health history (see `paritas smart`). |
| `--hdd-temp <WARN,CRIT>` | Hard disk temperature limits in °C: a warning at or above the first, failing at or above the second. Default `45,55`. |
| `--ssd-temp <WARN,CRIT>` | The same for SSDs and NVMe drives. Default `60,70`. |
| `--write-mode rmw` (default) | Read-modify-write: a write reads the old data and parity, then writes the new. Touches only the target and parity disks. |
| `--write-mode reconstruct` | Reconstruct-write: a write reads the other data disks and computes parity from scratch. Never reads the target or parity disks; faster for large writes when every disk is spinning. |
| `--queues <N>` | Queues per device, each with its own thread and 16 workers. Default: the number of CPUs, at most 4. |
| `--mount-root <DIR>` | Mount the filesystems at `<DIR>/disk1`, `<DIR>/disk2`, … instead of under `/mnt`. |
| `--no-mount` | Mount nothing, disks or shares: mount the devices yourself (and unmount them before stopping). |
| `--shares-file <PATH>` | Where share settings are kept. Default `/etc/paritas/shares.json`. |
| `--smb-conf <PATH>` | Where the Samba share definitions are written, while the shares are mounted. Default `/etc/samba/paritas-shares.conf`, which `/etc/samba/smb.conf` must include (see `paritas share`). |
| `--exports <PATH>` | Where the NFS exports are written. Default `/etc/exports.d/paritas.exports`. |
| `--notify-file <PATH>` | Where notification settings are kept (see `paritas notify`). Default `/etc/paritas/notify.json`. |
| `--state-dir <DIR>` | Where the notifications (`notifications.json`) and each disk's health history (`health/`) are kept. Default `/var/lib/paritas`. |
| `--wait <SECONDS>` | Before starting, wait up to this long for every member disk to appear, saying which are awaited. Disks that were already missing when the array last stopped are not waited for. A member still not found is marked missing, and must then be rebuilt. If not a single disk of any array has appeared after 20 seconds, it stops waiting and starts with the array stopped (a new system has none). Default 0. Useful at boot, where disks can be slow to appear. |
| `--if-disks-missing start` (default) | If a member disk that was in the array at the last stop is still not found after `--wait`, start without it: it is marked missing and emulated from parity. |
| `--if-disks-missing hold` | Do not start then: keep the array stopped, say which disks were not found (in `status`, on the web page, and by an alert), and wait for `paritas start` or *Start array*: with the disk put back, nothing needs rebuilding; started without it (`paritas start --force`, or confirming on the web page), it is marked missing. A disk that was already missing at the last stop does not hold the start. The systemd unit uses this. |

It answers requests from `paritas status`, `replace`, `format`, `share`,
`user`, `notify`, `smart`, `start` and `stop` on its control socket (see General). Only one
server runs at a time.

Ctrl-C, SIGTERM or `paritas stop` stops serving: network sharing ends,
the shares and the filesystems it mounted are unmounted, and the array is
stopped cleanly (then Ctrl-C and SIGTERM end the server).
This is refused, with the reason, and serving goes on, while:

- one of its shares or filesystems is in use (it names the programs with a
  file or directory open in it, such as a shell whose current directory is
  there);
- an array device is mounted anywhere else (such as a second mount made by
  hand) or held by another block device (such as device-mapper);
- a device is still held after unmounting: mounted in another mount
  namespace, or open exclusively by a program;
- a disk is being formatted.

Fix that, then press Ctrl-C again or rerun `paritas stop`. Shares and
filesystems already unmounted when one turns out to be in use are mounted
again.

To serve at boot, install the systemd unit in `contrib/systemd/`.

If the server is killed or crashes instead, its devices stay, and what is asked of them waits
(`UBLK_F_USER_RECOVERY`). The next server, which the systemd unit starts within a second, goes on
with them: filesystems, shares and containers stay as they are and only pause for a few seconds, and what the
dead server had not answered is asked again. A disk that is gone by then is treated as one that failed
in use, not waited for. If the next server cannot go on with them (another array, a start that
fails, or systemd giving up after five crashes: `paritas-gone.service`), they are removed, the shares
first: what uses them gets errors then, rather than waiting for ever. Run by hand, without systemd, the
devices of a server that was killed wait until `paritas serve` is started again.

### `paritas add <DISK> [--erase] [--parity] [--array <ARRAY>] [DEVICES]...`

Adds a disk to the array as a new data disk, in the lowest free slot
(disk 4 after disks 1–3), and folds it into parity: each region of the
disk is added to parity in turn. The disk can be formatted and used at
once; its own files are protected once the fold is done, and the other
disks stay protected throughout.

With `--parity`, it is added as a new parity disk instead, in the next
row (Q after P): it is computed from the data disks, as a replaced parity
disk is rebuilt, and protects nothing until that is done (the array
survives no more failures than before meanwhile). It must be at least as
large as the largest data disk; a larger one is used as far as the
largest parity disk already in the array.

- The disk must be blank, or `--erase` given: it is partitioned as a
  member, which destroys what is on it. Whatever data lies in its data
  region is folded in, so no slow zeroing pass is needed first.
- A data disk larger than the smallest parity disk is added and used only
  as far as that: its data partition is made that size, and the rest of
  the disk is left unpartitioned and unused (the command says how much of
  it is used). It must not have larger logical blocks than the array.
  Parity is moved to a larger disk with `swap`, which raises this limit;
  `grow` then has the disk use the rest.
- What cannot be added (too small, blocks that are too large, a member that is not active) is
  refused, before a stopped array is started for it.
- Every member must be active: missing disks are replaced, and a rebuild
  or another fold finishes, first.

While `paritas serve` runs, the disk is added at once, whether the array is
used or stopped: used, a data disk gets a device beside the others, whose files
stay in use, and can be formatted; stopped, the array starts with it. It is folded in
the background, shown by `paritas status`. Without a server, it starts the array, adds
the disk, folds it in with progress, and stops cleanly; Ctrl-C stops after the
current step, and `run` or `serve` finishes the fold. A data disk is
taken out again with `paritas remove`.

### `paritas trust <MEMBER>... --yes [--array <UUID>] [-- DEVICES...]`

The way back when more disks dropped out than parity covers, the disks
themselves are fine, and they are out of date everywhere (`status` shows
them `(stale)`): usually they come back by themselves (see *Disks that
come back* under `status`), but not if no parity disk was there to
record their absence. The array then cannot start (`status` says so, and
names them), and neither they nor parity can be rebuilt from the rest.

`trust` accepts the named data disks as they are: each keeps its files as
they were when it dropped out, and every parity disk that is present is
rebuilt from all the data disks. What was written to the accepted disks
while they were missing is lost, and the array is unprotected until the
rebuild finishes. `--yes` confirms that.

- Only data disks (`disk1`, `disk2`, …), each marked missing with its
  disk present. Parity is never accepted: it is recomputed.
- Every data disk must be present afterwards; one still missing is
  refused, since parity cannot be computed without it.
- Refused for a data disk being rebuilt, folded in or folded out.

While `paritas serve` runs, the array must be stopped: the server accepts
the disks and starts the array, rebuilding parity in the background. The
web page offers the same as *Accept as it is…* on the stopped array, when
it cannot start because of out-of-date disks. Without a server it only
changes the disks; `paritas run` then rebuilds parity. When parity still
covers the missing disks, prefer `replace` (below), which rebuilds them
and loses nothing.

### `paritas replace <MEMBER> <DISK> [--force] [--array <UUID>] [DEVICES]...`

Replaces a missing member with a new disk and rebuilds it. **Destroys
everything on `DISK`.**

While `paritas serve` runs, the server does it: it makes the same checks,
partitions `DISK`, starts the rebuild in the background and returns at once
(`--array` and `DEVICES` are ignored). Follow the rebuild with
`paritas status`. Filesystems stay mounted throughout. The new disk's
health is read at once; the old disk's reading is not shown for it (nor is
any reading of another disk, told apart by serial number). Otherwise, it works
as described below, then stops the array cleanly.

`MEMBER` is a name as `status` shows it: `disk1`, `disk2`, …, `P`, `Q`, or
`parity3` and up (case and spaces are ignored, so `"parity Q"` works too).
It must be missing: either recorded as missing, or not found among the
disks probed. `DISK` must not be in the `DEVICES` list.

1. Before starting the array, checks that the member is missing and that
   `DISK` is blank. A disk that is not blank is refused unless `--force` is
   given, except the member's own stale disk, which can be re-added without
   it (for example after a loose cable made it drop out). If the start
   brings the member back instead (see *Disks that come back*), there is
   nothing to replace, and `replace` says so and stops.
2. Starts the array (resyncing after an unclean stop, as `run` does).
3. Partitions `DISK` with a data region of the member's recorded size. A
   larger disk's extra space is left unused until `paritas grow`. Refused if the disk
   is too small, or has larger logical blocks than the array's disks
   (4 KiB on an array of 512-byte disks).
4. Rebuilds the member from the other disks and parity, showing progress,
   and stops the array cleanly.

In an array without parity there is nothing to rebuild from: the new disk is
in use at once, empty, and the files of the old one are lost. Put that back
instead if it still works. `paritas remove` takes a disk that is gone out of
the array.

Until the rebuild passes an offset, the member's data there is still
emulated from parity, and the array counts it as unavailable. Ctrl-C (or
SIGTERM) stops cleanly after the current step; `run` or `serve` resumes
the rebuild from its checkpoint.

| Option | Meaning |
| --- | --- |
| `--force` | Allow a disk that is not blank, including a disk of another array. |

### `paritas grow <DISK>`, `paritas grow <DISK> --cancel`

Has a data disk use all of its disk. One that is larger than the smallest parity disk is used
only as far as that; once parity is on larger disks (`paritas swap`), or if a disk was replaced
by a larger one (`paritas replace`), there is more room on it than is used. Needs `paritas
serve`, with the array running.

- **First** the rest of the disk is written full of zeros, in the background, as far as the
  smallest parity disk reaches (in an array without parity, to its end). `paritas status` shows
  how far it is (`growing`), and a notification says when it is done. The files on the disk are
  not touched, the shares can be used, and the array stays protected.
- **Then, once the array was stopped and started,** the disk is larger, and its filesystem is
  grown as it is mounted (XFS, ext4 and Btrfs). Until then nothing changes.
- It goes on after a restart or a power cut: at most the last half minute is done again.
- `--cancel` ends it at any time before that start: the disk stays as large as it is.
- Refused for a parity disk (it is used in full), a missing disk, one that is being changed or
  emptied, and where there is nothing to gain: the message says what the disk could hold.

The web page has it on the disk's own page, as *Use All of This Disk*, and *Storage › Actions ›
Move to a Larger Disk* names the disks that can grow.

### `paritas swap <MEMBER> <DISK> [--erase]`, `paritas swap --cancel [--array <ARRAY>]`

Changes the disk of a member that is *in use* for another, as large or larger:
for a **larger parity disk**, a **larger data disk**, or a disk that **still works
but is getting worse**. **Destroys everything on `DISK`.** Needs `paritas serve`,
with the array running.

The array is protected all the time. The member is copied to the new disk in the
background, and what is written to it meanwhile goes to both; the old disk stays in
use until everything is there, and then the new one takes its place. What the old
disk cannot read is made from the others. `paritas status` shows how far it is, and a
notification says when it is done.

- `DISK` must be blank, or `--erase` given, and hold at least as much as the member.
- One disk is changed at a time in each array. `--cancel` needs `--array` only if one is being changed in several.
- **Parity:** the whole new disk is used. Data disks as large can be added once *every*
  parity disk is: with P and Q, change both, one after the other.
- **Data:** the new disk is used as far as the smallest parity disk reaches. The new
  room is there after the array was stopped and started once, when the filesystem is
  grown (XFS, ext4 and Btrfs).
- Afterwards the old disk can be taken out. A data disk has its files still, on an
  ordinary partition; a parity disk is blank.
- **Until it is done nothing depends on the new disk:** if it fails, the old disk is the
  member as before. `--cancel` ends the change, and leaves the new disk blank.
- **It goes on after a restart**, or a power cut, from where it was: at most the last half
  minute is copied again, and what was being written then. At boot the server waits for the
  new disk as it does for the array's. If the array ran without it meanwhile, or the old disk
  was written to elsewhere, what was copied cannot be used: a notification says so, and the
  change has to be started again.
- A *missing* disk is replaced instead (`paritas replace`), as there is nothing to copy.

The web page has it on **Storage › Array › Assignment**, as *Change…* beside each disk.

### `paritas web [--listen <ADDRESS:PORT>] [--tls auto|on|off] [--cert <PATH> --key <PATH>] [--password-file <PATH>] [--redirect <ADDRESS:PORT>] [--demo]`

Serves the web interface until Ctrl-C. A side menu leads to its pages, in
groups that open and close: **Dashboard**; **Storage** (**Array**, with the tabs *Status*, *Assignment*
and *Cache*; **Actions**; **Pools**; **Encryption**; **Unassigned Disks**; **Settings**: parity checks, file checksums, self-tests, spinning
down and spinning up); **Shares**, with the tabs *On This Server* and *Remote Shares*; **Users**;
**Docker** (**Overview**, **Templates**, **Stacks**, **Containers**, **Images**,
**Networks**, **Volumes**, **Docker Settings**); **VMs** (**Virtual Machines**, **Templates**, **VM Settings**);
**Notifications**; **Tools** (**File Explorer**, **File Transfer**, **Mirror Backup**, **Open Files**, **Deleted Files**, **Console**, **Packages**, and **Hardware**, with the tabs
*Overview*, *PCI Devices*, *USB Devices*, *SAS Cards* and *Kernel Log*); and **Settings** (**System**, **Network**, **Remote Access**,
**UPS**, **Boot Disk**, **Notification
Delivery**, **Update**, **Logs**, **Diagnostics**).

**Quick Actions**, at the top of every page for an administrator, stops and starts the array, or all of them or one beside the first, and shuts
the server down or reboots it (the last two on the Paritas OS only). Each is asked first, but for a start.

**Storage › Actions** leads through what is done to an array, step by step: making one, also beside the one there is; replacing a disk
(rebuilt if it is missing, copied if it still works), adding one, moving to a larger one, taking one out, a second
parity disk, and a cache. Each step looks at how things are, so a guide goes on where it was after a
restart; what was chosen is kept in the browser.

Each disk on the Array page leads to its own page (**Storage
› Disk 2**, logged in). Beside its entries the menu shows what needs
attention, a closed group too: the array's state when it is stopped, degraded, rebuilding or a disk is added or removed,
a parity check's progress, how many disks are unassigned, how many
Docker projects failed (as of logging in, or the Docker pages) and how many
notifications are unread. The button at its top collapses it to a rail of
icons (names on hover, a dot on a group that needs attention), which the
browser remembers; on a phone it is a drawer opened from the header.
The array's identity, its generation and how many regions are being written to are on the
Array page; parity that a crash left in doubt is told of there and on the Dashboard.
*Find a page* (or `/`) narrows the menu to the pages whose name or
keywords match ("ssh" finds System) and Enter opens the first. The header
keeps the array's health, *Quick Actions* and the notification bell on every page; the bell
shows how many notifications are unread and opens the latest few, with
*Mark all read* and a link to the **Notifications** page. Each page has
its own address (`#/storage`, `#/storage/actions/replace`, `#/storage/settings`, `#/storage/unassigned`,
`#/settings/system`, `#/hardware/usb`, `#/disk/disk2`, `#/files/share%2Fmedia/photos`,
`#/notifications`, …; `#/main`, of
earlier versions, leads to the Array page), so it can be bookmarked and
reloaded.

The **Dashboard**, the first page, shows the server at a glance, each part
leading to its page (the array's health is in the header, on every page):
the space used, how many disks
can fail, the disks needing attention, the shares, each disk with its
health, temperature and space, and the latest notifications. On a new
system it lists the first steps (create the array, format a disk, make a
share, choose where notifications go) until all are done: the last two can
be skipped, and the list hidden; that is kept on the server
(`web-ui.json` in the state folder), and *Show Getting started* on the
Dashboard or on Settings brings it back. It also warns when the server's
clock is far from the browser's.

The Dashboard draws the array's disks in one of two views, switched at the
top of the panel: the **Array view**, a block per disk grouped by role
(data, parity and cache, each its own colour) inside the array's dashed
outline, with each disk's size, space used and any problem; and the
**Chassis view**, a drawing of the server with each disk in a labelled bay
and a light for its state. *Chassis…* sets whether drives go in from the
front (most towers and rack servers: drawn from the front) or from the top
(such as 45Drives' servers: drawn from above), whether they lie flat or
stand upright side by side (as in most desktop NAS boxes), how many bays there are and
how many are in a row; the disks fill the bays in order, data disks, then
parity, then the cache disk (*C*, leading to **Storage › Array › Cache**), until *Arrange* puts them where they are: click a disk then a bay
(or the arrow keys and Enter), or drag a disk to a bay, to swap them;
*Back to the default order* undoes that. A disk that is not in the chassis
(in a USB enclosure, say) goes in the dashed **External** area beside it:
drop it there while arranging, or click it and then the area; it then
fills no bay, and stays there until dragged back to one. Each bay shows the disk's number
(*P* and *Q* for parity, *C* for the cache) beside it and its size; hovering over it shows
its serial number. Every block and bay leads to the disk's page. The
view last chosen, and the chassis and its order, are kept on the server,
so the Dashboard opens with them on every computer; the browser also
remembers the view it drew last, so a reload draws it at once rather than
the other view until the server's preferences arrive.

**Activity** on the Dashboard shows what the server was doing over the last hour or the last 24 hours:
how busy the processor is, all its cores together; the memory in use, without the files the system only
keeps in case they are read again; what goes in and out over the network, counted at the physical
interfaces only, so that containers, virtual machines and VLANs do not count twice; and what the array's
disks and the cache's read and write, parity too. Each chart says what it is now. The values of a time are shown
under the pointer, or with the arrow keys once a chart is chosen with Tab; *As a table* has them in
numbers. The server reads the kernel's counters every 5 seconds, which wakes no disk, and keeps
averages of 10 seconds for the hour and of 4 minutes for the day. They are in memory only, so as not
to wear the boot stick: they begin anew when the server starts.

**File Explorer** browses the shares, the array's disks one by one, and the
unassigned disks mounted to browse them, picked on its left (with each
one's free space); the path above the list leads back up. The list shows
names, sizes, types and when each was last changed, folders first,
sorted by any of those (click a column's name; drag a column's edge to
widen it), or as icons (with thumbnails of pictures); *View* also shows or
hides file extensions and hidden files, which the browser remembers, with
the columns' widths. A folder of thousands of entries is drawn a few
hundred at a time, more as the list scrolls (or the keys reach them). Click, Ctrl-click and
Shift-click choose files (a long press on a phone), as do the boxes and
the arrow keys (Space, Enter to open, Backspace to go up, Delete, F2 to
rename, Ctrl-A); the bar above the list, the right-click menu (or
Shift-F10) and each row's ⋮ button then download, rename, copy or move
to a folder chosen in a dialog, delete (asked first), or show the
details on the right (for a file in a share, which disk holds it). Renaming chooses the name without its extension,
and asks before changing the extension. Dragging files onto a folder, a
part of the path or a place offers to move or copy them there. *Upload*
(or the right-click menu) uploads files or a whole folder, as does
dropping them from the computer onto the list or onto a folder; uploads
go on while other pages are open, with their progress under
**Transfers**, and can be cancelled. An upload is sent in parts of 16 MiB:
when the connection drops it tries again, then waits paused (*Resume*);
one left by a page closed or reloaded is listed under **Transfers** with
*Resume…* (choose the same file again: it goes on from where the server's
copy ends) or *Discard*. An upload not finished is kept, unnamed, for a
day. One file downloads as it is; a folder, or several items, download as
one zip made as it is sent (*Download as a zip*). *Download from a URL…*
has the server fetch an `http://` or `https://` address into the folder,
as a job, named from the address. *Write to a disk…*, on a disk image
(`.iso`, `.img`), writes it onto a whole unassigned disk that is blank or
holds data but is not in use (for a USB installer), after its name is
typed to confirm.

Nothing is ever overwritten: when a name is taken where something goes,
the page asks whether to keep both (the new one gets a number, as in
`movie (1).mp4`) or skip those. Copies, moves and deletions are done by
the server, in the background, shown under **Transfers** with their
progress and a *Cancel*; the list of jobs is kept in the state folder
(`file-browser.json`), so it survives a restart (a job cut off by one
is marked failed). For 10 minutes *Undo* under **Transfers** (or Ctrl+Z)
puts back a deletion, a rename or a move, or removes a copy: what is
deleted goes to a hidden `.paritas-trash` folder at the top of its disk
(still taking its space, and never listed) and is emptied after that;
*Delete at once* in the delete dialog frees the space instead, for good. A move between two disks copies, makes sure the
copy is on the disk and whole, and only then deletes the original. Every
path stays inside its place: a link pointing out of a share is shown but
never followed. A share itself, and a share's folder at the top of a
disk, are changed on the Shares page only. New folders and files get the
owner and permissions of the folder they are in.

A disk of the array can be browsed and written to on its own, as when a
file must be on a given disk. That is safe for parity (every write goes
through the array), but bypasses the share's choice of disks and its
minimum free space, so the page says so. Nothing can be put at a disk's
top (each folder there is a share's part), and a name another disk already
has in the same folder of the share is refused, from an upload, a new
folder, a rename, a copy or a move (keeping both picks a name no disk
has): the share would show only one of them.

An unassigned disk with data on it has *Mount to browse* on **Storage ›
Unassigned Disks**: its filesystems (XFS, ext4, Btrfs, FAT, exFAT, NTFS)
are mounted at `/mnt/disks/<label>` and appear in the File Explorer; *Unmount* there
takes them away again. A disk still mounted to browse when the server
stops is mounted again at its next start. A disk unplugged while mounted
is noticed within half a minute: it is unmounted, and a warning says so.

When a session ends (by default 30 minutes after the page was closed, or
left open with nobody using it: the updates a page asks for itself after a
minute without a click, a key or the mouse moving do not keep a session
alive; or the server restarted), the page goes to the login page, saying
the session has ended, as soon as it next asks the server anything. The header's sun/moon button switches
between the light and dark look, or follows the computer's setting.

After a network change on **Settings › Network**, every page shows how
long it has until it is undone, with *Keep these settings* and *Go back
now*, and the address to open if this one stops answering (the new fixed
address, or `<name>.local` for DHCP): log in there and keep them.

Logged in, **Storage › Unassigned Disks** lists the disks not in the array:
every disk attached that is not in the array, with its model, serial
number, size, connection (SATA, SAS, NVMe, eMMC/SD, or USB with its link
speed, marked *Slow* at USB 2 speed), its health (read with the list, as
for array disks, without waking a disk that spun down; not for a disk in
use or unreadable) and what is on it: blank, data, a
member of this or another array, in use, or unreadable. The boot stick
is not listed: it is the system's own, shown on **Settings › Boot Disk**;
nor is the cache's disk, shown on **Storage › Array › Cache** (making an array,
adding a disk, mounting it or writing an image to it is refused too, until
`paritas cache remove`). *Look for new disks* asks the controllers to look again, as
`paritas rescan` does. The list is shown with the array stopped, or with
no array yet, too.

Pages refresh every 2 seconds. **Storage** shows the array's health (protected,
rebuilding, degraded, unprotected or data unavailable, with what to do, in
the words `paritas status` uses), usable
capacity, every disk with its state, rebuild progress, health
(temperature and SMART, with what is wrong), corrected read errors,
failed writes tried again, slow requests, lost bytes (with `paritas
lost` to find the files) and why a disk was taken out, and each data disk's array device, marked if it is emulated from
parity. While `paritas serve` runs with the array stopped, it shows the
array as found on the disks: each member's disk, those not found, and why
it cannot start or why the last start failed, or that it was not started
at boot because disks were missing (`serve --if-disks-missing hold`). While no server runs, it
says so, and picks the array up once it starts. Needs root, to reach the control socket (see
`--socket` under General).

Paritas Installer sets a new server's password as it makes its drive.
While no password is set, the page (over HTTPS, or on localhost) offers to
choose it, given the **setup code**, and logs in with it: eight letters and
digits that only someone at the server can read, so that nobody else on the
network can choose it first. Paritas OS shows the code on the server's own
screen; it is also in the file `web-password.code` beside the password's
(`config/paritas/` on the boot stick), and in the web server's log. It stays
the same until a password is set, and is then gone. Wrong codes count as
failed logins. Once set, the password is changed on Settings › System, given
the current one, or with `paritas web-password`, which needs no code.

Logged in, it can also:

- **Assign disks to the array**, on **Storage › Array › Assignment**: a row a
  slot, parity P and Q, each data disk and the cache, with the disk in it,
  its size used and its state.
  - **With no array yet** (*Create array…* on Storage leads there), each
    slot has a choice of the unassigned disks: disk 1 at least, parity P unless a box is ticked to
    begin without one, then parity Q (up to six parity disks are possible) and more data disks as wanted, as
    `paritas create` does.
    It shows the space for files and how many disks may fail, how much of
    each data disk larger than the smallest parity disk is used (and that
    making the largest disks parity uses all of every disk), warns of disks
    on USB 2 links, and asks before erasing disks that are not blank (each
    disk's first 18 MiB and last 1 MiB are zeroed and it is partitioned, so
    no old partition table or filesystem shows through). Disks in use
    cannot be chosen. The array then starts by itself, computing parity in
    the background.
  - **With an array**, the empty slots (the next data disk, and the next parity
    disk, up to six) take a disk, as `paritas add` (and `--parity`)
    does, while the shares stay in use: with every member active (it says which to wait for or replace
    first), and after asking before erasing a disk that is not blank. It
    says how much of a larger disk is used. The disk is brought in in the background; an
    array that is stopped starts with it. Each disk in use has *Change…* (as `paritas swap`), a missing member
    *Replace…* (below), and an empty cache slot, with the array running,
    takes a disk as the cache (formatted XFS; Storage › Array › Cache has the choice of the
    filesystem and of a mirror). A data disk is taken out on its own page (as `paritas remove`).
- **Add a data disk** from Storage › Unassigned
  Disks too: each unassigned disk has an *Add to array…* button, which says
  how much of the disk will be used. It asks before erasing a disk that is
  not blank, and folds the disk into parity in the background.
- **Erase a disk** that is not in the array, on Storage › Unassigned Disks, or a data
  disk's filesystem, on its own page (*Erase…*, as `paritas erase`).
- **Replace a missing disk.** A *Replace…* button next to the missing
  member lists the disks not in the array, with what is on each. Only a
  blank disk at least as large as the member, or the member's own disk
  (re-adding it), can be chosen; disks with data, of another array, or in
  use by the system (mounted, or under LVM or device-mapper) are listed but
  cannot. The rebuild then runs in the background, as with `paritas
  replace` while serving. To use a disk with data on it, erase it first (Storage › Unassigned
  Disks), replace on **Storage › Actions**, which asks to erase it, or
  use `paritas replace --force`.

  With hot-swap bays, tick *My server has hot-swap bays* first: the dialog
  then offers the old disk, if it is still attached and can be identified
  (by its own array metadata, or because it cannot be read), to spin down
  and detach, as `paritas detach` does. Pull it out, put the new disk in,
  and press *Look for new disks* (as `paritas rescan` does) to find it.
- **Format a disk** with no filesystem, as `paritas format` does: a
  *Format…* button next to it asks for the filesystem (XFS, Btrfs or ext4)
  and for the disk's name to confirm, and has *Encrypt it*.
- **Manage shares**, as `paritas share` does: the Shares page lists them
  (to anyone who can see the page) with their free space and settings;
  logged in, *New share…*, *Edit…* and *Remove* create, change and remove
  them, including who may use them over SMB and NFS. *Remove* on a share
  with files says so, and deletes them only once the share's name is
  typed (as `remove --delete-files`).
- **Manage users** (logged in), on the Users page: add users, change their
  passwords and remove them, and see the shares each may use over SMB.
- **Copy files from and to other computers** (logged in), on File Transfer:
  over SFTP, SCP, FTP (with TLS or without) or SMB (Samba, Windows). The
  other computer's folders are on one side and this server's shares and
  disks on the other; what is ticked is copied into the folder open on the
  other side, and files there already stay, are replaced by newer ones, or
  if they differ. Nothing is ever deleted there. It goes on in the
  background, with its progress, and can be cancelled; stopping the array
  cancels it. *Schedule…* has it done on chosen days (see `paritas transfers`).
  - Passwords are asked for and not kept; a connection can be saved without
    one (`config/paritas/transfers.json`). For SSH the server can have a key
    of its own (`transfer-key`, beside it) to log in with.
  - The first time, an SSH computer's fingerprints are shown to be
    confirmed; with a saved connection, another key is refused later.
  - SCP cannot list folders, so its paths are typed, and it replaces what is
    there. Use SFTP if the other computer has it.
  - The copying runs in a sandbox that reaches the folder chosen and no
    other. Files brought here belong as those around them do. `rclone`, an
    optional package of the release, does it (`scp` for SCP): it is
    installed the first time.
- **Make pools**, on Storage › Pools, as `paritas pool`.
- **Encrypt disks, and unlock them**, on Storage › Encryption, as `paritas encryption` and `paritas unlock`: the passphrase is chosen and changed, the recovery
  key shown and typed back, an array that has files encrypted, and a damaged header restored. *Encrypt it* is where a disk is formatted, and a cache or a pool made.
- **Serve several arrays**, on Storage › Array, *Arrays*, as `paritas array`: made, started, stopped, named, taken in and forgotten.
- **Use shares of other computers**, on Shares › Remote Shares, as `paritas remote-share`.
- **Get deleted files back**, on Tools › Deleted Files, as `paritas undelete`, and see **what is in use**, on Tools › Open Files, as `paritas open-files`.
- **Keep copies on another Paritas server** (logged in), on Mirror Backup, as `paritas mirror`: invitations
  are entered and made, the key is shown, printed and typed back, shares are sent and files got back.
- **Turn the server off, or restart it** (logged in), on Settings › System: *Shut Down…* and *Restart…*, asked first. As
  `systemctl poweroff` and `systemctl reboot` do, that stops containers, virtual machines and the array first. On the
  Paritas OS only.
- **Change the system's settings** (logged in), on Settings › System, as
  `paritas system` does: host name and time zone, root's SSH keys and
  root's console password. When the server's clock is more than 2 minutes from
  the browser's and NTP does not keep it (a board without a clock battery,
  or no internet), it offers to set it to the browser's time.
- **Change the network, and see it drawn** (logged in), on Settings ›
  Network: DHCP or a fixed address, as `paritas system set` does, with each
  wired interface's link, addresses, router and MAC address; and under it
  a diagram, made from what is there now and kept current: each local
  network (its subnet and router), the server's interfaces with their
  addresses, Docker's networks with their subnets, and the running
  containers on each, with their addresses and published ports. The lines
  tell apart a bridge network (reached through the server), a macvlan or
  ipvlan one (on the local network, from the interface it uses) and the
  server's own (`host`). Pointing at anything lights what it is connected
  through; containers and networks link to their pages. A container on
  several networks is drawn on each. So are the virtual machines that
  run, marked *VM*: those on the local network from the interface they
  use, those on the private one behind the server, with their addresses
  where they are known. In a narrow window it is a tree.
  Below the interfaces are the server's **VLANs** (`--vlan`), each with an
  address there or none.
- **Use the command line** (logged in), on Console: root's shell, in the
  page. It is a terminal with colours, full-screen programs (`nano`,
  `less`, `top`), 3000 lines to scroll back, copying (select, then Ctrl-C;
  with nothing selected Ctrl-C interrupts, as usual) and pasting (Ctrl-V),
  text size and *Full screen*. The session goes on while other pages are
  visited or the page is reloaded; *New session* ends it and starts
  another. It ends when the login that opened it does (logging out, or the
  time without use: typing counts as use, a command running does not) and
  when `paritas web` restarts. Whoever has the web password is root here,
  so it can be used only as logging in can: over HTTPS, or on localhost.
  Opening and closing one is logged, what is typed is not. `paritas serve`
  starts the shell, in a systemd scope of its own, and passes its
  terminal to `paritas web`, which stays in its sandbox; a folder of the
  array open in it (`cd /mnt/disk1`) keeps the array from stopping, as in
  any shell.
- **Reach it from away** (logged in), on Settings › Remote Access:
  Tailscale, as `paritas tailscale`, and who may reach the server at all, as `paritas allowlist`.
- **See the boot disk** (logged in), on Settings › Boot Disk: the USB stick
  the system started from, as `paritas system stick` shows it, with its
  device, size, model, serial number and connection (USB 2 is enough for
  it), its partition, space, I/O errors and bytes written; the backups of
  its settings on the array (with the disks each is on), *Back up now* (as
  `paritas system backup`), *Download settings*, which saves the stick's
  `config` folder as a tar file on the computer (as `paritas system backup
  --to`), and *Restore* on each backup (as `paritas system restore`, after
  asking), then *Restart now* to use the settings. *A New Boot Drive* makes another drive a copy
  of the stick (as `paritas system copy-stick`). A new stick without
  settings, on a system whose disks have backups, is offered the newest
  there and on the Dashboard. Off the Paritas OS, it says the system
  started from its own disk.
- **Read notifications** (logged in), on the Notifications page: newest
  first, unread ones marked, to mark read or clear, as `paritas notify` does.
- **Read the logs** (logged in), on Settings › Logs: download this boot's
  log so far, or one kept on the stick from an earlier boot (as `paritas
  system logs`).
- **Make a diagnostics report** (logged in), on Settings › Diagnostics:
  *Show* it on the page, or *Download* it to attach to an issue on GitHub,
  as `paritas system diagnostics` does, with personal and sensitive
  details taken out.
- **See the hardware** (logged in), under Hardware: *Overview* (the
  system's maker and model, mainboard, firmware and how it started,
  processor, memory, kernel, how long it has run, and its temperature,
  fan and voltage sensors), *PCI Devices* (as `lspci` lists them: address,
  device and maker, kind, `vendor:device` ID and driver, or none, with a
  filter), *USB Devices* (as `lsusb` does, as a tree under each bus: device,
  kind, ID, link speed and driver, such as `uas` or `usb-storage` for a
  disk) and *Kernel Log* (as `dmesg` does: the kernel's messages since the
  system started with their time, all or only warnings and errors, or
  errors, with a filter, *Refresh* and *Download*). Serial numbers are not
  shown.
- **Choose where notifications go** (logged in), on Settings ›
  Notification Delivery: email, push services, a syslog server and how full a disk may get, each
  destination with the least level it gets and how its last sending went;
  *Send a test* tries the settings on the page before they are applied.
  Passwords and tokens are never shown, only that they are set.
- **Tell the array's disks apart**: Storage shows each disk's connection
  and serial number under its device, as `paritas health` does, whether or
  not its health can be read. Disks on a USB 2 link are named there and on
  the Dashboard, as they slow down every check and rebuild.
- **See a disk's page** (logged in): its health in full, SMART self-tests
  (*Short test*, *Extended test*, *Stop test*, with the progress and the
  disk's own log of past tests), *Acknowledge* for its warning counts
  and *Warn again* to undo it (as `paritas smart ack`), its SMART attributes (folded away until
  opened) and its health history, charted (temperature, and the sectors
  reallocated, pending or unreadable) and listed, as `paritas smart` does.
- **Stop the array** from the Array operation panel on the Array page, as `paritas stop` does (ending network sharing,
  unmounting its shares and filesystems, and refused while one is in use).
- **Start the array** again, as `paritas start` does. With a member not
  found, it asks to confirm starting without it (it is then marked missing,
  to be rebuilt).

Logging in is possible over HTTPS, or on localhost (reached directly or
through an SSH tunnel, `ssh -L 8080:localhost:8080 <nas>`), so the password
never crosses the network in clear. Over plain HTTP elsewhere, the page
only says so. Nothing about the system is shown without a login: before
it, the page shows only a log-in form (or, while no password is set, the
form choosing it), and the server answers only that and whether one can
log in; logging out, or a session ending, reloads the page so nothing it
showed stays on screen. Over HTTPS the session cookie is marked `Secure`, and plain HTTP
sent to the HTTPS port is redirected to HTTPS.

Listening on the network turns HTTPS on by default. Without `--cert` and
`--key`, the first start makes a self-signed certificate (for the host
name, `<host>.local`, `localhost`, 127.0.0.1 and ::1, valid until 2045) and
keeps it in `/var/lib/paritas/web-cert.pem` and `web-key.pem` (root only)
for the next starts. Its SHA-256 fingerprint is printed at each start
(`journalctl -u paritas-web` under systemd): browsers warn about a
self-signed certificate, so check that the fingerprint they show matches
before going on. Delete both files to make a new one. With a certificate
of your own signed by a certificate authority (`--cert`), browsers are
also told to use HTTPS only for this host for a year (HSTS,
`Strict-Transport-Security`); never with a self-signed one, which they
would then refuse to accept.

Five wrong passwords from one address within a minute block logging in
from it for that minute (an IPv6 address counts with its /64 network);
other addresses can still log in. Once 30 have failed from anywhere
within a minute, every address that failed waits too. A session ends after 30 minutes
without a request (an open page asks every few seconds, so this counts
from when it was closed), 12 hours after logging in, or when `paritas web`
restarts. **Settings › System** changes the 30 minutes (15 minutes to a
day) or turns it off (*Never*: a session then lasts its 12 hours, which
it warns about); it is kept in `web-ui.json` in the state folder, and
applies to sessions already logged in. **Change password…** there changes
the web password, given the current one, and ends every other session with
its Consoles; setting one with `paritas web-password` ends them all. **Log
out everywhere** ends every session without a new password. Logins, failed logins and actions are logged on stderr (the
journal, under systemd).

**Temperatures in** (Settings › System) is Celsius or Fahrenheit, for the
web page on every computer, for notifications, and for what the `paritas`
command prints. The limits of `paritas serve --hdd-temp` and `--ssd-temp`,
and `/api/`, stay in degrees Celsius.

| Option | Meaning |
| --- | --- |
| `--listen <ADDRESS:PORT>` | Where to listen. Default `127.0.0.1:8080`, reachable from this machine only. For the network, such as `0.0.0.0:8443`. Nothing is shown to anyone who can reach the address until they log in. Listening on localhost, requests must name `localhost` (or `127.0.0.1`, `[::1]`) as their host. |
| `--tls auto\|on\|off` | HTTPS. `auto` (the default) is on unless listening on localhost. With `off` on the network, nobody can log in from there, so the page shows nothing. |
| `--cert <PATH>`, `--key <PATH>` | Your own certificate (with its chain) and private key, PEM, instead of the self-signed one. Both or neither. |
| `--password-file <PATH>` | Where the password's hash is. Default `/etc/paritas/web-password`. Without one, the page asks (on localhost or over HTTPS) for the setup code, kept beside it in `web-password.code`, to choose one, and shows nothing until then. |
| `--redirect <ADDRESS:PORT>` | Also listen for plain HTTP here, such as `[::]:80`, and send every request to the same page over HTTPS. Needs HTTPS. Plain HTTP sent to the HTTPS port itself is always redirected. |
| `--demo` | Show a made-up array with a missing disk and some spares, instead of the real one; its password is `demo`. With HTTPS, its self-signed certificate is kept in memory only. Replacing and stopping work on the made-up array; restart to start over. Works without root and on any OS. |

To serve it at boot, install `contrib/systemd/paritas-web.service`, which
runs it sandboxed, on localhost; its comments show how to serve it on the
network over HTTPS.

### `paritas web-password [--password-file <PATH>] [--stdin | --two-step-off]`

Sets the web interface's password: asks for it twice (without echoing),
or with `--stdin` reads one line from standard input. It must have at least
8 characters. Stored as an argon2id hash in `--password-file` (default
`/etc/paritas/web-password`), readable by root only. Every login to the
web page ends. Takes effect at once,
without restarting `paritas web`.

**Two-step login** is turned on on the web page (*Settings › System*): logging
in then takes a code of an authenticator app too (TOTP: six digits, new every
30 seconds), or one of eight recovery codes, each of which works once.
`--two-step-off` turns it off without the web page, for someone who has lost
both, and leaves the password as it is. The app's secret and the recovery
codes' hashes are beside the password's file, in `web-password.two-step`. A
code works once; ten wrong ones with the right password within ten minutes, from
anywhere, stop all logins for that time.

### `paritas certificate show | set <CERT> [KEY] | remove`

The certificate the web page is served with over HTTPS. Paritas makes one
itself, which browsers do not know and warn about. One of your own, from an
authority your browsers trust and for a name the server has in your network,
takes its place.

- **`show`** says whose it is, the names it is for, who signed it, its
  fingerprint, and how long it is good.
- **`set <CERT> [KEY]`** checks and uses your own: PEM files, the first with the
  certificates that lead to the authority too (often `fullchain.pem`), the
  second with the key, unless both are in one. Refused if the key belongs to
  another certificate or has a password, or the certificate has ended.
- **`remove`** goes back to the one Paritas made.

A running `paritas web` takes a change up within seconds, without a restart,
so a script that renews certificates can use `set` over SSH. Yours is kept
in `/var/lib/paritas/web-own.pem`, readable by root only, and is in the
settings' backups. If it cannot be used, the page is served with the one
Paritas made, and says why. Its end is told 21 days, 7 days and a day before.
Browsers are not told to insist on HTTPS (HSTS) for it: they would refuse
the page once it ended.

Not with `paritas web --cert`, which is given its certificate when it starts.
Also on the web page, on **Settings › System**.

**From Let's Encrypt** (web page only, on the Paritas OS): a certificate for
a domain of the user's, gotten and renewed by `lego`, an optional package that
is installed when it is first needed. That the domain is the user's is shown
by a record in its DNS (`dns-01`), so nothing has to reach the server from the
internet. Any DNS provider that lego knows can be used; `exec` and `manual`
cannot, as they run a program or wait for someone. The access to the provider is
kept in `/etc/paritas/acme.json` (root only, in the settings' backups) and never
shown again. It is renewed 30 days before its end; a try that fails is told of,
and repeated after 12 hours. `set` and `remove` above end it.

### `paritas lost [--checked <DISK>]`

Lists the bytes of each data disk that a rebuild could not give back (see
`paritas serve`): another disk could not be read there, beyond what parity
covers; and those a rebuild took from parity that a crash left in doubt
(see `paritas run`), which may be wrong though they read without error,
kept (in `suspect.json` in the state folder) until **`--checked
<DISK>`** says the files there were compared with a backup or rewritten. Then, for each disk, the files that use them, as the filesystem
tells (`xfs_io`'s `fsmap`: XFS, which has the reverse map it needs by
default, and ext4), or that no file does (free space, or filesystem
metadata). Those files read with an error where the bytes are lost:
restore them from a backup, or write them again; writing the bytes clears
them from the list. Needs `paritas serve`.

```
Disk 2: 4.0 KiB lost
  bytes 4195840..4199936
  files using them (they read with an error until rewritten):
    /mnt/disk2/photos/2019/img_0412.jpg
```

### `paritas detach <DISK>`

Spins a disk down and detaches it from the system, so it can be pulled out
of a hot-swap bay without shutting down: the disk's cache is flushed, it is
told to stop (SCSI START STOP UNIT; SATA disks get STANDBY IMMEDIATE), and
the kernel forgets it (`/sys/block/<disk>/device/delete`). A disk too
damaged to spin down is detached anyway, and the message says so.

Refused for a partition, for a disk that is not SCSI or SATA (`sd`; NVMe and
virtual devices cannot be detached this way), and for a disk in use:
mounted (or a partition on it), part of the running array, or under another
device such as LVM or device-mapper. A disk of a stopped array can be
detached: the array counts it as missing at the next start, until it is put
back or replaced (`paritas replace`), as when it is pulled out. While `paritas serve` runs, this goes
through it. Linux only.

The disk does not come back until it is put in again (or `paritas rescan`
finds it, if it never left).

### `paritas rescan`

Asks every SCSI and SATA controller to look for disks put in since. Most
controllers notice a hot-plugged disk by themselves; this is for those that
do not, and after `detach`. Goes through `paritas serve` while it runs.
Linux only.

### `paritas startup [--automatic yes|no] [--wait <SECONDS>] [--if-disks-missing hold|start]`

How the array starts with the server: shown, after changing what is given.
Needs `paritas serve`, which uses it from its next start on, before its own
options `--no-start`, `--wait` and `--if-disks-missing`; what was never set
is as these say. Kept with the web page's settings (`web-ui.json`, in the
state folder).

| Option | Meaning |
| --- | --- |
| `--automatic yes\|no` | Whether the array starts by itself, or stays stopped until `paritas start`. |
| `--wait <SECONDS>` | How long it waits for all its disks, at most 1800. It starts as soon as they are there. |
| `--if-disks-missing hold\|start` | If a disk that was in use at the last stop is still not found: stay stopped until started by hand, or start without it, marking it missing. |

### `paritas spin-down [set <MINUTES|never|default> [DISKS]... | now <DISKS>...]`

Spins the array's disks down when they are idle, as Unraid does: a disk
with no reads or writes for its delay is told to go to standby (STANDBY
IMMEDIATE), and spins up again by itself at its next read or write, which
waits for it (a few seconds). A read touches only the disk the file is on;
a write also writes the parity disks. Needs `paritas serve`; the delays
are kept in its state folder (`spin-down.json`). Disks are never spun down
until a delay is set.

- Without an action, shows each disk of the running array, its delay
  (`(all)` when it follows the one for all disks), and whether it is spun
  down, spinning (idle for how long), or cannot be spun down and why:

  ```
  DISK       SPINS DOWN             STATE
  disk 1     after 30 min idle (all) spinning, idle 4 minutes
  disk 2     after 30 min idle (all) spun down 2 hours ago
  parity 1   never                  spinning, idle 4 minutes
  ```

- **`set <MINUTES> [DISKS]...`** sets the delay, in minutes (up to 1440;
  `never` or 0 for never): for all disks, or for the disks named (such as
  `disk 2` or `parity1`), which keep their own; `set default DISKS...`
  puts them back on the delay for all disks.
- **`now <DISKS>...`** spins the disks named down now.

The server looks every 10 seconds, at the kernel's count of each disk's
I/O (`/sys/block/<disk>/stat`). SATA disks, also behind a SAS controller
or a USB enclosure that passes ATA commands, get STANDBY IMMEDIATE through
ATA PASS-THROUGH; other disks not on USB (SAS) get the SCSI standby power
condition (START STOP UNIT). A disk that takes neither (a USB flash stick,
a virtual disk; nothing is sent over USB but the ATA command, as some USB
bridges take a stop for an eject) is not tried again until the server
restarts; `spin-down`, the status and a notification say why. The health
reading leaves a spun-down disk alone. `paritas status` marks a spun-down
disk `spun down`; the web page's **Storage › Settings** shows the same and
sets the delays.

### `paritas array [list|start <ARRAY>|stop <ARRAY>|add <UUID> [--name <NAME>]|forget <ARRAY>|rename <ARRAY> <NAME>]`

Several arrays on one server. Without an action, or with `list`, it shows those that are served, in
their order, then those that are on connected disks and are not served: name, UUID and the numbers
of the data disks.

- `add` lets an array be served beside the others, if none of its disks has a number of theirs. Disks from another
  server are never used by themselves.
- `stop` stops one beside the first while the others go on: its disks leave the shares, and can be taken out. Refused while something on
  them is in use. It starts again with the server, or with `start`. The first one stops with all of them only (`paritas stop`).
- `forget` stops an array, and it is served no more. Its disks keep what is on them. The first array can be forgotten only while its disks are not connected: the
  next one is the first then, and gets what has no array of its own, such as a share.
- `rename` gives it another name (1 to 32 characters).

The first one in the list starts with the server, and the others beside it. If its disks are not there, **none of the others takes its
place**, as the shares would then write to the wrong disks: the server waits for them, and says so. At the boot it waits for the
disks of all of them, but no longer than 20 seconds for an array of which nothing is there, unless it is the first.

`add` starts the array at once, if the server runs its arrays. An array that lacks a
disk it had when it was last stopped is not started; the others are, and that is told. Needs `paritas serve`.

### `paritas pool [list | create <NAME> <DISK>... [--copies 2|3] [--encrypt] [--erase] | adopt <POOL> | add <POOL> <DISK> [--erase] | replace <POOL> <NUMBER> <DISK> [--erase] | take-out <POOL> <NUMBER> | check <POOL> [--every <DAYS>] | stop <POOL> | rename <POOL> <NAME> | delete <POOL> --confirm <NAME>]`

Pools: several disks as one Btrfs filesystem, with everything on two of them, or three, whichever they are. A pool stands beside the arrays; a share is
in one or the other (`paritas share set <NAME> --pool <POOL>`). Without an action, or with `list`, it shows each pool: where it is mounted
(`/mnt/pools/<NAME>`), its room, how many of its disks may fail now without loss, its disks with their numbers, what is being done, and its shares. Also on
**Storage › Pools**. Needs `paritas serve` with an array started.

| Action | Description |
| --- | --- |
| `create` | Makes one of the disks, which are erased; `--erase` is needed for those that are not blank. Disks may differ in size: with two copies, a disk counts for no more than the others together. |
| `adopt` | Uses a pool that is on connected disks and not known here, such as after the settings were lost, or from another server, with the shares in it. `list` shows such pools. |
| `add` | One more disk. The files are spread over it in the background. |
| `replace` | Puts a disk, at least as large, in the place of another, by its number. What is on it is copied from the others, and read from the old one only where no other has it. Also for one that is gone. |
| `take-out` | Puts what is on a disk on the others, and takes it out. Also for one that is gone, where no new disk is coming. Refused if fewer than `--copies` would be left, or the files do not fit. |
| `check` | Reads everything, compares it with its checksums, and puts what is wrong on one disk right from another. `--every` sets how often that is done by itself (30 days at first; `0`: never), while no parity check runs. |
| `stop` | Ends what is being done. Filling a disk that lacks files goes on at the next start of the array all the same. |
| `rename`, `delete` | `delete` erases its disks; no share may be in it. |

Work on a pool is done in the background, goes on after a restart, and the pool can be used meanwhile.

**A disk that was away** missed what was written since, and is never used as it is: it is filled again from the others, whole, as soon as it is back. Which one that is,
is kept in `pools.json` beside `shares.json`. With too few disks the pool is not mounted, and its shares take no files until the disks are back; it is mounted by itself then.

**There is no pool with parity of its own.** Btrfs has RAID 5 and 6, which can lose files in a power cut. An array is for that.

### `paritas spin-up [--at-once <N>] [--limit <WATTS>] [--warn <WATTS>] [--server <WATTS>] [--spinning <WATTS>] [--starting <WATTS>] [--ups <BOOL>]`

Has the array's disks spin up in turn. A disk takes about three times its usual power while it comes up to speed, and
many at once, as for a parity check after a quiet night, can be too much for a power supply. Without options it
shows how that is set, and what the server takes now. Also on **Storage › Settings**, under *Spin Up*.

| Option | Description |
| --- | --- |
| `--at-once` | How many may come up at a time: `1` for one after another, `all` (the default) for all that are used. |
| `--limit` | Disks wait for each other while the server would take more than this. `none` by default. |
| `--warn` | Tell of it once the server takes this much. `none` by default. |
| `--server`, `--spinning`, `--starting` | What is reckoned with: 40 W for the server without its disks, 8 W for a disk that spins, 25 W for one that comes up (the startup current on its data sheet, in amperes, times 12). |
| `--ups` | The UPS feeds this server alone: what it measures counts, where it is more. |

- **A limit never keeps a file from being read.** If no other disk is coming up, the next one goes ahead, whatever the
  limit says. So a limit that is too low has them come up one after another, and is passed all the same.
- A file on a disk that waits opens later: with one at a time, the last of eight disks takes a minute or more.
- A disk that has not been used for 30 seconds is asked whether it sleeps (ATA CHECK POWER MODE), which does not wake it. One that
  does not say, as many USB enclosures and SAS disks, counts as asleep if Paritas spun it down.
- It is for the array's disks, not for the cache, and not for the moment the server is switched on: Paritas does not run yet
  then. The disk controller can do it there (*staggered spin-up*), or a setting of the disks (*power-up in standby*).

### `paritas stop [--exit]`

Asks `paritas serve` to stop the array, and waits until it is stopped
cleanly. Network sharing ends and the shares and filesystems it mounted
are unmounted first. Refused, with the reason, while one of them is in
use, an array device is mounted elsewhere or held by another block device,
or a disk is being formatted (see `serve`); the server keeps serving.
Fails if no server is running, or the array is already stopped.

The server keeps running, ready to start the array again. With `--exit`,
it ends too (after stopping the array, if it was running); the systemd
unit stops this way.

### `paritas health [--array <UUID>] [DISKS]...`

Reads and shows the health of the array's disks: SMART's own verdict,
temperature, hours powered on, and the counts that foretell failure
(reallocated, pending and uncorrectable sectors, link CRC errors, NVMe
media errors and endurance used), with what is wrong. Through `paritas
serve` if it runs (which then keeps the readings), otherwise directly;
with `DISKS`, reads those disks instead, array or not. Linux only; needs
`smartctl` (`smartmontools`).

Each disk is judged:

| Health | Meaning |
| --- | --- |
| ok | Nothing wrong found. |
| warning | Sectors reallocated or waiting to be, link CRC errors (usually a cable, or a USB link), an SSD past 90% of its endurance, or warm. |
| failing | SMART says the disk is failing or an attribute is past its threshold, uncorrectable sectors or NVMe media errors, an NVMe critical warning, or too hot. Replace it soon. |
| standby | Spun down: not read, so as not to wake it; the last reading is kept. |
| unavailable | No SMART data: a virtual disk, a USB flash drive, or a USB enclosure that hides it (not a fault). |

Disks in USB enclosures that `smartctl` does not recognise are tried as
SATA behind a SAT bridge, which most are, and then with the commands of the bridge's maker, if it is
one of those known (JMicron, ASMedia, Realtek and others). `paritas status` shows each
disk's last reading; the web page shows it in a Health column, and names
disks needing attention in its banner.

### `paritas notify <COMMAND>`

Notifications: `paritas serve` tells of a disk going missing (with why,
if it failed while running: it disappeared, stopped answering, or an
error), protection
lost or regained, a rebuild started and finished, read errors corrected
from parity, failed writes tried again, a disk answering slowly, bytes a
rebuild could not give back, a disk's health getting worse (and back to
ok), a data disk filling up, a self-test ending, the USB stick going
away, turning read-only, having I/O errors or filling up, its daily
backup failing, and the array starting, stopping, failing, or not
started at boot because disks were missing. Each has a level: **info**, **warning** or **alert** (needs action
now). The newest 200 are kept in `/var/lib/paritas/notifications.json`
(`serve --state-dir`), and each is sent to every destination set up for
its level or lower: by email and to push services. Without a running
server, the commands read and change the files directly.

| Command | What it does |
| --- | --- |
| `list [--unread]` | The notifications kept, newest first, numbered. |
| `read [IDS]...` | Mark those numbered read; with none, all. |
| `clear` | Empty the history. |
| `send [--level info\|warning\|alert] <SUBJECT> [BODY]` | Make a notification, kept and sent like the server's own: for scripts and cron jobs. Default level info. |
| `show` | Where notifications are sent, with secrets hidden, and how the last sending to each went. |
| `email [OPTIONS]` | Send them by email; settings not given are kept. `--server`, `--port` (default 587 for `--security starttls`, 465 for `tls`, 25 for `none`), `--user` and `--password` (`-` reads it from standard input), `--from` (such as `"Paritas <nas@example.com>"`), `--to` (comma-separated), `--level` (default warning). `--off` stops sending email. |
| `push add <SERVICE> [OPTIONS]` | Add a push destination: `ntfy` (`--url` the topic's address, such as `https://ntfy.sh/mytopic`; `--token` for a protected topic), `gotify` (`--url` the server, `--token` the application's), `pushover` (`--user` key, `--token` the application's), `telegram` (`--token` the bot's, `--chat` an id or `@channel`), `discord` or `slack` (`--url` the webhook), or `webhook` (`--url`: gets a JSON POST of `host`, `id`, `time`, `level`, `subject` and `body`). `--level` the least level sent (default warning). A `--token` of `-` is read from standard input. |
| `push remove <NUMBER>` | Remove a push destination, numbered as `show` lists them. |
| `when [--quiet <FROM-TO>] [--digest <TIME>]` | When they are sent, in the server's local time. `--quiet 22:00-07:00`: between these only alerts are; the rest comes together when they end. `--digest 08:00`: information comes once a day at that time, together; warnings and alerts do not wait for it. `off` turns either off, and sends what waits. |
| `disk-full [--warning <PCT>] [--alert <PCT>]` | When a data disk counts as full: a warning (default 90) and an alert (default 98); 0 turns either off. Told once each time a disk crosses the level, not again until it has dropped 2 points below it. |
| `syslog --server <HOST> [--port <PORT>] [--transport udp\|tcp] [--facility <NAME>] [--level <LEVEL>]`, `syslog --off` | Send to a syslog server (RFC 5424), port 514 over UDP unless set otherwise. Info is sent with the severity *informational*, a warning with *warning* and an alert with *alert*, as from `paritas`. The facility is `user`, `daemon` (at first) or `local0` to `local7`. Not encrypted; over UDP nobody notices if one is lost. Settings not given are kept. |
| `trust <FILE>\|--off` | Trust a certificate authority of your own (its certificate, PEM), beside the public ones: for a mail server, ntfy or Gotify at home. `--off`: the public ones only. |
| `test` | Send a test to every destination and say how each went. A destination that gets it is sent what waits for it at once. |

The settings are kept in `/etc/paritas/notify.json` (`serve
--notify-file`), readable by root only, as they hold the mail password and
push tokens; `show` and the web page never show these. Email goes over TLS
(`starttls` or `tls`) checked against the public certificate authorities, and the one given with `trust`;
`none` sends in clear, for a mail relay on the local network only.

A destination that fails (the mail server down, no network) is tried
again by the server: after a minute, then 2, 5, 15 and 30 minutes, then
every hour, for a day. Meanwhile new notifications for it wait their turn
rather than each waiting for it to time out. Once it works again it gets
what it missed: the one notification, marked as sent late, or a single
summary listing them all ("3 notifications could not be sent earlier").
What waits is kept with the history, so a restart, or a command such as
`notify send` that ended without reaching it, loses nothing; `show` and
the web page show how many wait and when they are tried next, and a
`test` that gets through sends them at once.

A server that restarts does not tell again what it told before: the
state of the array last told of is kept (`notified-state.json` in the
state folder), and the first look after a start is compared with it. A
disk still missing, or protection still lost, is not notified again; what
changed meanwhile is. "The array started" is still told at each start.

### `paritas smart show <MEMBER> | test <MEMBER> [--long | --abort] | schedule --every <DAYS> | ack <MEMBER> [--undo]`

A member disk's SMART details, self-tests and health history. `MEMBER` is
as for `replace`: `disk2`, `P`, `parity Q`, ….

| Command | What it does |
| --- | --- |
| `show <MEMBER>` | Its health (as `paritas health`), its self-test state and log (the disk's own record of past tests, with the first bad sector if one failed), every SMART attribute the disk reports (as `smartctl -A`: for ATA disks the normalised value, worst and threshold besides the raw value, and which have failed), and its health history. |
| `test <MEMBER>` | Start a short self-test (a couple of minutes). |
| `schedule --every <DAYS>` | How often each disk of the array, and of the cache, runs an extended self-test by itself: from 7 to 365 days, 90 at first, `0` for never. Disks take turns, one at a time, and never while the array checks or rebuilds; a disk seen for the first time waits a week. A disk under test is not spun down, which would end the test. A notification tells how each went. Also on the web page, on Storage › Settings. Needs `paritas serve`. |
| `ack <MEMBER>` | Acknowledge the disk's warning counts as they are now (reallocated and pending sectors, link CRC errors): while they stay the same, they no longer warn, light the bell or the banner, and `show` lists them as acknowledged; one that grows warns and notifies again. Counts that mean failing (uncorrectable sectors, media errors) cannot be acknowledged. Kept by the disk's serial number in the state folder (`health-acks.json`), so they follow the disk. Needs `paritas serve`. |
| `ack <MEMBER> --undo` | Forget that: the counts warn again. |
| `test <MEMBER> --long` | Start an extended one, which reads the whole disk: hours on a large one. |
| `test <MEMBER> --abort` | Stop the test running. |

The disk keeps working during a test, a little slower; a spun-down disk is
woken for it. While `paritas serve` runs, it watches the test and notifies
its result. Disks without SMART, such as virtual disks or USB enclosures
that hide it, cannot run self-tests. Needs `smartctl` (`smartmontools`).

While the array runs, `paritas serve` reads the health of the disks outside
it too (the cache's, unassigned ones and the boot drive, where they report
it), every 30 minutes with the array's own and without waking any, and
notifies when one gets worse.

The health history is kept per disk, by model and serial number, in
`/var/lib/paritas/health/` (`serve --state-dir`): a reading is added when
its health or one of its counts changes, and otherwise once a day, with
the newest 2000 kept. It follows the disk if it moves to another slot.

### `paritas start [--force]`

Asks `paritas serve`, running with the array stopped, to start it, and
waits until it is served. The array is found on the disks as at the
server's start. Refused while a member is not found, naming it: put the
disk back, or pass `--force` to start without it, which marks it missing
(emulated from parity until it is back; see *Disks that come back* under
`status`).

Refused if more disks are unavailable than parity covers, unless
`--force` is given: the array then starts without them, serving the other
data disks and their files as usual, while the lost disks get no device
(`/dev/ublkb<slot>` is not made, so nothing mounts or writes there) and
their files cannot be read. Their shares show only the other disks'
files. Once the disks are back, stopping and starting brings them up to
date, usually without rebuilding anything. The start at the server's
launch never does this by itself; the web page offers it as *Start
without them…*. If starting fails, says why; the server stays up.

After a start held because disks were missing at boot (`serve
--if-disks-missing hold`), put them back and run `paritas start`; or run
`paritas start --force` to start without them, marking them missing, as
the hold message says.

| Option | Meaning |
| --- | --- |
| `--force` | Start even with members not found, or with more disks lost than parity covers. |

### `paritas format <DISK> [--filesystem xfs|btrfs|ext4] [--encrypt] [--erase] [--yes]`

Makes a filesystem on a data disk's array device (`disk2` is
`/dev/ublkb1`), labelled with the disk's name (`disk2`), and mounts it at
`/mnt/disk2` (or under `serve --mount-root`). Needs `paritas serve`
running. The default filesystem is XFS, as on Unraid; Btrfs and ext4 can be
chosen. XFS needs at least 300 MiB.

Only a device on which nothing is found (no filesystem or partition table,
as `blkid` sees it) can be formatted: one holding something must be erased
first (`paritas erase disk2`).
A device that is not empty, though nothing is recognised on it (there is
data in its first or last MiB), needs `--erase`: it may hold a filesystem
whose first blocks are damaged, which could still be repaired. `status`
says *data that is not known* then. It asks to type the disk's name to
confirm; `--yes` skips that, and is needed without a terminal. Nothing is discarded (TRIM): parity covers every block. A
missing disk's device can be formatted too, through parity. Linux only.

With `--encrypt` the disk is encrypted (see `paritas encryption`). All data disks of an array are, or none: a disk
formatted beside encrypted ones is encrypted without it, and beside one that is not, it is refused.

### `paritas encryption [setup [--stdin] | change-passphrase [--stdin] | renew-key [--stdin] | convert [--array <ARRAY>] [--keep-traces] [--yes] | go-on | end-convert | start-alone on|off [--stdin] | restore-header <DISK> [--stdin]]`

Encrypted data disks: LUKS2 with AES-256 (XTS), under the filesystem, so that parity is made of what is encrypted. Alone it shows whether the server has
a passphrase, whether it waits for it, each encrypted disk, and how far `convert` is. Linux only, and needs `paritas serve` running.

- `setup` chooses the passphrase (12 characters or more, not one that is easily guessed), shows the recovery key once, and has it typed in. Nothing is
  encrypted by it: disks are when they are formatted after it, or with `convert`.
- `change-passphrase` takes the one in use, or the recovery key, and a new one. The old one does not open the disks after it. (A backup of the settings from before, together with a
  disk, still opens with the old one.) No file is written anew. Cut short,
  by a power cut for example, the new passphrase counts once the boot drive has it, and a disk that was not reached gets it when it is opened next.
- `renew-key` makes another recovery key, for when the old one was lost or seen by others, and has it typed in. All encrypted disks have to be open.
- `convert` encrypts an array that has files, and `go-on` and `end-convert` belong to it: see below.
- `start-alone on` keeps a key on the boot drive (`config/paritas/encryption/start.key`) that opens the disks at each start, and `off` removes it. It is in no
  backup of the settings, but in a copy of the whole drive. Whoever has that drive and a disk can read the disk. After `off`, an older copy of the drive
  still opens them until the recovery key is renewed.
- `restore-header` puts the copy of its header, which the boot drive keeps (`config/paritas/encryption/disk2.luks`), back on a disk that does not open any more, as
  its first 3 MiB are damaged. It needs the passphrase, or the recovery key, and refuses where the disk can be opened as it is.

Passphrases are typed in, or read from standard input with `--stdin`, a line each: never given as an argument, which other programs can read.

In another Linux an encrypted data disk is opened with `cryptsetup open /dev/sdX2 mine` and mounted from `/dev/mapper/mine`. As with any data disk, parity
does not follow what is written there.

The cache and pools are encrypted with the same passphrase, by `--encrypt` where they are made (`paritas cache set`, `paritas pool create`), and disks that
join them later are, too. Beside an encrypted array a new cache always is, and a data disk is not encrypted while there is a cache that is not. In the
list they are called `cache`, `cache 2` and `Fast 1`, which `restore-header` takes as well.

**An array that has files** is encrypted by `convert`, one data disk after the other, while it is used: the files of a disk are moved to the others (as by `paritas
empty`), the disk is encrypted, overwritten, formatted with the filesystem it had, and used again. The emptiest one is first. From then on files go to the encrypted disks alone, where they
have the room and the share may use them. It asks to type `encrypt`; `--yes` skips that, and is needed without a terminal.

- `--keep-traces` does not overwrite what was on each disk. That is about twice as fast, but old files can still be found on the disks.
- It is refused without a passphrase, with a cache that is not encrypted, with a single data disk, and while a disk is being emptied.
- **Lost by it:** snapshots on these disks, and what the File Explorer could still undo. Nothing else is given up: a disk with any other file on it, also one in no share,
  is not encrypted.
- It waits while a disk is missing, a rebuild runs, a filesystem is checked or the passphrase has to be given, and goes on after a restart or a power cut where it was.
- Where it cannot go on (files in use, no room, Docker's data or the machines' disks on that disk), it stops, and that is told. `go-on` has it try again.
- `end-convert` ends it while files are moved. The disks that are encrypted stay so, and a later `convert` does the rest. Refused while a disk is being encrypted.
- `paritas empty` and `paritas share gather` are refused meanwhile.

On the page it is *Storage › Encryption*, *An Array That Has Files*.

### `paritas unlock [--stdin]`

Opens the encrypted disks with the passphrase, or the recovery key. After each start of the array, shares, Docker and virtual machines wait for it; the
web page, the array's health, checks and rebuilds do not. The passphrase is kept in memory until the array stops. If the server waits for nothing, it
lets disks be formatted encrypted.

### `paritas erase <DISK> [--confirm <NAME>]`

Erases a disk. **Everything on it is lost.** `DISK` is one of two things:

- **A disk that is not in the array** (`/dev/sdx`, or any other name of it): it is blank after that,
  and can be added to the array, become the cache, or be used for anything else.
- **A data disk's filesystem** (`disk2`), to format it anew, with another filesystem for example. The
  disk leaves the shares and is unmounted, its filesystem is erased through the array, so that
  parity goes with it, and it is as a disk just added: `paritas format` makes a new one. All files on
  it are lost, in every share, and parity does not bring them back: `paritas empty` moves them to the other
  disks first.

It says what is lost and asks to type the disk's name; `--confirm` gives that name instead, for
scripts. If another disk has the name by the time it is typed, as one was pulled out and another put in,
that is refused. So are: a disk of the array, also one that dropped out of it (`paritas replace` and
`paritas remove` are the ways for those), the cache's disks (`paritas cache remove` first), the boot stick
(also while it is not mounted), a disk that is mounted, held by something else or cannot be read, a missing data disk, and
one that Docker or the virtual machines are kept on. So is every disk that says it belongs to an array while
the array of this server cannot be told.

It takes a moment, as only the places are zeroed by which partition tables, filesystems, RAID and LVM
are known: the start and end of the disk and of each partition, and Btrfs's copies in between. **The
contents of old files are still on the disk** for who looks with tools for that: overwrite all of a
disk before giving it away (`shred -n 1 /dev/sdx`). Needs `paritas serve`; a disk that is not in the
array can be erased while the array is stopped, too. Linux only.

The web page has it on *Storage › Unassigned Disks* and, for a filesystem, on the disk's own page, both as
*Erase…*.

### `paritas fsck <DISK> [--repair [--drop-log]]`

Checks the filesystem of a data disk, such as `disk2`, and waits for it, showing
the last lines the filesystem's own tool said (`xfs_repair`, `e2fsck`, `btrfs
check`). Nothing is changed without `--repair`, but for what the filesystem's own
log still holds, which is put in effect first by mounting it, as at every mount.
Needs `paritas serve`.

The disk is unmounted meanwhile, and mounted again after it: its files are not
in the shares, which go on with the other disks. Refused while something on the
disk is in use, or Docker or a machine keeps its data there, and while the disk is
missing with nothing to stand in for it. It works on the
array's device, so what a repair writes is in parity too. It may use half of the
memory that is free.

| Option | Meaning |
| --- | --- |
| `--repair` | Repair what is damaged. What cannot be kept is removed, or moved to `lost+found` at the top of the disk. Not for Btrfs, whose developers advise against it: copy its files and format it. |
| `--drop-log` | For XFS, when a repair says that its log cannot be put in effect: repair it without. The last files written before it failed may be lost or incomplete. |

A notification tells how it ended. The web page has it on each disk's page,
under *Filesystem*, with *Repair* when something is wrong. Stopping the array cuts a
check short, and waits for a repair.

### `paritas share list | size [NAMES]... | set <NAME> [OPTIONS] | rename <NAME> <TO> | bin <NAME> [--restore <PATH>... | --empty] | snapshots <NAME> [--take [<LABEL>] | --remove <NUMBER>] | gather <NAME> | doubles [--clean] | remove <NAME> [--delete-files]`

User shares, as on Unraid: a share named `media` is the folder `media` at
the top of each data disk's filesystem (`/mnt/disk1/media`,
`/mnt/disk2/media`, …), seen as one folder at `/mnt/user/media`. Each file
lives whole on one disk, so losing more disks than parity covers loses
only the files on those disks. Write to the shares, or to the disks
directly; never to the member disks underneath. Needs `paritas serve`
running, with the disks mounted. Linux only; uses mergerfs.

A folder made at the top of a disk (by hand, or copied there) is a share
too, with the default settings, until it is given settings with `set`.
`/mnt/user` itself only holds the shares: it is a small in-memory
filesystem, so a file written there by mistake does not fill the system
disk (and is lost at stop).

- **`rename`** gives a share another name: its folder on the cache and each disk,
  and its settings. It is not shared for a moment, so whoever uses it is cut off, and
  opens it by its new name. Refused while a file of it is in use on the server, or a disk is not mounted. Docker
  projects and machines that name `/mnt/user/<name>` have to be changed by hand.
- **`bin`** is for a share's recycle bin (see `--recycle`), the folder `.recycle`
  at its top: `--restore .recycle/films/a.mkv` puts a file or folder back where it was
  deleted, unless something has its name there again; `--empty` deletes all of it for
  good.
- **`snapshots`** lists how the share was at earlier times (see `--snapshots`),
  newest first, with the folder where each is: `/mnt/snapshots/<name>/@GMT-…`, in UTC,
  read-only. `--take "Before the move"` takes one now and waits for it; it stays
  until it is removed. `--remove 3` removes the third of the list, at once; its
  files are deleted afterwards, in the background. To get something back, copy it:
  `cp -a "/mnt/snapshots/docs/@GMT-2026.12.24-22.21.11/letters" /mnt/user/docs/`.
- **`size`** counts what the shares named hold, or every share: their files
  and the room these take, in all and on each disk, and waits for it. Every
  folder is looked at, one disk after another, giving way to other use of the
  disks: from seconds to many minutes, and it spins disks up. The web page
  then shows it with its time (**Shares › Count sizes** does the same); it is
  kept until the array stops.
- **`list`** shows each share: where it is mounted and the space free on
  the disks it may use, its settings, and the disks holding its folder.
- **`set <NAME>`** creates a share, or changes the settings given, keeping
  the others. Changes apply at once, without unmounting. The name may
  have letters, digits, spaces, `.`, `-` and `_` (up to 64 characters, not
  starting with `.`; `user` and `lost+found` are taken).
- **`remove <NAME>`** removes a share whose folders hold nothing: its folder
  on each disk, its mount, its settings and its snapshots. One with files is refused,
  unless `--delete-files`: then its folder on every disk is deleted with
  everything in it, which cannot be undone (parity protects against a
  failed disk, not against deleting).

| Option of `set` | Meaning |
| --- | --- |
| `--allocation most-free` (default) | Each new file or folder goes to the disk with the most free space. |
| `--allocation fill-up` | To the first disk, in disk order, with more than `--min-free` free: fills one disk before using the next. |
| `--allocation least-used` | To any disk, the likelier the more free space it has: disks fill evenly, in proportion to their sizes. (Unraid's "high-water" has no equivalent yet.) |
| `--keep-together yes\|no` | Put a new file or folder only on a disk that already holds its parent folder, so that a folder's contents stay on one disk (Unraid's split level, at every level). Default no. |
| `--min-free <SIZE>` | Do not choose a disk with less than this free for new files, such as `20G`; set it above the largest file you write. Default 0. A write that runs out of space on its disk is moved to another. |
| `--disks <LIST>` | The disks new files may go to, such as `1,2,4` or `disk1,disk3`; `all` (the default) includes disks added later. Files already on other disks are still seen in the share. |
| `--array <ARRAY>` | The array it belongs to, by name or UUID, where there are several (see `paritas array`). New files go to the disks of that one only, and `--disks` can name no others. The first array without it. Files that are on the disks already are not moved. |
| `--pool <POOL>\|none` | The pool it belongs to instead of an array (see `paritas pool`); `none`: back to the array. It uses neither `--disks` nor the cache then. Files that are there already stay where they are until `paritas share gather`. |
| `--cache no\|yes\|only\|prefer` | What it does with the cache (see `paritas cache`). **no** (the default): new files go to the data disks. **yes**: to the cache first, while it has more than its minimum free, then to the data disks as without it; the mover moves them to the array. **only**: to the cache, and kept there (not protected by parity; a write fails once the cache is full). **prefer**: to the cache, kept there, and the mover brings the share's files on the data disks over while the cache has room. Files already on the cache are seen in the share whatever this is. |
| `--smb off\|public\|secure\|private` | Share it over SMB (Windows, macOS and Linux file sharing). **public**: anyone on the network reads and writes, without signing in. **secure**: anyone reads; the `--smb-write` users write. **private**: only the `--smb-read` users read and the `--smb-write` users read and write. Default off. |
| `--smb-hidden yes\|no` | Leave it out of the list of shares clients browse (it can still be opened by name). |
| `--smb-read <USERS>` | The users who may read it, such as `alice,bob` (private shares); `""` for none. Users come from `paritas user`. |
| `--smb-write <USERS>` | The users who may write to it (secure and private shares); `""` for none. |
| `--recycle <DAYS>\|off` | Keep what is deleted over SMB in the share's recycle bin for this many days, at most 365. Samba moves it there, in the folders it was in. It goes on taking room. Not kept: what is overwritten, what is deleted over NFS or by programs on the server, and temporary files (`*.tmp`, `~$*`, `.DS_Store`, …). Cleared once a day; a disk that is spun down is woken for it once a week at most. While it is on, a file renamed into another folder stays on its disk, even if folders are kept together. |
| `--snapshots <KINDS>\|off` | Keep the share as it was at earlier times: so many of the last hours, days, weeks and months, such as `hourly=24,daily=7,weekly=4,monthly=12`, or some of these; at most 200 of each. The newest of each hour, day, week or month is kept, by the server's own time zone; one can count for several. None is taken while nothing in the share changed, and the disks are not asked for that. `off` takes no more, and keeps those there are. See below. |
| `--time-machine <GIB>\|on\|off` | Offer it to Macs for their Time Machine backups, with this much room at most (`on`: all there is). For a secure or private share with a user who may write, and no recycle bin: Time Machine deletes its old backups to make room. Samba's `fruit` module is used for this share, and avahi announces it. |
| `--nfs <HOSTS>` | Share it over NFS with these clients, such as `192.168.1.0/24`, `pc.lan` or `*`, comma or space separated; `off` to stop. Every client's files are made as `nobody` in the `users` group. |
| `--nfs-read-only yes\|no` | NFS clients only read. |

The settings are kept in `/etc/paritas/shares.json` (`serve --shares-file`).

**Snapshots.** A snapshot is made of the share's folder on each disk and on the
cache, as copies that share their data with the files (reflinks), in `.snapshots`
at the top of the same disk: it takes room only for what is changed or deleted
afterwards. A file that did not change since the one before is the same file in
both. This needs XFS (the default) or Btrfs; on ext4 it is refused, with the reason.
`/mnt/snapshots/<name>` shows those of all disks as one, read-only. Over SMB they are
*Previous Versions* in Windows (Samba's `shadow_copy2`); NFS clients do not see them.

- Each file is whole, and of one moment; two files are of slightly different
  moments. One that is being written to is as after a power cut.
- They do not make room by themselves: what is deleted frees none until the last
  snapshot that has it goes, and a disk filling up is told of as ever. Ransomware
  fills disks as well, and would have them deleted otherwise.
- When a file is moved to another disk, by the cache's mover or as a disk is
  emptied, the snapshots that have it as it is get it there, and give up its
  room on the first. Its earlier versions stay: on the cache until their time is
  past, on an emptied disk until that is taken out, and then they are gone.
- None is taken while a disk that may have files of the shares is not mounted, or is
  being checked: they would be missing. That is told of once.
- A folder in more than 256 others is left out.

**Network sharing.** While the shares are mounted, `serve` writes their SMB
definitions to `/etc/samba/paritas-shares.conf` and their NFS exports to
`/etc/exports.d/paritas.exports`, and has Samba and the NFS server reload
them; at stop it empties both first. Install them and have Samba read the
file once:

    apt install samba nfs-kernel-server
    # in the [global] section of /etc/samba/smb.conf:
    include = /etc/samba/paritas-shares.conf

`share list` (and the web page) warns about a share set to be shared while
either is missing. Files made over SMB belong to the user who made them
and the `users` group, and are writable by the group (`0664`, folders
`2775`), so users who may write to a share can change each other's files
there; share folders made by Paritas are owned by root and the `users`
group, writable by it.

#### `paritas share gather <NAME>`

Brings a share's files into the array it belongs to, after `paritas share set <NAME> --array <ARRAY>` gave it another one. New files go
there from then on; those it has already stay where they are, and in the share, until this.

It shows how many files would be moved, and to which disks. `paritas empty start` does it, in the background; `paritas empty show` says how far
it is, and `paritas empty stop` ends it. The share can be used meanwhile. Each copy is read back and compared before the file it was made from is
deleted, a file in use is tried again later, and it goes on after a restart. One share is moved, or one disk emptied, at a time.

#### `paritas share doubles [--clean]`

Looks for files of the shares that are on more than one data disk. A power cut while the mover ran, or while a disk was emptied, could leave
some with versions before 0.9.13. The share shows the one on the first of the disks, and what is changed goes there: the other one takes room, and
may be out of date.

`--clean` removes the second one where both are the same to the last byte, with the same owner, mode, time and extended attributes. Different ones are
only listed, with which of them is in the share: look at both under `/mnt/disk<N>`, and delete the one that is not wanted. Every folder is
looked at, which spins the disks up.

The server looks once by itself, some minutes after its first start with 0.9.13, and sends a notification if there are any. It never removes one unasked.

### `paritas cache show | set <DISK> [--filesystem xfs|btrfs|ext4] [--erase] [--mirror <DISK>] [--encrypt] | mirror <DISK> [--instead <DISK>] [--erase] | remove [--force] | settings [--min-free <SIZE>] [--mover-at <HH:MM|off>] | mover start|stop`

The cache: a fast disk outside the array, such as an SSD, that shares
write to first (Unraid's cache pool, with one disk or two). New files of shares
set to use it (`paritas share set NAME --cache yes`) are written to it at
the disk's own speed, without spinning up the array or writing parity;
the **mover** then moves them to the array, by default every night at
03:40. Until then they are on the cache alone: **not protected by parity**,
and lost if the cache disk fails. The shares show the cache's files and
the data disks' as one, so a file is in the same place in the share
wherever it is. Needs `paritas serve` with the array started; the cache
is mounted with the disks, on `/mnt/cache` (the share `media`'s files on
it in `/mnt/cache/media`), and unmounted at stop.

- **`show`** prints the cache's disk and filesystem, its space and the
  minimum kept free, the bytes waiting for the mover, its health, the
  mover's schedule and last run (with the files it left where they were,
  and why), and the shares using it. `paritas status` shows the same,
  without the shares.
- **`set <DISK>`** makes the cache on an unassigned disk: a new GPT
  partition table with one partition (`paritas-cache`) filling it,
  formatted with `--filesystem` (XFS by default), found again by its
  filesystem's UUID wherever the disk is attached. A disk that is not
  blank is refused unless `--erase`; a disk of the array, or one in use,
  always is. One cache only. With **`--mirror <DISK>`** it is on two disks that
  mirror each other, as large as the smaller: Btrfs, with every file and
  everything about it on both (RAID 1).
- **`mirror <DISK>`** mirrors a Btrfs cache that is on one disk; or fills
  another disk in place of one that is gone; or, with `--instead <DISK>`, in
  place of one of the two that are there. The disk is erased, and has to be as
  large as the cache's partition. The cache is used meanwhile; `show` follows it.
- **`remove`** stops using it: the shares no longer see its files, and it
  is unmounted; its files stay on its disk. Refused while Docker keeps its data
  there, while the mover runs,
  and while it holds files of shares (in their folders): set those shares
  to `--cache yes` and run the mover first, or pass `--force`, and their
  files on it are no longer seen.
- **`settings`** changes `--min-free` (such as `20G`: below it, new files
  of shares using the cache go to the data disks, and the mover brings no
  more over; by default 2 GiB, or a tenth of a cache under 20 GiB) and
  `--mover-at` (the local time the mover runs each day, or `off`: only
  when asked).
- **`mover start`** runs the mover now, in the background; **`mover stop`**
  stops it after the file it is moving.

**A mirrored cache with a disk missing** goes on, on the other, and that is
told. Which one missed what was written since is kept with the settings before
the cache is used without it, as the disk itself does not know: it would mount,
with its older files. It is therefore never used alone (`show` says so). Once it
is back, it is erased and filled again from the other, also while the array
runs. If the two were used apart in some way that Paritas does not know of,
neither is touched: `show` names the one with the older files, to be taken out.

**TRIM**: once a week a cache whose disk takes it is told which of its space is
unused (`fstrim`), which keeps an SSD fast; `show` says when. Array disks are
not told: parity covers their unused space too.

**The mover**, for each share using the cache, by its `--cache`:

- **yes**: moves the share's files from the cache to the data disks,
  choosing a disk for each as the share's settings say (allocation, keep
  together, minimum free, the disks it may use; a file that fits nowhere
  stays). Then the folders it emptied on the cache are removed (the
  share's own folder stays), and empty folders are made on the array.
- **prefer**: brings the share's files on the data disks over to the
  cache, while the cache keeps its minimum free.
- **no** and **only**: leaves them where they are (files of a share set to
  `no` that are on the cache are moved to the array too, as for `yes`).

Each file is copied into a hidden folder, `.paritas-mover`, at the top of
the disk it goes to (outside the shares, and removed at the start and end
of each run, so a copy cut short by a power cut is not left anywhere seen), synced, given
its owner, mode, times and extended attributes, renamed into place (never
over a file already there: that one is left, and listed), and only then
removed from where it was. A file open for writing anywhere (found with
a kernel lease, which also stops a copy that someone opens meanwhile) is
left for the next run, and listed. Hard links stay one file; symbolic
links are moved as links; other special files are left. Writes to the
data disks go through the array, so parity follows. A stop waits up to
30 seconds for the file being moved, then says the mover is busy.

The web page's **Storage › Array › Cache** does the same: it makes the cache from
the unassigned disks (with a confirmation to erase one that is not blank),
shows its space, what waits for the mover and the mover's runs, has *Move
now* and *Stop*, the settings, and *Stop using it…*. A share's settings
have **Cache** once there is one.

### `paritas empty plan <DISK> [--to <DISK>]... [--order most-free|fill-up|least-used] | start | show | stop`

Empties a data disk: moves every share's files from it to the array's other
data disks, to take the disk out of use or use it for something else. The
same is on the web page, on the disk's own page (Storage › Array › the
disk › Empty This Disk). Needs `paritas serve`; one disk at a time.

| Command | What it does |
|---|---|
| `plan <DISK>` | Counts the files, and shows what would go where: files, size and destination for each share. Moves nothing. `--to` names the disks the files may go to (repeat it for more; any other data disk without it), and `--order` how one is chosen for each file (without it, as its share places new files). Ends with an error, naming what is in the way, if the disk cannot be emptied. |
| `start` | Does what was planned, in the background. When files were left, tries them again. |
| `show` | The plan, or how far it is: files and bytes moved, the file being moved, or what it waits for. |
| `stop` | Stops, or drops the plan, or uses an emptied disk again: it takes new files as before. Files already moved stay where they are. |

What is in the way, and has to be put right first:

- The files do not fit on the other disks: the plan says how much more room
  is needed. Each share's own minimum is kept free, and at least 1% of each
  disk.
- A share with files on the disk may use none of the others (`paritas share
  set <NAME> --disks`).
- Docker or the virtual machines keep their data there: move it with
  `paritas docker enable --on` or `paritas vm enable --on`.

How the files are moved:

- One at a time. Each copy is flushed, read back from its disk and compared
  with the original, and only then is the original deleted. Parity protects
  both disks throughout. Owners, modes, times, attributes, links and holes
  (a virtual machine's disk that is mostly empty) are kept.
- From the start on, the disk gets no new files; the shares are used as
  usual meanwhile. A file in use is not moved: it is tried again after 20
  seconds, 2 minutes and 15 minutes, then listed as left.
- It waits while a rebuild or the cache's mover runs, and goes on by itself
  after a restart. A notification tells when it is done, or what was left.
- The disk may be a missing one, its files made from parity: with no disk to
  replace it, that brings them back to safety. Files are never moved *to* a
  missing disk.
- What lies outside the shares is not moved; the plan names it.

An emptied disk stays in the array, without new files, until `stop`, or
until it is taken out with `paritas remove`.

### `paritas remove <DISK> [--with-files] [--yes]`

Takes a data disk out of the array, while the array is served. Also on the
web page, on the page of a disk that was emptied or has no filesystem
(*Take It Out of the Array…*). It asks for the disk's name first; `--yes`
does not ask.

- The disk has to be emptied first (`paritas empty`), or have no filesystem.
  With `--with-files` it need not be: the files on it leave the shares with
  it, and stay on it. Those of a missing disk are lost then, as only parity
  still had them.
- It leaves the shares and is unmounted; if something still uses it, that is
  said, and nothing changes. Then parity is changed to do without it, in
  the background, which takes about as long as a parity check. The other
  disks stay protected and in use. It goes on after a restart.
- **Leave the disk plugged in until a notification says that it was taken
  out.** It is an ordinary disk then, with what it held as its only
  partition. (Should it fail or be pulled out before, the rest of the work
  is done without it.)
- A missing disk can be taken out too: with no disk to replace it, the
  array is whole again without it. Where there is no parity disk, its files
  are on it alone and stay there, so it needs neither to be emptied nor
  `--with-files`. Plugged in again it counts as a disk that was replaced:
  its files (on its second partition, an ordinary filesystem) can be read on
  another Linux computer.
- Every other disk has to be in use: rebuilds and other changes end first,
  and other missing disks are replaced first. The last data disk stays.
- Its number is free for the next disk added. Shares set to use certain
  disks no longer name it.

`paritas serve` has to run; parity disks cannot be taken out.

### `paritas user list | add <NAME> [--stdin] | password <NAME> [--stdin] | remove <NAME> | shares [--in <SHARE> | --off] | web [<NAME> --role <ROLE> | <NAME> --off]`

The users who may use the shares over SMB. Each is a system account
without a home folder or login shell (they cannot log in to the server),
in the `users` group, marked `Paritas user` in its comment field, with a
Samba password. Only accounts so marked are listed, changed or removed.
Linux only; needs Samba installed. Goes through `paritas serve` if it is
running, and otherwise changes the system directly.

- **`list`** shows the users.
- **`add <NAME>`** adds one, asking for the password twice (or reading one
  line from standard input with `--stdin`). The name is a lower-case letter,
  then up to 31 lower-case letters, digits, `_` or `-`, and must not already
  be an account on the system.
- **`password <NAME>`** changes their password the same way.
- **`remove <NAME>`** removes the account and its Samba password, and takes
  them off every share's lists (their files stay, owned by their old user
  number).
- **`shares`** shows whether each user gets an SMB share of their own;
  **`--in <SHARE>`** turns that on: each user gets a folder of their own in
  that share (`<share>/<user>`, made as needed, only theirs: mode 700),
  shared over SMB under their name, seen and opened by them only;
  **`--off`** turns it off (the folders and their files stay). Off at
  first: users see only the shares they are given. Also on the web page's
  **Users**.
- **`web`** shows who may log in to the web page with a name of their own.
  **`web <NAME> --role <ROLE>`** lets a user do so, as `administrator`
  (everything, as with the web password), `viewer` (sees how the server is and
  changes nothing: no Console, no logs, no files, nothing with passwords or keys
  in it) or `user` (the files of the shares they may use over SMB, with the same
  rights, and nothing else). Their password there is another than the one for
  SMB; it is asked for if they have none yet, or with `--new-password` or
  `--stdin`, and a new one ends their two-step login. **`web <NAME> --off`**
  takes the login away, at once. `remove` does too. The logins are kept in
  `web-users.json` beside the web password's file (`--password-file`).

### `paritas docker show | enable [--on auto|cache|usb|<DISK>|pool:<POOL>] | disable | updates [--on | --off] | images | registry list | set <ADDRESS> [OPTIONS] | remove <ADDRESS> | prune [--all] [--yes]`

Docker, on the Paritas OS (elsewhere, use the system's own Docker: these
commands then say so). Docker runs while the array is started. Its
images, containers and volumes are kept on one data disk, in
`.paritas/docker` at its top (Docker's overlay filesystem cannot sit on
a share, which is mergerfs), protected by parity like the rest; or on the cache; or on the
boot stick, in an image of its own. `paritas
serve` starts the engine once the disks are mounted, with the projects
that start with Docker (`docker compose up -d`), and stops it, with its
containers, before unmounting them; a stop refused for another reason
starts it again. Its unit is not started at boot. Its logs are kept by
size (Docker's `local` log driver). `show` also says what each running container
of a project takes of the processor (of all its cores together) and the memory. Needs `paritas serve`.

- **`show`** prints whether it is on, its disk, the engine's state and
  version, and each project's containers.
- **`enable [--on <WHERE>]`** turns it on (`--disk` is the same),
  started at once if the array is, its data:
  - **`auto`** (the default): on the data disk with the most free space
    when Docker first starts, kept while that disk is mounted; if it is
    not, another is chosen the same way, and Docker starts afresh there.
  - **`cache`**: on the cache, the fastest place, as no parity is written for it: so
    only a cache on two disks survives losing one. In `/mnt/cache/.paritas/docker`, with the
    projects' folders in the share `appdata`, whose new files stay on the cache too while
    Docker's data is there, whatever the share is set to: the mover leaves them alone.
  - **`pool:<POOL>`**: in a pool (see `paritas pool`), fast and on two or three disks at once, in
    `/mnt/pools/<POOL>/.paritas/docker`. The share `appdata` belongs to the pool meanwhile, whatever it is set to.
    While the pool is not in use Docker does not start, and nowhere else; it does by itself once the pool is back.
  - **`usb`**: on the boot stick, in a filesystem image of its own
    (`docker.img` at the stick's top, ext4, mounted on
    `/run/paritas/docker`; the stick's FAT cannot hold Docker's data):
    made at the first start as large as FAT allows a file (just under
    4 GiB). A stick of 16 GB or more leaves room for it; it is refused if it would leave under 1 GiB
    free for updates, such as on a stick written from the image file,
    whose partition is only the image's size. It is outside the array:
    not protected by parity, lost
    with the stick, and not in the stick's backups. Images and containers
    write often, which wears a USB stick out. Relative paths of projects
    are in the image too (`/run/paritas/docker/appdata/<name>`).
  - **a data disk**, such as `disk2`.

  Moving Docker's data starts afresh at the new place: images are
  downloaded again, and volumes stay where they were. If Docker cannot
  start at the new place (a stick too small, a disk not mounted), it is
  started again where it was, and the setting is not changed. Also on the web
  page, as **Data on**: *Auto*, *Cache*, *Boot USB* or a disk.
- **`disable`** stops it and its containers, and no longer starts it.
- **`updates`** asks the images' registries (Docker Hub and the like) which
  containers have a newer image, and lists them. Paritas does so by itself
  once a day, and tells of each newer image once; `--off` stops that, `--on`
  starts it again. Nothing is downloaded or changed: `paritas compose update`
  does that. What is compared is what the image's tag names now: `10` or
  `latest` move on, but a new version under another tag is not told of, nor
  are images made here or named by their digest. A registry that asks for a
  login is looked up if its login is known (`registry`).
- **`registry list | set <ADDRESS> | remove <ADDRESS>`**: registries of your own, or that want a login. An image comes from
  one if its name begins with the address (`registry.example.com/app:1`). `set` adds one or changes it, keeping what is
  not given: `--user <NAME>` (the password or access token is asked for, or read from standard input with
  `--stdin`; `''` for no login), `--ca <FILE|none>` (the certificate of the authority that signed the registry's own),
  `--insecure` (without HTTPS, or without checking the certificate: only in a network you trust) and
  `--mirror` (asked for Docker Hub's images first). The address `docker.io` is Docker Hub. While Docker runs, the login
  is tried, and nothing is changed if it does not work; no container is stopped. They are kept with Docker's
  settings on the stick, passwords too, and in its backups; the passwords are not shown again. Also under
  **Docker › Docker Settings › Registries**.
- **`images`** lists the images: the size of each, the containers using it,
  or what it takes alone if none does, and what they take together.
- **`prune`** removes the images that lost their name to a newer one, which
  updates by hand leave (Paritas removes those its own updates replace).
  With **`--all`**, every image no container uses, after asking (`--yes`
  does not ask): a stack that is stopped downloads its images again when it
  is started.

Also on the web page's **Docker › Docker Settings**.

### `paritas compose list | show <NAME> | env <NAME> | set <NAME> <FILE> [--env <FILE>] [--manual | --autostart] | up | down | restart | pull | update | logs <NAME> [--lines <N>] | remove <NAME>`

Docker Compose projects. A project is a Compose file, kept with the
settings on the USB stick (`/etc/paritas/compose/<name>/compose.yaml`),
so it is in the settings' backups and survives the loss of a disk; what
its containers keep goes on the array. Relative paths in it (`./config`)
are taken from the project's folder in the `appdata` share, on Docker's
disk (`/mnt/disk2/appdata/<name>`); absolute ones such as
`/mnt/user/media` reach the shares. Names are up to 40 lowercase letters,
digits, `-` and `_`. Needs `paritas serve`.

A project that names a share there is none of (`/mnt/user/projects`) is not started, and
says so: Docker would make the folder in memory, where what the project writes is lost at the
next start. On the web page the share can be made at once.

- **`list`** shows each project, how many of its containers run (or how far the download of
  its images is), and
  each container's service, image, status and published ports.
- **`show <NAME>`** prints its Compose file, and **`env <NAME>`** its
  variables, passwords and all.
- **`set <NAME> <FILE>`** adds a project or replaces its Compose file
  (`-` reads standard input), once `docker compose config` accepts it;
  if Docker runs and the project starts with Docker, it is brought up at
  once. A new project starts with Docker; **`--manual`** makes it start
  only by hand, **`--autostart`** again with Docker. **`--env <FILE>`** gives
  its variables: `NAME=value` lines, used where the Compose file says
  `${NAME}`, so that passwords need not be in it. They are kept beside it
  (`.env`, readable by root only), stay as they are if `--env` is not given,
  and go with an empty file. A `.env` in the project's folder in `appdata` is
  read too, before it. (Compose's own `env_file: .env` means the one in that
  folder.)
- **`up`**, **`down`**, **`restart`**, **`pull`**, **`update <NAME>`**:
  `docker compose up -d` (create and start its containers), `down` (stop
  and remove its containers and networks; volumes are kept), `restart`,
  `pull` (download its images' newer versions), or `pull` then `up -d`
  (recreating the containers whose image changed), after which the images
  it replaced, which have no name any more, are removed. Each runs in the
  background, one at a time for a project: `list` shows it under way, and
  why it failed, which is also notified.
- **`logs <NAME> [--lines <N>]`** prints its containers' logs, the last
  `N` lines of each (200), with times.
- **`remove <NAME>`** takes it down and deletes its Compose file; its
  volumes, and its folder in `appdata`, are kept.

On the web page, Docker's pages follow Portainer's (logged in):

- **Docker › Overview**: how many stacks, containers (running, stopped,
  paused, healthy or not), networks and volumes (and how many are
  unused) there are, each leading to its page, and the engine's state.
- **Docker › Templates**: apps to deploy (Jellyfin, Nextcloud,
  Vaultwarden, Home Assistant, databases and more), filtered by words or
  category. Deploying one asks for the stack's name and the template's
  fields (ports, folders such as a share under `/mnt/user`, passwords
  made up in the browser), shows the Compose file they make, which can be
  changed before deploying, and adds it as a stack, as
  `paritas compose set` does.
- **Docker › Stacks**: the projects above (a stack is Portainer's word
  for one), with their state, containers and published ports, and
  **Add Stack…** (a Compose file pasted). Each leads to its own page
  (**Docker › Stacks › media**): its containers, *Start*, *Restart*,
  *Update*, *Stop*, its logs, *Edit…* (its Compose file, and its variables,
  which are fetched only when that part is opened) and *Remove…*. One whose
  images have newer ones says so.
- **Docker › Containers**: every container, of a stack or not, with its
  state, what it takes of the processor (of all the server's cores together) and
  of the memory (as `docker stats` counts it), stack, image, creation time and published
  ports (linked to the server's address), filtered by words. What each takes is read from the
  kernel (its control group) while the page is open; one that is stopped shows a dash. Ticked ones can be started,
  stopped, killed, restarted, paused, resumed or removed (stopped first;
  their volumes are kept; a stack's container comes back with its
  stack). Each leads to its own page (**Docker › Containers ›
  media-jellyfin-1**): its status (image, times, exit code, health,
  restart policy, command), ports, networks with its addresses, volumes
  and folders, environment and labels, the same buttons, and its log
  (the last 100 to 5000 lines, refreshed by hand or followed).
- **Docker › Networks**: every network with its stack, driver, subnet,
  gateway and the containers on it. **Add Network…** makes a bridge
  network (its subnet chosen by Docker unless given), or a macvlan or
  ipvlan one on a network interface of the server, which puts
  containers on the local network, or on a VLAN of it, with their own
  addresses (its subnet needed; an address range for the containers, and a
  gateway, optional);
  any can be internal (no traffic outside it). Ticked ones are removed if
  no container is on them; Docker's own (`bridge`, `host`, `none`) stay.
- **Docker › Images**: every image with its names, the containers using
  it (or *Unused*), its size, what it takes alone (images share parts, so
  this is what removing it gives back) and when it was made; *Unused only*
  lists the others. Ticked ones are removed. **Clean Up…** removes those
  updates left behind, or every one no container uses, as `paritas docker
  prune` does.
- **A container's console** (*Console* on a running container's page):
  a shell in it (`bash` if it has it, or `sh`), as its own user or *As
  root*, on the terminal the Console page has. It goes on while other
  pages are visited, and ends, with what runs in it, when it is closed or
  the login ends. A container without a shell says so.
- **Docker › Volumes**: every volume with its stack, the containers using
  it (or *Unused*), where its files are and when it was made; *Unused
  only* lists the others. **Add Volume…** makes one (local driver);
  ticked ones are removed, with their files, if no container uses them,
  even a stopped one.

### `paritas vm list | enable [--on <WHERE>] | disable | create <NAME> [HARDWARE] | set <NAME> [HARDWARE] | start | shutdown | force-off | reset | pause | resume <NAME> | tools <NAME> [--eject] | remove <NAME> [--delete-disk] | usb | pci`

Virtual machines, on the Paritas OS. As with Docker, they run only while
the array is started. A machine's settings are kept on the stick
(`config/paritas/vms/<name>.json`), so they are in its backups; its disk
is a file on one data disk (`vms/<name>/disk.qcow2`), protected by parity
like the rest, which takes space as it is filled. `list` also says what each that is on
takes of the server's processor (of all its cores together) and memory, as the web page does.

- **`enable [--on auto | disk2 | pool:<POOL>]`** lets them run, with their disks on the
  data disk with the most free space (chosen once, then kept), the one
  given, or in a pool, which is the fastest (the share `vms` belongs to it then); it cannot be changed while there are machines with disks.
  **`disable`** shuts them down.
- **`create <NAME>`** makes one, and **`set <NAME>`** changes one that is
  off. The hardware: `--os linux | windows` (Windows gets a SATA disk and
  an Intel network card, which it has drivers for), `--cpus` (2),
  `--memory` in MiB (2048), `--disk` in GiB (32; it can be made larger
  later, never smaller; 0 for none), `--image` (with `create`: copy its disk
  from this image in a share, `.qcow2`, `.vmdk`, `.vdi`, `.vhdx`, `.vhd`, `.img`
  or `.raw`, which stays as it is; the disk is at least as large as the
  image's, and one that needs further files is refused; `--image template:haos` downloads the newest image
  of Home Assistant OS instead, from its maker's releases, checks its SHA-256, and starts the machine if it has
  `--autostart`), `--iso` (a disc image
  in a share, by full path; `none` takes it out), `--bios` (rather than UEFI), `--secure`
  (Secure Boot and a TPM 2.0, both of which Windows 11 asks for; its TPM is
  kept with its disk, and `--secure false` takes both away),
  `--network`, `--usb`, `--pci` (below) and `--autostart` (start it with
  the array).
  The disk is tried first, then the CD: a new machine starts its installer.
- **`--network <CARD>`** is a network card; repeat it for more, up to 8
  (those given replace the ones it had, each keeping the MAC address of the
  one in its place), or `none`. **`lan`** (the default) puts it on the
  local network through one of the server's interfaces, with an address of
  its own from the router; it and the server cannot reach each other that
  way. **`private`** puts it behind the server, which gives it an address
  (192.168.122.x, or another range if that one is in use) and a way to
  the internet, and whose shares it can use; other computers cannot reach
  it. After commas follow, for example `lan,interface=enp3s0,vlan=20`:

  | Part | Meaning |
  | --- | --- |
  | `interface=<NAME>` | For `lan`: the server's interface; the one with its way out if not given (`auto`). |
  | `vlan=<ID>` | For `lan`: the VLAN (802.1Q) it is on, which the machine itself sees untagged. The VLAN need not be among the server's own. |
  | `trunk` | For `lan`: every VLAN, tagged, besides the untagged traffic, for a machine that is a router. Not those the server itself is on through that interface: it takes these first. |
  | `model=virtio \| intel` | The card it sees: the fast one, for which Windows needs its guest tools, or an Intel gigabit one. By its system if not given. |
  | `mac=<ADDRESS>` | Its MAC address; made up if not given. |
- **`--usb <DEVICE>`** gives it a USB device of the server's, such as a
  Zigbee stick for Home Assistant; repeat it for more, up to 8. `DEVICE` is
  what **`paritas vm usb`** lists: its `vendor:product`, its serial number,
  or the port it is in. Those given replace the ones it had; `none` takes
  them away. The machine has it while it runs, and the server's own driver
  has it back afterwards. It is known by its serial number, wherever it is
  plugged in, or without one by its port. It need not be there when the
  machine starts: one plugged in later, or again, is handed over within a
  few seconds. If two machines are given the same one, the first started
  has it. The machine's sandbox can open that device and no other. Hubs and
  storage (disks, sticks, card readers) are never listed nor given, as the
  array's disks and the boot stick are among them.
- **`--pci <ADDRESS>`** gives it a PCI or PCIe device of the server's, such
  as a graphics or network card; repeat it for more, up to 8. **`paritas vm
  pci`** lists them by address (`01:00.0`), with what goes along (the
  device's whole IOMMU group: a graphics card's HDMI audio) and why some
  stay with the server: disks behind them, in a USB port too; the server's
  only way onto the network; its own screen; parts of the mainboard. That is
  looked at again at each start. The machine has the device while it runs,
  and the server has it back within seconds afterwards. All the machine's
  memory is taken when it starts. The IOMMU (VT-d or AMD-Vi) must be on in
  the BIOS.
- **`start`** refuses if there is not enough free memory (the system runs
  from memory, and keeps 512 MiB). **`shutdown`** asks its
  `qemu-guest-agent`, if it runs one, and presses its power button, then
  waits up to 3 minutes in the background; **`force-off`** cuts
  its power, **`reset`** presses reset, **`pause`** and **`resume`** stop
  it and go on.
- When the array stops, every machine is asked to shut down; one still
  running after 90 seconds is cut off, which is notified. A small
  Linux may mind neither: give it `qemu-guest-agent`, or `acpid`.
- **`tools`** installs the guest tools, through which the server knows a
  machine's addresses and system, and shuts it down properly. For Linux and
  FreeBSD, which have them among their own packages (`qemu-guest-agent`),
  it prints the command to run inside. For Windows it puts the virtio-win
  project's disc in the running machine's CD drive, to run
  `virtio-win-guest-tools` from: the server downloads it from
  `fedorapeople.org` the first time (837 MiB, one fixed version, used only
  if its SHA-256 is the one Paritas knows) and keeps it in
  `vms/.guest-tools` on the machines' data disk. **`--eject`** takes it out
  again, and puts back the machine's own disc.
- **`remove`** keeps its disk unless `--delete-disk`.
- **`list`** shows each machine's state and addresses. On the private
  network the server knows them; on the local one, only once the guest
  has the guest tools (`paritas vm tools`), whose version, and the guest's
  system, are shown too.

The processor's virtualization (VT-x, AMD-V or SVM) must be on in the
BIOS: without it machines are emulated, which is said, and very slow.

Also on the web page: **VMs › Virtual Machines** lists them, with **Add
VM…**; each has a page (**VMs › Virtual Machines › name**) with its state,
the actions above, and its **screen**, with the keyboard (by key place, so
the guest's layout is the one that counts) and pointer, *Ctrl+Alt+Del* and
*Full screen*. **Install Guest Tools…** there is `tools`: for Linux and
FreeBSD it can type the command on the machine's screen, for you to read
and press Enter. **VMs › VM Settings** is `enable` and `disable`.

### `paritas transfers show | run <NAME> | remove <NAME>`

The transfers of files to and from other computers that are done on a
schedule. They are made on the web page (*Tools › File Transfer*,
**Schedule…**), as the computer has to be connected to and its key confirmed.

- **`show`** lists them: from where to where, when, and how the last ones went.
- **`run <NAME>`** does one now, in the background.
- **`remove <NAME>`** does it no more. What it copied stays.

One is done on the days chosen at a time of day, by the server's clock. If
the server was off then, or stopped meanwhile, it is done once the array is
started again, once however many were missed. A transfer copies what is chosen,
or everything in a folder but for its recycle bin, and deletes nothing at the
other end. One that fails is told of, as is the first that works after that.
Instead of files it can send the settings, as `paritas system backup` has them,
as `paritas-settings-<day of the week>.tar`. They are kept in
`/etc/paritas/transfer-plans.json`, with the password for the other computer if
it needs one: readable by root only, never shown again.

### `paritas mirror show | key [--enter] | accept | send <SHARE> [--to <SERVER>] [OPTIONS] | versions [SHARE] [--to <SERVER>] | restore <VERSION> --into <SHARE> [--path <PATH>] [--from <SERVER>] | forget <SERVER>`

Mirror Backup: shares are sent to another Paritas server on a schedule, encrypted
here first, with their versions. The other server takes them in with `paritas
mirror receive`, below. The Paritas OS only; needs `paritas serve`. Not tried
between two homes yet. The web page has it on **Tools › Mirror Backup**.

- `accept` reads the other server's invitation from standard input (paste it, then
  press Enter twice; it does not matter if a mail broke it into lines). It installs the package `restic`, looks for
  the server on each of the addresses in the invitation, and makes it ready to take
  copies in. The invitation holds that server's whole certificate: one that
  answers with another is refused.
- `key` prints the key the copies are encrypted with, 28 letters and digits in seven groups. It is made
  once, for all servers and shares. **Without it nobody can read the copies, not even you**: write it down,
  and keep it somewhere else than on this server. `key --enter` reads it from
  standard input, as proof that it was written down; nothing is sent before that. Capitals and
  hyphens do not matter there. On a server that sends to nobody, it takes the key of an earlier server
  instead, whose copies can be read then (see `receive invite --instead-of`).
- `send photos` sends that share, every day at 02:00 unless something else is
  chosen. Given again, it changes what is given and leaves the rest:

  | Option | Meaning |
  | --- | --- |
  | `--to <SERVER>` | The server, by its name or login as shown; needed if there is more than one. |
  | `--at <HH:MM>` | The time of day. |
  | `--days <DAYS>` | `mon`, `tue`, `wed`, `thu`, `fri`, `sat`, `sun`, with commas between, or `every`. |
  | `--limit <KIB>` | The most it may send, in KiB a second, 16 or more; 0 for no limit. |
  | `--keep <RULE>` | Which versions stay there, where the other server lets old ones be removed: one for each of the last so many hours, days, weeks and months, such as `daily=30,weekly=12,monthly=24` (what a new one has), or `all`. The newest always stays. |
  | `--now` | Send it now too. |
  | `--pause [BOOL]` | Let it wait; `--pause false` goes on. |
  | `--stop` | Send it no more. The copies there stay. |

- `versions` lists the versions the other server has, the newest first: the name, the share, the time, and how
  many files and bytes are in each. `versions photos` lists those of that share only. The first copy of a large share is
  sent in parts, each a version of its own: they are marked `a part`, and have some of the share only.
- `restore 68b14297 --into photos` gets a version back, in the background, into a new folder *Restored
  68b14297* of the share named. Nothing that is there is overwritten. `--path holiday/beach.jpg` gets only that file or
  folder of it. The files keep their owners, modes and times; an owner is a number, so on a server that was set up anew
  it may be another user. `--from` says which server, if there is more than one. The File Explorer shows how far it
  is, under *Transfers*, and cancels it. A notification says when it is done.
- `show` prints whether the key was typed back, the servers, and each share with
  its days, its time and how it went last.
- `forget` sends nothing more to a server. The copies there stay.

Each run takes a snapshot of the share, sends what the other server does not have yet, and
removes the snapshot. Where a disk has ext4, which has no snapshots, the share is sent as
it is, and files may change meanwhile. A share is not sent while one of its disks is not mounted or is being checked, as
its files would seem to be deleted. A run that was stopped goes on from what is there already, as soon as it can if it was the array that stopped; one that was missed, as the
server was off, is made up for once. To one server, one share is sent at a time. A run ends at once if the other server has no room or
answers with another certificate, and after five minutes without an answer. All addresses of the
invitation are asked at once, and the right server is known by its certificate, so that two homes may use the same
addresses. A share that holds the copies of others is not sent. A run that fails is told of the first time and each seventh time after that, with the
age of the last copy, as is the first that works again.

What is set is kept in `/etc/paritas/mirror-sending.json`, with the logins, and the key beside it in
`mirror-key.json`, both for root only. The backups of the settings have both: do not give one to whoever has the
copies. The key is left out only where a scheduled transfer sends the settings to another computer.

The other server has the copies as an ordinary [restic](https://restic.net/) repository. Any restic
opens it, with the key as the password, exactly as it is shown: in capitals, with the hyphens. The
[guide](https://github.com/ParitasStorage/ParitasOS/blob/development/docs/wiki/Mirror-Backup.md) has the steps.

### `paritas mirror receive show | on [--share <SHARE>] [--room <GIB>] | off | invite <NAME> [--instead-of <SERVER>] [--keep-all] | remove-old <NAME> true|false | bring-back <NAME> | that-is-right <NAME> | end <NAME> [--delete [--yes]]`

Mirror Backup: this server takes in the encrypted copies of other Paritas
servers, sent with the commands above. The Paritas OS only; needs
`paritas serve`. `on` installs the package `restic`, which does the work.

- `on --share backups` keeps the copies in the folder *Mirror Backups* of
  that share, which only root can open. A share for them alone, not shared over
  the network, is best: who may write to a share can rename the folders in it. `--room` is the most all of them
  together may take, in GiB; 0 for no limit. While there are copies, they
  stay in their share.
- `invite "Ann's"` prints a text to give to the other server: this one's
  addresses, its certificate, and a login made for that
  server alone. Who has the text can send copies here until it ends, so give
  it in a way nobody else reads. It is shown this once, and forgotten after a
  day if it was not used. The server may remove its old versions once a month, unless `--keep-all` is given.
- `invite "Ann's" --instead-of "Ann's"` is for a server that was lost or set up anew. `--instead-of` names the
  old one, by its name or login; the login of copies whose server was ended will do, too. The new server gets its place: it can read the copies, once its
  key was entered there (`paritas mirror key --enter`, before `accept`), and adds to them. The old login ends at once.
- `remove-old "Ann's" false` has all copies of a server stay from now on; `true` lets it remove old ones, by
  the rule it has for each share (`send --keep`). See below.
- `bring-back "Ann's"` and `that-is-right "Ann's"` are the two answers to *much was removed*. The first puts everything
  back as it was before, with what came since, and the server removes nothing until `remove-old` allows it again. The
  second takes it as meant.
- `show` lists who sends, by name and login, whether they have begun and may remove old copies, where much was
  removed, and copies whose server no longer sends.
- `end` takes a server's login away. Its copies stay, unless `--delete`.
- `off` takes no more copies in, and keeps everything that is there.

The copies are encrypted on the server that sends them. This one sees their
sizes and times, and cannot read names or contents. A server that sends can
add copies only: it cannot change or remove what it sent before, but for the hour below, nor see those
of another. They are taken in on port 8480, from the networks that may reach the server (`paritas allowlist`): a
server in another home needs Tailscale, or an entry there.
Do not open that port to the internet, nor 8481.

**Removing old versions.** Once in 31 days, right after a copy of a server that may, a second port, 8481, is opened
for that server alone, for an hour at most. It removes what its rule does not keep. The state before is kept until the
next time, so what was removed takes room until then. If more than half is gone afterwards, or
all versions, or what the copies cannot be opened without has changed, a notification says so, and nothing more is removed
until `bring-back` or `that-is-right`.

### `paritas remote-share [list]`, `paritas remote-share set <NAME> --from <//COMPUTER/SHARE> [OPTIONS]`

Mounts a share of another computer (a NAS, Windows, a Mac, Samba) here over SMB, at `/mnt/remotes/<NAME>`: for the
File Explorer, containers, virtual machines and transfers. On the page it is *Shares › Remote Shares*. The Paritas
OS only; needs `paritas serve`, and goes on while the array is stopped.

```sh
paritas remote-share set "Old NAS" --from //192.168.1.20/films --user anna --read-only
```

| Option | |
|---|---|
| `--from <//COMPUTER/SHARE>` | The share, with a folder in it if wanted: `//nas/films/new`. With a port, if it is not 445: `//nas:1445/films` |
| `--user <USER>` | The user there, or `guest`. The password is asked for; `--stdin` reads one line instead |
| `--domain <DOMAIN>` | The user's domain, if they are of one |
| `--read-only [true\|false]` | Nothing can be changed there from here, whoever tries |
| `--automatic [true\|false]` | Mounted whenever the server runs, and again after the other computer was away. True if not given |
| `--encrypt [true\|false]` | Refuse to go on unencrypted (SMB 3) |
| `--smb <auto\|3\|2\|1>` | Which SMB is spoken. 1 is for very old devices, and not safe |

- `set` with the name of one that is there changes it: what is not given stays.
- `connect <NAME>`, `disconnect <NAME>` and `remove <NAME>`. One that is in use is not taken off without `--force`. What was
  disconnected stays so until it is connected, or the server starts anew. Removing one leaves its files where they are.
- The password is kept in `remotes.json` with the settings on the boot stick, for root only, and is not shown again.
- One that cannot be reached is tried again after 15 seconds, then less often, every 5 minutes at last, and told of after ten. After a wrong password it is tried again in an hour only, as
  many computers lock out a user who is refused too often.
  Reading from one whose computer is gone fails after a while, and does not wait forever. It is taken off by force
  only, and by itself as the system goes down: what was not written there yet is lost then.
- Who may do what there is for the other computer to say. Here, every program that sees the folder may use it.
- **Containers:** give them the folder with `:rslave` (`/mnt/remotes/films:/films:rslave`), so that they see a share that is
  connected after they started. While it is not, the folder is empty and takes nothing.

### `paritas wifi [scan | join <NAME> [--country <XX>] [--open] [--hidden] [--stdin] | forget]`

Wi-Fi, on the Paritas OS only (*Settings › Network* on the web page). Needs `paritas serve`. Alone it shows the adapters, the network each is in, and how loud
it is.

- `scan` listens for networks, the loudest first. Those with a login of one's own, or with WEP, are not supported, and said to be so.
- `join` asks for the password (or reads it from standard input), and waits up to half a minute until the server has an address. WPA2 and WPA3 work, and open
  networks with `--open`. `--country` is needed the first time. Where it does not work, the reason is said, and the server goes back to the network it was
  in. The password is kept on the boot drive, as WPA3 needs it.
- `forget` leaves the network and deletes the password.

Where a cable is plugged in too, that is used.

### `paritas tailscale show | on [--route <NETWORK>]… [--exit-node [BOOL]] [--names [BOOL]] [--server <URL>] | off | login [--key] | logout`

Reaching the server from anywhere over [Tailscale](https://tailscale.com/),
a private, encrypted network between your own devices; on the Paritas OS.
Nothing is opened to the internet, and the router stays as it is. Its programs
are in the release (an optional package, installed when it is first turned
on), so nothing is downloaded. It runs apart from the array and the server.

- **`on`** turns it on, then says where to log in, in a browser on any
  computer. The options change what it does, now or later; those not given
  stay:

  | Option | Meaning |
  | --- | --- |
  | `--route <NETWORK>` | A network here (`192.168.1.0/24`) the other devices reach through the server; repeat it for more, `none` for none. |
  | `--exit-node [BOOL]` | Offer to be the other devices' way to the internet. |
  | `--names [BOOL]` | Use the names the network gives devices (MagicDNS) on the server; on at first. |
  | `--server <URL>` | A coordination server of your own ([Headscale](https://headscale.net/)); `tailscale` for Tailscale's. |

  Routes and the exit node have to be approved once in the network's
  administration; `show` says which wait for that.
- **`login`** asks for a new login; with **`--key`**, it reads a key made in
  Tailscale's administration from standard input instead. The key is not kept.
- **`show`** prints whether it is on, the server's name and addresses in the
  network, until when it is logged in (turn key expiry off for it in the
  administration to avoid that), and the other devices, each reached directly
  or through a relay.
- **`off`** stops it, still logged in; **`logout`** takes the server out of
  the network.

The other devices reach all the server offers, each with its own passwords:
the web page, shares, SSH and containers' ports. The settings are in
`config/paritas/tailscale.json`, and the server's identity in
`tailscale-state.json` beside it, so in the settings' backups too. No logs
are sent to Tailscale. The web page has the same on **Settings › Remote
Access**.

### `paritas allowlist [--enabled <BOOL>] [--open <SERVICES>] [--networks <NETWORKS>]`

Who may reach the server; on the Paritas OS, with `paritas serve`. What comes from elsewhere is
dropped by the kernel before any program sees it, over IPv4 and IPv6. Without an option it shows
how it is, and how many attempts were dropped since that was last changed.

The networks the server is in, all private ones, and Tailscale are always let in. They, and answers to what the
server asked for, need no entry.

| Option | Meaning |
| --- | --- |
| `--enabled <BOOL>` | `true` (at first): use the allowlists. `false`: everyone who finds the server can reach all of it. |
| `--open <SERVICES>` | What everyone may reach, with commas between: `web` (the web page), `shares` (SMB and NFS), `ssh`, `mirror` (copies of other servers), `containers` (what Docker's containers publish), or `none`. Those given replace the ones there were. At first: `containers`. |
| `--networks <NETWORKS>` | Networks and addresses that are let in too, with commas between, such as `203.0.113.7,2001:db8:12::/48`, at most 64, or `none`. Those given replace the ones there were. They may reach everything; there is no list for one service. |

- Containers are open at first, as someone who publishes one to the internet did so on purpose, at the router. A
  container in the server's own network counts as the server, and one with an address of its own in the home's
  network is not covered. Containers that are open are so over IPv4 only, mostly.
- The web page refuses a change that would shut out whoever makes it; this command does not. Someone who is shut out logs in from
  the home network or over Tailscale, or runs `paritas allowlist --enabled false` at the server.
- It takes the place of no router: open no port there that is not needed.

The settings are in `/etc/paritas/allowlists.json`. The rules are described in [the OS
guide](https://github.com/ParitasStorage/ParitasOS/blob/development/docs/os.md#who-may-reach-the-server). The web page has the
same on **Settings › Remote Access**.

### `paritas checksums show | start | pause | resume | cancel | every <DAYS> | mend <FILE> | accept <FILE>`

Finds *silent damage*: files whose contents changed though nobody wrote to them,
by a disk, a cable or bad memory. A disk tells of what it cannot read, and
parity gives that back; what is wrong without a word is only found by looking.
Needs `paritas serve`.

- **`start`** reads every file on the data disks and compares it with its
  SHA-256 of the time before. The first time takes the checksums. It goes one disk
  at a time, slows down while others use that disk, waits while parity is checked
  or a disk rebuilt, and goes on after a restart where it was.
- **`every <DAYS>`** has it done by itself, every 7 to 365 days; 0 for only when
  asked, as at first. Every 90 days is a good choice: it wakes the disks and takes
  as long as reading them.
- A file is *damaged* if its contents changed and its size, date and change time did
  not. The system sets the change time at every write, also by programs that put the
  date back, so none is reported because of them.
- **`mend <FILE>`** repairs a damaged file from parity and the other disks. Its old contents are made anew
  from them and compared with its checksum of before, and only if they are the same is the disk
  written, where it holds something else. So it cannot make a file worse. It is not possible if parity was
  changed to agree with the damage (a check with `--policy rewrite` since, or a replaced parity
  disk), if another disk is damaged at the same place, or on Btrfs. How it went is told in a notification.
- A damaged file is told in a notification, and listed by `show` until it is repaired, or put back
  from a backup. If it is right as it is (you opened it, and it is), `accept` takes
  it so.
- *Reads differently each time* points at the cable, the controller or the memory
  more than at the disk.
- Not compared: files on the cache, those written to in the last two minutes, and
  those of a missing disk.

Each disk has its list on itself, in `.paritas/checksums`. A file that is moved to
another disk or folder counts as new. The web page has the same on **Storage ›
Settings**.

### `paritas sas show | take <FOLDER> | update <CARD> <FIRMWARE> [--bios <FILE>] [--yes] | remove <FILE>`

SAS cards (HBAs) with an LSI, Avago or Broadcom chip: `show` gives each one's
model, chip, firmware, SAS address and disks, as its driver tells. The web page
has the same on **Tools › Hardware › SAS Cards**.

Their firmware is updated with Broadcom's own programs, `sas2flash` (SAS2
chips) and `sas3flash` (SAS3, up to the SAS33xx). Broadcom's terms do not let
Paritas include them or the firmware, so:

1. Download the firmware for your card and the program for Linux from
   Broadcom, unpack them, and put both files into one folder of a share.
2. **`take <FOLDER>`** knows each file by what is in it, checks that firmware is
   whole, and keeps them on the USB stick (`sas/`, beside the settings and not in
   their backups).
3. Stop the array, and **`update 0000:01:00.0 2118it.bin`**. Restart the server
   afterwards, before the array is started.

- Refused: firmware for another chip; while the array is started, or a disk
  behind the card is mounted. Until it is done, the array cannot be started and
  the system does not restart.
- What the card has is saved first, in `sas/saved/`, with its SAS address. If
  that does not work, nothing is changed.
- Broadcom's program makes its own checks, writes the new firmware beside the old,
  reads it back, and only then has the card use it. Paritas never overrides a
  check, and never erases a card.
- IR firmware (RAID) cannot be changed to IT, or back: on Linux the program
  refuses. That takes its UEFI version, started from a UEFI shell.
- `--bios` updates the card's boot BIOS too: only needed to start from a disk
  behind it.

### `paritas ups show | on [--from <WHERE>] [--below <PERCENT>] [--minutes-left <MINUTES>] [--after <MINUTES>] | off`

A UPS: a battery the server is plugged into. While it is watched, a power cut
is told like any other notification, and the server shuts down cleanly before
the battery is empty: containers, machines and the array are stopped first.
On the Paritas OS only; its programs (NUT) are an optional package of the
release, installed the first time.

- `--from usb` (the default) finds the one whose data cable is in a USB port
  here; `--from [NAME@]HOST[:PORT]` reads one on another computer that runs a
  NUT server, as many NAS systems do once their UPS is shared.
- The server shuts down at whichever comes first: the battery holds
  `--below` percent or less (40), it lasts `--minutes-left` or less as the UPS
  reckons (5; 0 for not), or the power has been out for `--after` minutes (0,
  for not). None of them in the first 30 seconds of a power cut.
- It also shuts down at once if the UPS says that its battery is nearly
  empty, or if it stops answering for 30 seconds while the power is out. One
  that stops answering while the power is on is only told about.
- A worn battery, and more load than the UPS can carry, are told about too.

The settings are in `config/paritas/ups.json`. The web page has the same on
**Settings › UPS**.

### `paritas package list | install <NAME> | remove <NAME>`

Optional tools, on the Paritas OS, which stay installed: the system runs
from an image in memory, so what `apt` adds is gone at a restart. Each
release brings a short list of tools tried with it, in the release itself,
so installing one downloads nothing. What is installed is a setting on the
stick; an update of Paritas brings its own version of each, and a rollback
finds the older one. A version that no longer has an installed package
says so, when it is installed and when it starts, and the package works
again with one that does. Removing one leaves what it wrote elsewhere.

There are:

- **`iperf3`** measures the network between two computers.
- **`ncdu`** shows which folders take up the space, largest first.
- **`tmux`** keeps a command running after you disconnect.
- **`ddrescue`** copies what can be read from a failing disk.
- **`testdisk`** finds lost partitions, and with it **PhotoRec** brings back
  deleted files.
- **`fio`** measures disks and shares.
- **`nvme-cli`** shows an NVMe drive's health in full, and updates its
  firmware.
- **`tailscale`**, **`rclone`**, **`nut`**, **`lego`** and **`restic`** are installed by what
  uses them: Remote Access, File Transfer, UPS, a certificate from Let's Encrypt, and Mirror Backup.

Also on the web page's **Packages** page.

### `paritas system show | set [OPTIONS] | confirm-network | revert-network | root-password [--stdin] | stick | copy-stick <DISK> [--confirm <NAME>] | logs [NAME | last] | diagnostics [--to <FILE>] [--hide <WORD>]… | backup [--to <FILE>] | restore [FILE] [--only <PARTS>] [--yes] | update [install [VERSION] [--file <ZIP> [--allow-unsigned]] [--restart] | rollback]`

The system's own settings on the Paritas OS (see [the OS guide](https://github.com/ParitasStorage/ParitasOS/blob/main/docs/os.md)):
host name, time zone, network, the SSH keys that may log in as root, and
root's console password. Each change is applied at once and kept on the
USB stick, in the files of its `config` folder, so it survives reboots and
updates; a network change only once confirmed (below). Goes through `paritas serve` if it is running, and otherwise
changes the system directly. Off the Paritas OS (a Debian system running
Paritas), the settings are shown but every change is refused: such a
system is set up with its own tools.

The settings folder says which format its files are in (`format.json`,
written by the server at its start). A version that finds settings
written by a newer one, in a format it does not know (after going back
to an earlier version), uses them but changes none: each change is
refused, saying so, with a notification at the start, until the newer
version is back or a backup made before is restored, as writing a file
would drop what the newer version put in it.

- **`show`** prints the settings, the wired network interfaces (with MAC
  address, link and addresses), whether root has a password, and the SSH
  keys (type and comment).
- **`set`** changes those given, keeping the others:

  | Option | Sets |
  | --- | --- |
  | `--hostname <NAME>` | The host name: letters, digits and `-`, up to 63. The server is also found as `<name>.local`. |
  | `--timezone <ZONE>` | The time zone, such as `Europe/London` or `UTC`. |
  | `--time-servers <SERVERS>` | The time servers the clock is set by: up to 4 names or addresses, separated by commas or spaces, for a network without internet access. Only these are asked. `default` goes back to the usual ones. |
  | `--kernel-options <OPTIONS>` | Options for the kernel beside Paritas' own, for hardware that needs them: `"usb-storage.quirks=152d:0578:u"` for a USB enclosure whose disks drop out, `nomodeset` for a screen that stays black. `none` removes them. Used from the next start on. They have one try: if the system does not come up with them, the start after that leaves them out, and `show` and a notification say so, until they are changed. The last entry of the boot menu never uses them. Options that Paritas starts by (`boot=`, `root=`, `init=`, …) are refused. |
  | `--dhcp` | Get an address by DHCP on every wired interface (the default). |
  | `--address <ADDR/PREFIX> --interface <NAME>` | A fixed address on one interface, such as `--address 192.168.1.10/24 --interface enp2s0`; other interfaces keep DHCP. With `--gateway <IP>` and `--dns <IP,IP>`. |
  | `--vlan <VLAN>` | A VLAN (802.1Q) over an interface, whose port on the switch must be a trunk: `enp2s0.20` (no address of the server's there), `enp2s0.20=dhcp`, or `enp2s0.20=192.168.20.5/24`, then, after commas, `gateway=<IP>` (used only if the untagged network has none) and `dns=<IP>`. Repeat it for more; those given replace the ones there were; `none` removes them all. Machines and containers can use VLANs that are not listed here. |
  | `--ssh-keys <FILE>` | The public keys that may log in as root over SSH, replacing those set: a file in `authorized_keys` form (`-` reads standard input; an empty file removes them all). Options before a key are not accepted. |

  Everything is checked before anything is changed. The network is changed
  last: a client connected through an address that changes loses its
  connection. A network change is put in effect at once but kept on the
  stick only once confirmed (**`confirm-network`**), from wherever the
  server can still be reached, as routers do: not confirmed within 2
  minutes, it is undone by itself, with a notification (and so at the
  server's next start, or the next boot, if it is not running).
  **`revert-network`** undoes it at once. `show` says when one waits.
- **`confirm-network`** keeps the network change waiting on the stick;
  **`revert-network`** undoes it now.
- **`root-password`** sets root's password, for logging in on the console
  (SSH takes keys only), asking twice (or reading one line from standard
  input with `--stdin`). At least 8 characters. Only its hash is kept on
  the stick. Until it is set, the console logs in as root without one, and
  asks for one at once: no shell is given until it is chosen (three tries,
  then it logs out). A login over SSH, which takes a key, is not asked.
- **`logs`** lists the logs kept on the stick (on the Paritas OS, which
  keeps its journal in RAM): for each of the last 10 boots, its warnings
  and errors, written as they come, and its whole log, written at
  shutdown. A boot with its warnings only ended without a shutdown (a power
  cut, a hang, a crash). **`logs NAME`** prints one; **`logs last`** the
  newest of an earlier boot. `journalctl -b` shows this boot's.

  ```
  LOG                                BOOT STARTED                  SIZE  WHAT
  2026-12-17-091502-warnings.log     2026-12-17 09:15:02 UTC     1.2 KiB  this boot's warnings and errors so far
  2026-12-16-213000.log.gz           2026-12-16 21:30:00 UTC   210.4 KiB  the whole log, kept at shutdown
  2026-12-15-080000-warnings.log     2026-12-15 08:00:00 UTC     3.0 KiB  warnings and errors only: it ended without a shutdown (a power cut, a hang)
  ```
- **`diagnostics`** makes the diagnostics report to attach to an issue
  on GitHub (to standard output, or to `FILE` with `--to`), as Settings ›
  Diagnostics does: Paritas's and the OS's versions, the kernel, the
  hardware (processor, memory, board, firmware, sensors, PCI and USB
  devices with their drivers), the array or why it is not running, its
  disks and their health, the disks outside it, shares, users (how many),
  the system's settings, the update state, the stick, Docker,
  notification settings and the latest notifications, the services'
  states, block devices and mounts, the kernel's warnings and errors and
  its last 150 messages, Paritas's log and the system log's warnings
  (this boot, in UTC), and the logs kept on the stick. Works without
  `paritas serve` (saying what it could not read). Run as root, for the
  kernel's messages and the journal.

  Personal and sensitive details are taken out: of the settings and
  status, only fields known to hold nothing personal keep their text
  (states, models, filesystems, errors); every other string, such as a
  share's, user's, project's or container's name, a serial number, an
  address, a path or a password, becomes a placeholder (`[name-1]`,
  `[serial-2]`), the same one for the same value throughout. Then, in
  all the text, those values are replaced wherever they appear, along
  with IP and MAC addresses, e-mail and web addresses (but the project's
  and Debian's), host names under common domains, UUIDs, serial numbers
  after `Serial`, values after `password=`, `token:` and the like, long
  keys and tokens, file names below a disk or share (`/mnt/user/media/[path]`),
  home folders and disk IDs. Read it through before posting it.
- **`stick`** shows the USB stick the system started from: its partition,
  whether it is read-only (the kernel makes a failing stick read-only:
  settings can then not be saved), space free, I/O errors and bytes
  written since boot (errors counted from the first look at it as the
  system starts: the kernel's own count also has the commands a stick
  turns down while it is first probed, which are harmless), and the
  backups of its settings on the array:

  ```
  stick      /dev/sda1, 1.6 GiB free of 1.9 GiB
  errors     0 I/O error(s) since boot
  written    212.0 KiB since boot
  backup     /mnt/disk1/.paritas/stick-backups/stick-1797442443.tar (2 hours ago, 40.0 KiB, and 2 copy(ies) on other disks)
  ```

  A backup on several disks is listed once, with its copies counted. A
  stick with no settings of its own yet (no share, user, password,
  network, host name or time zone: a new stick; the SSH host keys and web
  certificate made at its first boot do not count) whose system has
  backups is told so, with how to restore the newest.

  `paritas serve` watches the stick, and notifies when it goes away, turns
  read-only, has I/O errors, or has less than 5% free; at its start, if
  the stick is already gone, read-only or nearly full.
- **`copy-stick <DISK>`** has another drive, of 8 GB or more, become a copy of the
  stick the system started from, in the background, while the server runs: with the
  system, the version before it, and every setting. Everything on the drive is lost,
  so its name has to be typed (or given with `--confirm /dev/sdx`); a disk of the array, the
  cache's, or one in use is refused. Every file is read back and compared, and
  what changed meanwhile is copied again. `stick` shows how far it is, and a
  notification says when it is ready. Then shut down, take the old one out, and start.
- **`backup`** backs up the stick's settings (its `config` folder) to the
  array now: a tar archive in `.paritas/stick-backups/` on every data
  disk with a filesystem (readable by root only), so that the disk lost
  with a stick does not take the backups with it; made on a disk only if a
  setting changed since the newest (the system's own records, such as
  the notification history and the state last told of, health readings,
  parity check records and the logs kept, are in every backup but change by themselves, so they do not count);
  the newest 10 are kept on each disk. `paritas serve` does
  this by itself 10 minutes after starting and then daily, and notifies
  if it fails on any disk. Needs `paritas serve`, with a data disk mounted. With
  `--to <FILE>`, writes the archive to that file instead (`-` for standard
  output), without the server: to keep a copy off the array.

- **`restore [FILE] [--only <PARTS>] [--yes]`** puts a backup's settings on the
  stick, or with `--only`, some of them (below):
  the newest backup on the array's disks, or `FILE` (one made by
  `backup`, by `backup --to`, or downloaded from the web page). Every
  setting on the stick is replaced by the backup's (its files are
  written, each whole or not at all, and settings the backup does not
  have are removed); the system's own records not in it are kept. Asks
  first (type `restore`) unless `--yes`. The archive is checked before
  anything is written: only files and folders, all inside `config/`; a
  backup made by a newer version, in a settings format this one does not
  know, is refused. The settings are used once the system restarts. Through `paritas
  serve` if it runs, else directly.

  To move to a new stick: write it without settings (`paritas-usb
  write`), start from it with the array's disks attached, and restore
  (here, or on the web page, which offers it). Without the array, write
  the stick with `paritas-usb write --config` from a backup unpacked
  (`tar -xf stick-….tar` gives a `config` folder).

  `--only shares,users` restores these parts, and leaves the rest as it is:

  | Part | What it has |
  | --- | --- |
  | `shares` | The shares and their settings, but not which disk is the cache. Used at once. |
  | `users` | The users of the shares, with their passwords. |
  | `notifications` | Where notifications are sent, and when. Used at once. |
  | `apps` | Docker's settings and projects, virtual machines, packages. |
  | `web` | The web page's password and preferences. |
  | `system` | Host name, time zone and servers, network, SSH keys, root's password. |

  The other parts are used from the next restart on.
- **`update`** shows the version running, the one that starts next if an
  update was installed, the previous version kept on the stick, the
  stick's free space, the last update made, and the releases published on
  the project's GitHub page (the newest 10, marked `newer`, `test release`
  for a pre-release, or `no zip to install`):

  ```
  running    0.1.0
  previous   0.0.9, kept on the stick to start instead
  stick      1.1 GiB free of 1.9 GiB

  RELEASE          PUBLISHED   NOTE
  0.2.0            2026-12-15  newer
  0.1.0            2026-12-01
  ```

  Needs `paritas serve`, on the Paritas OS started normally (the system
  loaded into memory: not from the boot menu's verbose entry, which reads
  the system from the stick).

  - **`update install [VERSION]`** downloads a release (the newest
    release that is newer than the one running, if no version is given;
    test releases are left out, unless one is running and no finished one
    is newer) and puts it on the stick, showing how it
    goes; with `--file <ZIP>`, installs a release zip
    (`paritas-<version>.zip`) downloaded by hand, for a server without
    internet access. The zip is checked before the stick's system
    changes: every file against the list in it (`paritas/SHA256SUMS`),
    and that list against its signature (`SHA256SUMS.minisig`) with the
    project's release keys built into Paritas; a release changed or
    damaged anywhere is refused. The version running is kept on the stick
    to start instead (`paritas.previous/`): if the stick has no room for
    three systems, the older previous version is removed first, and said
    so. The new version starts at the next restart (`--restart` restarts
    once it is installed). If it does not come up, the next start goes
    back to the previous version by itself (see [the OS guide](https://github.com/ParitasStorage/ParitasOS/blob/main/docs/os.md),
    "Updates"), and an alert says so. The server notifies when an update
    is ready, or failed.

    `--allow-unsigned` (with `--file` only) installs a zip whose signature
    is missing or does not match a release key, such as a system built
    by hand: its files are still checked against its `SHA256SUMS`, so a
    damaged zip is still refused. It warns first: such a system comes
    from no one Paritas can vouch for, and could do anything with the
    server and its files; a modified Paritas OS is not supported. The
    stick marks it (`paritas/UNSIGNED`), and `update` shows that the
    version running, or the one to start next, is unsigned.
  - **`update rollback`** makes the previous version the one that starts
    (and the one running the previous one), from the next restart.

  The web page's **Settings › Update** shows the same (test releases only
  with *Show development versions* ticked), installs a release from the
  list, or one uploaded (the upload is kept in memory until it
  is installed), and offers the restart. Once a day the server reads that
  list by itself, and tells of a newer version once, as a notification; the
  menu marks **Update** with *New* until it is installed. Only the list is
  asked for: nothing about the server is sent. *Look for a new version every
  day* turns that off, and *Show development versions* counts test releases
  too; both are kept on the server. While a test release runs, as all are
  before 1.0.0, the next one is told of and listed in any case, until a
  finished version is newer. Its *Allow unsigned update files*
  box does what `--allow-unsigned` does, for the upload, after a warning.

### `paritas check [--policy <POLICY>] [--pause | --resume | --cancel] [--every <DAYS>] [--hours <FROM-TO>] [--array <ARRAY>] [DEVICES]...`

Compares every data region against its parity.

While `paritas serve` runs the array, the server does it in the
background, one region at a time between rebuild steps and file I/O, so
the shares stay available. `--array` says which array, by name or UUID, where several are
served; the schedule is for all of them (`DEVICES` are ignored). `check`
returns at once; `paritas status` shows its progress, speed and the
mismatches found so far (`check      42.0% of 57.7 GiB, 31.5 MiB/s, 0
mismatched byte(s), about 2 h 10 min left`; the time left follows the
speed of the last few minutes, and reads `estimating the time left` for
the first minute or so), or the last check and when the next is due.
While the shares are busy (any read or write of the array devices in the
last 2 seconds), the check slows down, to about a fifth of the disks'
time, and the status says so (`(slowed: the shares are busy)`; on the web
page, *Checking, slowed while the shares are busy*); it goes back to full
speed once they are quiet. A check that only reports (the default) reads
each region in 4 MiB pieces, so a request there waits for a piece, not
for the whole region. One check runs at a time, and it waits (`(waiting: disk 2 is not in use)`)
while a rebuild or fold runs or a disk is missing or out of date: it
goes on once every disk is in use again, so no region is skipped. Its
position is saved every 5 minutes in the state folder
(`parity-checks.json`), so after a restart it goes on where it was. When
it ends, a notification says what it found: an alert if parity
disagreed with the data. The last 50 checks are kept.

| Option | Meaning |
| --- | --- |
| `--pause` | Pause the check in progress. |
| `--resume` | Resume it. A scheduled one that waits for its hours goes on at once, and does not keep to them any more. |
| `--cancel` | Cancel it; what it found so far is kept in the history. |
| `--every <DAYS>` | Run a check every `DAYS` days, counted from the last one that finished (`0`: never). The default is every 30 days. Scheduled checks only report. |
| `--hours <FROM-TO>` | Have scheduled checks run between two times of day only, by the server's clock: `01:00-06:00`, or over midnight, `22:00-07:00`. They begin in these hours, pause at their end (`(waiting: for its hours, 01:00 to 06:00)`), and go on the next day, until they are through; the time left that is shown counts the time in between. `any`: at any time of day, as at first. A check that you start yourself does not keep to them. Alone, it leaves the days between checks as they are. |

The web page's **Storage › Settings** page shows the same,
with *Check parity* (report only, or repair), *Pause*, *Resume*,
*Cancel*, the history and the schedule, with its hours. A check that waits
for them has *Go On Now* beside it.

Without a server, `check` starts the array itself, checks it in the
foreground, and stops it cleanly; `--pause`, `--resume`, `--cancel`,
`--every` and `--hours` need the server.

| `--policy` | On a mismatch |
| --- | --- |
| `report` (default) | Only report. Nothing is written. |
| `rewrite` | Recompute parity from the data. |
| `repair` | Where two or more parity rows are valid, identify the single member (data or parity) that is corrupt and fix it; elsewhere, recompute parity from the data. |

Regions where no parity is complete yet cannot be checked, and are reported
as such rather than as matching.

Where parity disagreed, the check names the files there (the first 100), in its
notification, in `paritas status` and on the web page. With two parity disks it can
tell which disk is wrong, and names the damaged files of that one. With one, it can
only say that one of the disks, or parity itself, is wrong at that place, and names
the files there on each: `paritas checksums` tells which of them it is.

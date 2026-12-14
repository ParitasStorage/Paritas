# Areas for improvement

A running list of things noticed during development that should be improved
later. Each entry says what was seen and why it matters. Remove an entry when
it is done (the commit that does it should say so).

## Priorities

Ranked by what it costs a user who trusts Paritas with their files.
Entries are named by their titles below; anything not listed here is
later. First pass 2026-12-14; revised the same day after the hub failure
tests on the hardware board, where a disk that drops out and comes back,
more disks lost than parity covers, and parity checks while served were
done. Revisit as the tests on real hardware go on.

**1. Now: data safety.** Without these, data can be lost or damage go
unseen.

1. *Writing to a member's partition directly bypasses parity.* The boot
   path is fixed; anything else that mounts a member while the array is
   stopped still makes parity silently wrong.
2. *Real power-loss testing.* Pull the plug under load, the failure most
   home servers meet; resets and kills pass, power cuts are untested.
3. *Write errors and timeouts fail a member at once.* Less costly now
   that a disk that comes back rebuilds only what changed, but one USB
   timeout still drops protection until the next start.
4. *The stick is not watched or backed up.* Losing the stick loses the
   array's settings; Unraid's flash backup is the model.
5. *The boot start does not ask about missing disks*, and *`--wait`
   waits for disks that will never come.* A disk slow to appear at boot
   becomes missing; a dead one delays every boot.
6. *A rebuild cannot skip unreadable bytes.* One bad sector no longer
   stops the other operations, but the rebuild that meets it stays
   stopped there; a bad-block record would let it skip and go on.

**2. Before a first release:** what a user expects of any NAS on day one.

1. *No update from the running system*, *Releases are not checked, or
   published*, and *The stick's partition holds only two systems.*
   Security fixes must reach users, and an update must keep the old
   system to fall back to.
2. *A disk that comes back is taken back only at a start*, and *Bringing
   disks back delays the start.* After a loose cable or a hub reset the
   shares must go away for a restart today, and stay away while the disks
   are brought up to date; md re-adds them at once, in the background.
3. *Disks cannot be set to spin down*, with *Detaching has not been tried
   on real hardware.* Power, heat and noise; the main reason to choose an
   Unraid-style array over RAID.
4. *Starting the array blocks the control socket.* After a crash, a
   resync can take hours with the web page unanswered.
5. *A parity check is not throttled behind file I/O.* A monthly check
   now runs by default; on the board, two short runs wrote at 60 and 80%
   of the speed with the check paused (USB 2, to be measured properly).
6. *Notifications are sent once*, and *Every start repeats its
   notifications.* Alerts must arrive, and must not drown.
7. *Logs are lost at reboot.* After a crash there is nothing to look at.
8. *Notifications and health history are written to the USB stick.*
   Wear on the one device the system boots from (parity check records
   too, every 10 seconds while one runs).
9. *The console logs in as root without a password until one is set*,
   *No HSTS*, and *The login rate limit is global.* Cheap security
   basics.
10. *A server that dies takes the shares with it.* It now recovers by
    itself within a minute; ublk recovery would make it invisible.
11. *A network change cannot lock you out safely.* A wrong address on a
    headless box needs a monitor and keyboard to fix.
12. *Firmware is limited.* Common server NICs and HBAs must work out of
    the box.

**3. Soon after:** expected features, and polish.

- Disks: *Parity in doubt is recomputed only at a start*, *A data disk
  cannot be emptied onto the others*, then *Disks are added only with the
  array stopped, and none can be taken out*
  (emptying a disk and folding it out together retire a disk), *A
  replacement disk's extra space is unused*, *Array disks do not show
  their connection or serial*, *No schedule for SMART self-tests*, *Disks
  outside the array are not watched*, *Some missing disks are not
  tracked*.
- Shares: *A share's used space is not shown*, *A share's files cannot be
  browsed from the web page*, *No high-water allocation*, *Keeping
  folders together is all or nothing*, *Removing a share needs it empty*,
  *Shares cannot be renamed*, *SMB permissions are share-wide*.
- Checks: *A parity check gives no time estimate*, *A parity check's
  findings name bytes, not files*, *Corrections trust parity*.
- Web: *One web password, no users*, *The web certificate is
  self-signed*, *The web interface polls*, *Settings are changed in
  dialogs*, *Getting started cannot be dismissed*, *The web interface's
  script has no automated tests*.
- Performance, after *Measuring on real disks*: no point tuning before
  measuring on hard disks and SATA, not USB 2 sticks.

**4. Roadmap:** larger features, in rough order. *No array encryption*;
*Points of failure are not shown*; *No backup of removable media*; *No
SNMP monitoring*; *Only one array*; cache pools (the eMMC on the test
board); containers and VMs; *No replication to another server*; *Wi-Fi
cannot be used*; *UGREEN front-panel LEDs, fans and bay numbers*; *No
legacy BIOS boot, no arm64*; and last, *No scale-out*.

## Performance

- **Measuring on real disks.** On the development VM, parity builds are
  limited by the host: all virtual disks share one physical array that reads
  about 100 MB/s in total, so a parity build of real data runs at about
  10 MiB/s. On RAM-backed loop devices the same code builds P and Q at about
  400 MiB/s, so the code is not the bottleneck for hard drives, but it has
  not yet been measured on a machine with independent physical disks.
- **Bounce buffers.** The core's step functions use plain `Vec` buffers,
  which are not aligned for direct I/O, so every write is copied into an
  aligned buffer first, and every prefetched read is copied out again. Let
  the core work on caller-provided aligned buffers instead.
- **No overlap between I/O and computation.** Each chunk is read, computed,
  then written, in turn. Reading the next chunk while computing and writing
  the current one would keep the disks busy.
- **Allocation per chunk.** The core's step functions allocate fresh buffers
  for every segment. Reusable buffers would cut allocator traffic.
- **Member I/O within a request is sequential.** A read-modify-write reads
  old data, P and Q one after another, then writes them one after another:
  six serial I/Os for a 4 KiB write. Issuing the reads together, then the
  writes together, would cut latency by about a factor of three. On the dev
  VM, 4 KiB random writes through the array reach about 58 IOPS (a raw
  virtual disk manages 40), so it is not yet the bottleneck there.
- **Automatic write mode.** The planned default (reconstruct-write when all
  data disks are spinning, read-modify-write otherwise) needs disk spin state;
  until then, writes always use read-modify-write unless `--write-mode
  reconstruct` is given.
- **Flushes go to every member.** A flush or FUA write flushes every member
  disk, not just the ones written since the last flush.
- **Thread count.** Each queue has its own pool of 16 worker threads, so five
  data slots with four queues each run 320 workers. One shared pool, sized
  to the disks, would do.
- **Flushes per checkpoint.** Every checkpoint costs several rounds of flushes
  on every disk (bitmap, data, superblock copy A, superblock copy B). Flushes
  are now issued in parallel and checkpoints are every 512 MiB, but the cost
  per checkpoint could be lower, for example by flushing only the disks
  written.

## Reliability and data safety

- **Writing to a member's partition directly bypasses parity.** Each data
  disk's filesystem partition (for example `/dev/sdb2`) is visible to the
  system and can be mounted or written directly, which silently invalidates
  parity (mounting is enough, after an unclean stop: the filesystem
  replays its journal). Early boot no longer does it (live-boot only
  mounts the stick), and while the array runs Paritas holds the members
  exclusively (`O_EXCL`). When it is stopped, nothing stops udev rules,
  automounters or an administrator mounting them: Paritas could warn, or
  hide member partitions from them. Related: design doc §11, open
  question 3.
- **A damaged primary GPT hides the partitions.** The Linux kernel does not
  fall back to the backup GPT, so a disk with a damaged primary table has no
  partition devices until Paritas repairs it at array start. Consider
  repairing on `scan` too, or offering a repair command.
- **Folded-out disks keep their old superblock.** After a fold-out, the
  removed disk still carries the array's superblock and shows up as
  "foreign" at the next assembly. It should be marked as removed (or its
  metadata wiped, keeping the filesystem).
- **A rebuild cannot skip unreadable bytes.** An operation that cannot
  go on is now set aside (with why, an alert, and its disk marked in the
  status) and the others go on, so one bad sector no longer stops every
  rebuild. But the operation set aside makes no progress past that place
  until the sector is readable or a disk comes back: a disk with one
  unreadable sector, met while another disk is being rebuilt with no
  other redundancy, leaves that rebuild stopped there. Wanted, as md's
  bad-block log: skip the unreadable bytes, record them as lost (on the
  parity disks, beside the out-of-date record), return read errors for
  them rather than zeros or what a stale parity gives, never "correct"
  them from parity, and say which files hold them where the filesystem
  can tell.
- **Write errors and timeouts fail a member at once.** Read errors are
  corrected from parity (design doc §6), but there is no retry for writes
  and no timeout policy: a disk that is merely slow is waited for, however
  long.
- **The read error budget is simple.** A member is failed after 20 corrected
  read errors since the array started. md's budget decays over time; and
  the counts are lost at stop, rather than kept with the disk's health
  history (see the disk health monitoring goal).
- **Corrections trust parity.** An unreadable block is rebuilt from parity.
  In a region still waiting for its resync after a crash, parity may be
  stale and the rebuilt block wrong (the same risk as design doc §5). Only
  the unreadable blocks are rewritten, so readable data is never put at risk.
- **Stop checks only mounts, holders and exclusive opens.** A process that
  has an array device open without `O_EXCL` (`dd`, a VM's disk image) is not
  detected, and its I/O fails when the devices stop. Check open handles
  too, as is done for programs using a mounted filesystem.
- **Shutdown can be killed while refused.** If a filesystem on an array
  device is still in use when systemd stops the service (a program with a
  file open in `/mnt/disk1`, or a mount made by hand), the stop is refused
  until `TimeoutStopSec` (5 minutes) runs out, and systemd then kills the
  server, leaving the array unclean. Services that use the disks (shares,
  later) must be ordered after `paritas.service` so that they stop first;
  at shutdown, the server could also wait and retry, or end the programs
  holding a disk, as Unraid offers.
- **`--wait` waits for disks that will never come.** At boot, the unit waits
  up to two minutes for every member, so a disk that has died delays the
  boot that long. The wait could end early once the missing disks were
  already missing at the last clean stop (as recorded in the superblock).
- **Block size can change.** The devices report the largest member logical
  block size at start. `replace` refuses a disk with larger blocks, but
  nothing records the size: an array created from mixed disks, or whose
  only 4 KiB-sector disk is missing at start, gets a different size, which
  some filesystems will not mount. Record a fixed size per array at creation.
- **A disk that comes back is taken back only at a start.** A missing
  disk whose disk is found again (a replugged cable, hub or controller) is
  brought up to date when the array next starts, rebuilding only what
  changed while it was gone. While the array runs, it stays missing until
  the array is stopped and started; md re-adds such a disk at once. The
  bring-back could run in the background, as a rebuild does.
- **Bringing disks back delays the start.** Disks that come back are
  brought up to date before the array devices are served, since until
  then they are emulated. That takes seconds for a loose cable, but after
  a long absence with many writes it is as long as a rebuild of what was
  written, with the shares away meanwhile.
- **Some missing disks are not tracked.** The out-of-date record lives on
  the parity disks and holds 16 members: a disk that drops out while no
  parity disk is present (or with 16 already tracked), and any missing
  disk after software that does not keep the record ran the array, is
  out of date everywhere and must be rebuilt in full or accepted.
- **Parity in doubt is recomputed only at a start.** After a crash while
  a data disk is missing, the places parity could not be recomputed are
  kept (the parity disks' entries in the out-of-date record) and
  recomputed at the first start with every data disk back. Not yet:
  - A replaced disk is rebuilt from that parity without a word about
    those places; the rebuild should name them (and, where the
    filesystem allows, the files there) as possibly wrong.
  - A parity check that corrects parity there, or a disk brought back
    while served, does not clear them; they wait for the next start.
  - With two parity disks and one data disk missing, P and Q could be
    compared to tell whether parity there is actually torn, rather than
    treating all of it as in doubt.
- **Health does not mention a disk being folded in.** While a new disk
  is folded into parity, status and the page say the array "can survive
  1 more disk failure", which is true for the other disks, but the new
  disk's own files are not protected until the fold finishes (40
  minutes for the test board's 29 GB eMMC). Health should name it, as it
  names a rebuild.
- **A replacement disk's extra space is unused.** A larger disk gets a data
  region of the old size (design doc §7.1). Growing a data disk (§7.4) and
  swapping in a larger parity disk (§7.5) are not implemented yet.
- **Disks are added only with the array stopped, and none can be taken
  out.** Adding a data disk stops the shares while the array restarts
  (as in Unraid); serving a new slot while running would avoid that.
  Removing a data disk (fold-out, design doc §7.3) and adding a parity
  disk are not possible yet; emptying a disk first is its own entry,
  *A data disk cannot be emptied onto the others*.
- **Only one array** (roadmap, not the default). Paritas serves one array
  per machine; `create` is refused while one exists, and the server, the
  control socket, the web page, the ublk ids (slot numbers) and mount
  points (`/mnt/disk<N>`) all assume one. One array stays the default and
  the setup most people want, but several would serve, for example, an
  SSD array beside a hard disk one, arrays with different parity levels,
  or a second set of disks kept apart. Needed:
  - Each array named, as well as identified by its UUID (the on-disk
    format and `--array` already tell arrays apart).
  - Start, stop, add, replace and check per array; one array failing to
    start does not hold up the others.
  - ublk ids chosen free across arrays, not taken from slot numbers.
  - Mount points that cannot collide, such as `/mnt/<array>/disk<N>`,
    with the single-array layout kept when there is only one.
  - Each share bound to one array, so a share's files keep one array's
    protection; shares named uniquely across arrays.
  - The web page's Storage section showing an array switcher only when
    there is more than one, and a create flow that adds a second array
    without touching the first.
  - Background work (parity builds, checks) spread across arrays without
    starving each other, and alerts that name the array.
- **No replication to another server** (roadmap). A parity array survives
  a failed disk, not a lost server (fire, theft, a power surge, a mistake
  deleting files), and nothing copies a Paritas server's data to another.
  Wanted: a share, or a folder of it, replicated to another Paritas
  server on a schedule:
  - The two servers paired once, from the web page, by exchanging keys
    over HTTPS (not the web password); the copy runs over SSH with that
    key, limited to receiving replicas.
  - Each replication: which share or folder, to which server and share,
    how often (hourly, nightly, weekly, or a time window so it runs at
    night), and how much bandwidth it may use.
  - Incremental: only what changed is sent (rsync today; snapshots sent
    once the disks' filesystems offer them, as btrfs and ZFS do), with
    deletions either copied or kept on the other side for a chosen time,
    so a file deleted by mistake, or encrypted by ransomware, is not lost
    on both at once. Versions kept on the receiving side for a chosen
    number of days.
  - A history (when, how much, how long, what failed) and a notification
    when one fails or has not run for too long; status in `paritas
    status`, the web page and SNMP.
  - Restoring: a folder, a file or the whole share, from any kept version,
    back to the first server or to a new one.
  - Either direction, and one server receiving from several (a
    friend's box as each other's off-site copy).

  Built on it later: managing several paired servers from one page
  (their health, notifications and checks), and failover, a standby
  serving the replica at the primary's address when it stops answering
  (with fencing, and only as current as the last replication). The
  servers must agree on time (*No time servers setting*).
- **ublk device numbers are the slot numbers.** Another ublk user holding
  `/dev/ublkb0` stops the array from serving. Choose free ids and publish a
  stable name (for example a udev symlink per slot).
- **Real power-loss testing.** Crash recovery has been tested with
  `SIGKILL`, simulated crashes, and immediate resets (sysrq `b`) under
  load on the test board, but not with power actually cut, which also
  loses the disks' unflushed write caches: pull the plug on the test board
  while writing, and on a VM with its host's caches off.
- **Points of failure are not shown** (roadmap). Parity covers disks
  failing, but not what the disks share: a controller, a USB hub, a SAS
  expander or enclosure, a power supply, the boot stick. Wanted: a
  *Points of failure* view that draws the system as a dependency tree
  (or graph, where something has two paths) and marks what each part's
  failure would cost:
  - The tree, found from sysfs where it can be: system › power › board ›
    PCIe controller (HBA, SATA, NVMe, USB) › SAS expander or USB hub ›
    disk, with each disk's array, role and share. SES enclosures, IPMI or
    Redfish sensors (power supply redundancy) and a UPS through NUT add
    what they can see; what cannot be detected (a single power supply in
    a desktop case, a shared power cable or backplane) the administrator
    adds by hand.
  - For each part, what its failure does, worked out from parity: *data
    lost* (more members of one array than its parity covers, if the disks
    themselves die), *offline* (the array cannot run, but its disks are
    fine once the part is replaced, as with a failed controller), *degraded*
    (within parity), or *system down* (one power supply, the board, the
    boot stick for the running system). A controller can be a single
    point of failure for disks of several arrays at once.
  - The distinction matters: a controller taking out more disks than
    parity covers usually loses no data, but a power fault through it
    can, so it is shown as offline with the risk named.
  - Advice from the tree: spread parity and data disks across
    controllers, add a second power supply or a UPS, keep a copy of the
    boot stick's settings. On the test board, for example, the four data
    disks share one USB 2 hub: its failure takes more members than the
    one parity disk covers, so the array goes offline.
  - Shown under Storage (or System) as a tree with each part coloured by
    its worst outcome, a list of the single points of failure first, and
    a check that runs when disks or controllers change.

## Usability

- **A known health count cannot be acknowledged.** A disk with 8
  reallocated sectors stays at warning, its bell and banner with it. Unraid
  lets a count be acknowledged, so only a further change notifies and
  warns.
- **No schedule for SMART self-tests.** They are started by hand only;
  Unraid users often run an extended test monthly. A schedule per disk (or
  all disks, one at a time) would catch failing sectors before a rebuild
  needs them.
- **Health history is a table only.** The disk page lists the readings; a
  chart of temperature and of the counts over time would show a trend at a
  glance. Readings only show when the state or a count changed, or once a
  day, so temperatures in between are not kept.
- **Health is only read every 30 minutes.** A disk getting worse is told
  at the next reading, and nothing reads the disks of a stopped array
  unless asked (`paritas health`), so none are told then.
- **Health limits are global.** Temperature limits are per kind of disk
  (hard disk, SSD), not per disk, and the attributes watched are fixed.
- **Disks outside the array are not watched.** Spares, unassigned disks and
  the boot drive are only read by `paritas health <disk>`; the web page's
  disk list does not show their health.
- **No SNMP monitoring** (roadmap). Monitoring systems (LibreNMS,
  Zabbix, PRTG, Observium, Nagios) read servers over SNMP; Paritas offers nothing to them, only its own page and
  notifications. Wanted:
  - `snmpd` (net-snmp) shipped and off by default, turned on under
    Settings › System › Monitoring, read-only: SNMPv3 with a user,
    authentication and privacy (SHA, AES) by default; v2c with a
    community only if chosen, and limited to listed addresses.
  - The standard MIBs it already gives: HOST-RESOURCES-MIB (CPU, memory,
    `hrStorage` with each mounted array disk and share, `hrDisk`),
    IF-MIB (network), UCD-SNMP-MIB (load, disk space).
  - Paritas's own MIB for what those cannot say, served by the server as
    an AgentX subagent (so `snmpd` needs no privileges of its own): the
    array's state and how many disks can fail; each member's name,
    device, size, state (active, missing, rebuilding, emulated), rebuild
    progress, health verdict, temperature, power-on hours and the SMART
    counts Paritas watches (reallocated, pending, uncorrectable sectors,
    CRC errors); corrected read errors; the parity check in progress and
    the last one's result; and the shares' free space. Drive status from
    SMART is not in any standard MIB, so a Paritas MIB file (with a
    private enterprise number from IANA, free to request) would be
    published for monitoring systems to load.
  - Traps (SNMPv3 informs) as a notification destination, beside email
    and push: a disk missing, a parity check's mismatches, and so on,
    each with the level Paritas gives it.
  - Reading a UPS over SNMP (its network card), to shut down cleanly on
    battery, is the other direction: NUT does that, with the UPS support
    *Points of failure are not shown* mentions.
- **USB bridges vary.** Disks behind USB are tried as `sat`; bridges that
  need another type (`-d usbjmicron`, `usbcypress`, …) show as
  unavailable. A per-disk override, or trying the known types, would help.
- **Health is read even while a rebuild runs.** smartctl's queries are
  small, but reading every disk every 30 minutes during heavy I/O is not
  free on slow USB links; worth measuring on the hardware rig.

- **Starting the array blocks the control socket.** While the array starts
  (including a resync after an unclean stop, which can take hours), the
  server answers no requests: `paritas start` and the web page wait, and
  give up after their timeouts. Starting in the background, with progress,
  would fix that.
- **The boot start does not ask about missing disks.** At boot,
  `serve --wait` starts the array even if a member is still not found after
  the wait, marking it missing. Unraid refuses to start then until
  confirmed; a `--start-complete-only` (or the reverse) choice would allow
  that, with the web page then offering the forced start.
- **A server that dies takes the shares with it.** When `paritas serve`
  is killed or crashes, its ublk devices go, the filesystems on them shut
  down and the shares drop; writes in flight fail. systemd restarts it
  (`Restart=on-failure`), and it takes off the dead mounts, resyncs and
  mounts again, all within about a minute (tested with `kill -9` under
  load on the test board), but clients see an outage. ublk's user
  recovery (`UBLK_F_USER_RECOVERY`, with `_REISSUE`) would keep the
  devices and queue their I/O while a new server attaches to them, so
  filesystems and shares stay mounted and only stall.
- **Every start repeats its notifications.** Each start of an array that
  is not fully protected adds "The array started", "The array is
  unprotected" and "rebuild started" again: a server restarted three
  times in an hour (as in the crash tests) leaves nine, and a restart loop
  would bury anything else. Repeats of an unresolved condition could be
  folded into the earlier notification (with a count), and a restart
  after a crash could say so in one.
- **A parity check is not throttled behind file I/O.** The check run by
  the server takes one region at a time with a short pause between them,
  but does not slow down while the shares are busy: requests to the
  region being checked wait for it (seconds on USB disks), and the reads
  compete with file I/O. md and Unraid lower a check's speed while there
  is other I/O; a check could also be limited to quiet hours.
- **A parity check gives no time estimate.** Status and the web page show
  a check's percentage and its average speed, but not when it will
  finish, so the administrator cannot tell whether it ends tonight or
  next week (Unraid and md show one). Wanted: the time left and the
  expected end ("about 2 h 10 min left, done around 23:40"), in `paritas
  status`, on Storage › Parity check and in the side menu's tooltip, and
  in the notification a scheduled check sends when it starts. The
  average since the start misleads: the speed changes with file I/O,
  with outer and inner tracks on hard disks, and with pauses and waits
  for a rebuild (which must not count). Base it on the recent speed (for
  example the last few minutes, smoothed), say "waiting" rather than an
  estimate while it waits or is paused, and say how sure it is until
  enough has been read. The same estimate would serve rebuilds and folds,
  whose progress shows no time either; the history could then compare a
  check's duration with the last ones.
- **A parity check's findings name bytes, not files.** A mismatch is
  reported by count and disk; mapping its offsets to the files there
  (as the design doc says for resync) would tell the user what to check.
- **Nothing but replacing needs the array stopped yet.** A stopped server
  could take requests that need the array offline (replacing a disk
  before the start so that the rebuild starts at once, changing the
  array's members); they still need the
  server ended (`paritas stop --exit`).
- **Without a server, the web page cannot start one.** It is sandboxed, so
  it shows how to start `paritas serve` instead. With the systemd unit the
  server always runs, so this only matters when it was ended by hand.

- **No high-water allocation.** Unraid's default fills disks in halving
  steps (to half, then three quarters, …), keeping disks spun down longer
  than most-free does. mergerfs has no such policy; least-used is the
  closest. A Paritas create policy (or its own FUSE filesystem) could add
  it.
- **Keeping folders together is all or nothing.** Unraid's split level
  limits it to the first N folder levels; here every new item follows its
  parent folder, so a full disk can refuse new files in a folder while
  others have room (mergerfs then moves the file only when a write runs
  out of space).
- **Share folders are made on every disk a share may use.** mergerfs needs
  each branch to exist, so an empty `media` folder appears on every disk,
  where Unraid makes it on demand.
- **Share folders made before network sharing keep root, mode 755.**
  Folders Paritas makes now are `root:users` `2775`, but older ones (and
  folders copied in by hand) are not changed; a "fix permissions" action,
  as Unraid has, would reset ownership and modes across a share.
- **SMB permissions are share-wide.** Access is per share and per user, as
  on Unraid; there are no groups of users, per-folder permissions or ACLs,
  and no SMB settings beyond these (signing, encryption, macOS Time
  Machine, recycle bin). Samba's global settings are left to the system's
  `smb.conf`, which must include Paritas's file by hand.
- **NFS has no per-user access.** Every client is squashed to
  `nobody:users`; access is by client address only, without Kerberos.
  NFS clients with `root_squash` off, or other export options, cannot be
  set.
- **Users are system accounts.** Each Paritas user takes a uid in
  `/etc/passwd`, and their files keep that uid after they are removed (a
  new user may get it). A separate uid range, or Samba-only accounts mapped
  to one uid, would avoid that. Passwords pass through the control socket
  and `smbpasswd` on standard input (never on a command line), and are not
  checked for strength.
- **Network sharing needs Samba and the NFS server set up by hand.**
  Installing them and adding the include line to `smb.conf` is manual;
  `share list` and the web page only warn. The minimal OS image should
  ship both, configured.
- **Network sharing is not refused while clients are connected.** At stop,
  the shares are withdrawn from Samba and NFS and their connections closed
  before unmounting; a client in the middle of a copy sees it fail. Unraid
  behaves the same; a warning listing connected clients (`smbstatus`)
  before stopping would help.
- **A data disk cannot be emptied onto the others** (roadmap). To retire
  a disk, or free it for another use, the administrator must move its
  files by hand over SSH, which is slow and easy to get wrong (Unraid
  users reach for the *unBALANCE* plugin). Wanted: a consolidation that
  migrates all the data off one data disk onto the other disks of the
  array, from the web page (Array › *disk* › Empty this disk…) and
  `paritas empty <disk>`. The destination is configurable: any of the
  other data disks, or a chosen set of them, filled in order or by most
  free space, and honouring each share's allowed disks (a file stays on a
  disk its share may use, or the plan says why it cannot). Before
  anything moves, a plan checks that the files fit (space contingent:
  refused, naming the shortfall, if they do not), and shows what goes
  where. It runs in the background, between disk-to-disk copies of whole
  files that are verified before the source is deleted, preserving
  ownership, permissions, times and hard links; it pauses, resumes across
  restarts, skips files open for writing and retries them, and reports
  what it could not move. Through parity both ends stay protected
  throughout. Once the disk is empty, the user is offered to take it out
  of the array (fold-out, below) or keep it as an empty disk.
- **No backup of removable media** (roadmap). Getting a USB flash drive,
  external hard disk or CD/DVD onto the array means a client copying it
  over the network. Wanted: an integrated media backup: plug the medium
  into the server, and it appears under a *Backups* page (and `paritas
  backup`) with its label, size and filesystem; the administrator picks a
  destination share and folder and one of two forms:
  - a **compressed archive** (for example `tar` with zstd, or a raw image
    for discs and unknown filesystems), for cold storage that takes less
    space, with a checksum and a small manifest of what it holds;
  - a **directory** copy, for easy access through the shares, offered
    only when the medium's filesystem is simple and of a known format
    (FAT/exFAT, NTFS, ext*, ISO 9660/UDF), mounted read-only to copy.

  Each backup runs in the background with progress, verifies what it
  wrote, names itself by label and date, skips or reports unreadable
  files (discs with scratches: retries, then a list of what was lost),
  and notifies when done, after which the medium can be ejected from the
  page. Later: remembering a medium and backing it up again when plugged
  in, copying only what changed, and restoring an archive to a medium.
  The medium is never written to, and the boot stick is never offered.
- **A share's used space is not shown** (roadmap). Status shows the free
  space on the disks a share may use, not how much the share holds. Wanted:
  the share's size and file count on the Shares page, in total and per
  disk (as Unraid's *Compute* does), so the administrator sees where its
  data lies. A walk of the share's folder on each data disk (not through
  mergerfs) finds it, run on request and in the background: at idle I/O
  priority, one disk at a time, showing progress, cancelled when the array
  stops, and kept with when it was taken, so web polling never starts one
  and it does not wake spun-down disks unasked. XFS project quotas could
  give it at once later, at the cost of setting them up per share folder.
- **A share's files cannot be browsed from the web page** (roadmap). Only
  SMB or NFS clients see what a share holds. Wanted: a read-only browser
  under Shares › *share* › Browse: folders and files with size, modified
  time and the disk each is on (as Unraid shows), sortable, paged for
  large folders, with breadcrumbs for the path. It would list the share's
  folder on each data disk and merge them, as mergerfs does, so the disk
  is known. Paths must stay inside the share: no `..`, and symlinks shown
  but not followed. Downloading a file, and later renaming, moving and
  deleting (with confirmation), could follow, logged as other changes
  are.
- **Shares cannot be renamed** from Paritas; rename the folder on each
  disk with the array served, then restart.
- **mergerfs runs with `cache.files=off`.** Safe, but reads and writes go
  through FUSE without the page cache; `cache.files=auto-full` and FUSE
  passthrough (mergerfs 2.40 and kernel 6.9 have it) would be faster, and
  need measuring.
- **mergerfs is an outside dependency.** It is in Debian, but a missing
  binary only shows as a mount error per share. Checking for it at start,
  and the minimal OS image, will need to include it.
- **Removing a share needs it empty.** The web page could offer to delete
  its files, with a confirmation.

- **Filesystems are found by `blkid`.** A device whose contents `blkid`
  does not recognise counts as empty and can be formatted, which is why
  formatting asks to type the disk's name. Checking for data beyond
  signatures (non-zero blocks at the start and end) would catch more.
- **No erasing, checking or repairing from Paritas.** A device holding a
  filesystem must be erased with `wipefs` before formatting, and a
  filesystem that fails to mount must be checked by hand (`xfs_repair`,
  `btrfs check`, `e2fsck`) with the array served. The web page could offer
  both, with the array in a maintenance mode where nothing is mounted.
- **A failed mount is tried once.** A filesystem that fails to mount at
  start (or after formatting) stays unmounted, with the error in status,
  until the server restarts.
- **Fixed mount points and options.** Disks are mounted at
  `<root>/disk<N>` with `noatime` only. Per-disk options are not
  supported; for encrypted disks, see the next entry.
- **No array encryption** (roadmap). A disk pulled out, sent back under
  warranty or stolen gives up its files. Wanted: encryption of the data
  disks with LUKS2, as Unraid offers, chosen when formatting a disk (or
  for every disk when creating the array):
  - LUKS sits on each data slot's served device, under the filesystem, so
    parity is computed over the encrypted data. Parity then gives nothing
    away, and rebuilds, checks, adding and replacing disks work without
    the key. The design doc's promise that a data disk can be mounted
    elsewhere still holds, with `cryptsetup open` first.
  - The key is asked for when the array starts (on the web page, or
    `paritas start` from a terminal), and the array waits locked until
    it is given; it is kept only in memory. Optional unattended start
    from a key file or a TPM, with the trade-off stated: a key on the USB
    stick protects nothing if the stick goes with the disks.
  - One passphrase for the array, with a key slot per disk, changing it
    and adding a recovery key from the web page, and a warning that a
    lost passphrase loses the data.
  - Encrypting a disk that already has files means emptying it first:
    move the files to other disks, encrypt, then move them back. Paritas
    could guide that, one disk at a time.
  - AES with hardware acceleration (AES-NI, ARMv8 crypto) where there is
    some; status showing whether each disk is encrypted and unlocked.
- **Formatting holds a control request.** `format` answers when `mkfs`
  finishes, and a client gives up after 120 seconds. XFS, Btrfs and ext4
  (with lazy initialisation) format large disks in seconds, but a slow disk
  or an emulated device could take longer; the format would then go on
  without the client hearing the result.
- **Finding the programs that hold a disk scans `/proc`.** Saying who keeps
  a filesystem busy reads every process's open files; slow with very many
  processes, and memory mappings are not looked at.

- **The control API is root only and unauthenticated.** Access is decided
  by the socket's permissions alone, so `paritas web` runs as root (though
  sandboxed by its unit) just to read status. A separate read-only status
  socket, open to a `paritas` group, would let it run unprivileged.
- **The web certificate is self-signed.** Browsers warn about it, and
  users must check its fingerprint by hand, which few will. Getting a
  trusted certificate (ACME for a domain the user owns, or a local CA the
  user installs once) would avoid that. It is also not renewed or rotated,
  and changing the host name leaves it naming the old one.
- **No HSTS.** Over HTTPS the page does not send `Strict-Transport-Security`:
  with a self-signed certificate, pinning HTTPS in the browser would make a
  new certificate impossible to accept. Worth adding with trusted
  certificates.
- **HTTPS and HTTP share one port.** Plain HTTP to the HTTPS port is
  redirected, which needs a peek at the first byte; there is no separate
  port 80 redirect, so `http://nas/` without the port does not find it.
- **One web password, no users.** There is one administrator password, set
  from a shell. Several users, roles (a read-only user), or the system's
  own accounts (PAM) may be wanted. Changing the password does not end the
  sessions already logged in.
- **Web sessions live in memory.** Restarting `paritas web` logs everyone
  out; fine for one administrator.
- **The login rate limit is global.** Five failures a minute, from anyone,
  block logging in for everyone for that minute. Per-address limits matter
  once logging in over the network is possible.
- **Detaching has not been tried on real hardware.** Spinning down and
  detaching uses SCSI commands through `SG_IO` and the kernel's
  `device/delete`. It has been tested on the dev VM's virtual SCSI disk
  (detached, refused while held by device-mapper, found again by a
  rescan), which accepts the commands but has nothing to spin. It needs a
  test with a real SATA disk in a hot-swap bay, including that the disk
  actually stops.
- **The kernel may wake a disk it detaches.** Detaching flushes and stops
  the disk, then the kernel's own removal flushes it again, which on some
  SATA disks spins them back up briefly before the kernel stops them again.
  Detaching through the kernel alone, with its stop-on-removal settings
  (`manage_system_start_stop` and friends) turned on, would avoid the
  second flush.
- **Only SCSI and SATA disks can be detached.** NVMe drives (removed through
  their PCI device) and USB disks behind other drivers are refused, and
  rescanning asks only SCSI hosts (not the PCI bus) to look for new disks.
- **The old disk is found only if it can be identified.** The hot-swap step
  offers the member's own disk (by its superblock) or any unreadable disk.
  A dead disk that does not show up at all cannot be pointed out; recording
  each member's serial number and bay (see the chassis layout goal) would
  let the page say which bay to open.
- **"In use" is detected by an exclusive open.** The disk list marks a disk
  in use when the kernel refuses to open it exclusively; it names the
  devices built on it, but not the mount point of a mounted partition.
- **Unassigned disks show no health.** The disk list hides read-only loop
  devices and eMMC boot areas, and shows serial numbers and connections,
  but not SMART health (see also "Disks outside the array are not
  watched").
- **Replace sizes are checked approximately in the page.** It disables
  disks smaller than the member's data region, but the new disk also needs
  room for the metadata and partition table; a disk only slightly larger
  can still be refused by the server, with a clear error.
- **The web interface polls.** Every open page asks for status every 2
  seconds, and each request opens a connection to the control socket. Fine
  for a few viewers; events (server-sent events fed by the control API)
  would be cheaper and more immediate.
- **The web interface's script has no automated tests.** It was checked
  by driving headless Edge through the DevTools protocol (log in, replace,
  stop, log out) with a script kept outside the repository, and by
  screenshots. A browser test in the repository (with its own dependency
  on a browser) would keep it checked.
- **Health wording is in two places.** The CLI and the page each turn
  `spare_redundancy` and member states into words. The server could send
  the summary, so they cannot drift apart.
- **The control API has no events.** A client sees progress only by asking
  for status again; the web UI will want a stream of events (failures,
  progress, rebuild done). Requests that take time (none yet) would also
  need to report progress.
- **Two status views.** `status` shows the live state while `serve` runs
  and the on-disk state otherwise, in slightly different layouts (the live
  one lacks the clean-stop line and adds devices and dirty regions).
- **Stop waits for the server to exit by its process id.** `paritas stop`
  polls `/proc/<pid>`; a pid reused within the poll interval would make it
  wait in vain until the timeout.
- **`check` ignores Ctrl-C.** Interrupting it kills the process, leaving
  the array marked unclean (harmless for `--policy report`, which writes
  nothing, but the next start must look at the bitmap). It should stop
  cleanly between regions, as `run` does between steps.
- **Stopping `serve` needs a second request after unmounting.** A refused
  stop (Ctrl-C or `paritas stop`) is forgotten; it could instead wait for
  the devices to be unmounted. The first Ctrl-C also prints a message meant
  for `run` ("stopping after the current step").
- **Stopping takes up to one step.** In `run`, Ctrl-C stops after the current step,
  which covers 512 MiB; on slow disks that can take a minute. Steps could
  check for a stop request between chunks.
- **Resync cannot be interrupted.** After an unclean stop with a lost bitmap,
  resync covers the whole array and cannot be stopped part-way.
- **`scan` and `status` need root.** Run as a normal user, every disk is
  reported as unusable (permission denied). Say "run as root" instead.
- **"DATA LOST" wording for a new array.** If a data disk is missing before
  parity was ever built, status says data is lost. True, but a new array
  usually has nothing on it yet; the message should say what is lost and how
  to recover (for example, re-add the disk).
- **Settings are changed in dialogs.** Settings › System shows each group
  read-only, with an *Edit…* button that opens a form. Editing in place,
  with *Apply* and *Reset* buttons as Unraid's settings pages have, would
  save a click and show what is being changed beside what is set.
- **A disk's page shows no SMART attributes.** It shows the counts that
  matter and the health judged from them, but not the full attribute table
  Unraid shows, nor per-disk settings (spin-down, temperature limits).
- **States between two looks are not notified.** The server compares the
  array's state every 10 seconds, so a rebuild that starts and ends between
  two looks is told only as finished, and a disk that goes missing and comes
  back as quickly not at all. Events could be sent where they happen instead.
- **Notifications are sent once.** A destination that fails (mail server
  down, no network) is not retried, and the notification is not sent
  anywhere else; it is kept, and the failure shown. A retry with back-off,
  and a summary of what was missed, would cover short outages.
- **Mail and push TLS trust only the public authorities.** A mail server
  or self-hosted Gotify/ntfy with a certificate from a private CA cannot be
  used with TLS (only `--security none`, in clear). A setting to add a CA,
  or to trust a given certificate, is needed.
- **No digest or quiet hours.** Every notification is sent as it happens;
  a burst (a disk failing with many read errors) sends many. Unraid
  offers per-category choices; grouping, a daily summary, or rate limiting
  would help.
- **The demo sends nothing.** `paritas web --demo` records test sends as if
  they went, so delivery to real services is only checked on the VM (with a
  local catcher, not the real services).
- **Notifications and health history are written to the USB stick.** On
  the Paritas OS `/var/lib/paritas` is on the stick: each notification and
  each changed health reading rewrites or appends a small file. Small, but
  stick wear should be watched as more state lands there.

## OS image and USB stick

- **The clock is not written to the hardware clock.** Setting it from the
  web page sets the system clock, and at boot it is moved forward to the
  newest settings file on the stick or the release's build time; the
  board's own clock (RTC) is left wrong, and
  the time lost while the server was off is not regained. Writing the RTC
  (`RTC_SET_TIME`), or taking the time from the network (an NTP server on
  the LAN, or the browser at each visit), would keep it right.
- **Array disks do not show their connection or serial.** The Unassigned
  disks list shows each disk's serial number and connection, marking USB 2
  links as slow; the array's own disks (Storage, and each disk's page) do
  not yet, though a slow link matters most there: a parity check or
  rebuild runs at the speed of the slowest disk. A warning on the
  Dashboard when an array disk is on a USB 2 link would help.
- **Disks cannot be set to spin down.** Nothing sets a spin-down time
  (`hdparm -S`) or shows whether a disk is spun down; the server no longer
  reads the disks every 2 seconds while the array is stopped (it reuses
  what it read until a disk changes), but a setting per disk, as Unraid
  has, would save power on servers that sit idle.
- **UGREEN front-panel LEDs, fans and bay numbers.** On the DXP models
  the disk and network LEDs are driven over SMBus (I2C address 0x3a on the
  Intel i801 bus) and the fans by an ITE IT8613E. Paritas leaves both as the
  firmware set them. Driving the LEDs from paritasd through `i2c-dev` (no
  extra kernel module, so the signed kernel is kept) would show each bay's
  state and light a failed disk's bay; reading the fans (it87) would show
  them on the Dashboard; and naming disks by bay ("bay 3") would help
  replace the right one. Needs a unit to test, as does whether the BIOS
  watchdog must be turned off.
- **Wi-Fi cannot be used.** The image has Wi-Fi drivers and firmware
  (Realtek RTL8852BE and others) and the regulatory database, but nothing
  to join a network: no wpa_supplicant or iwd, no country setting, and no
  page for it. A Wi-Fi panel on Settings › System would make boards
  without a wired link usable.
- **USB-C controllers on NVIDIA cards are not managed.** Debian's kernel
  builds neither `i2c_nvidia_gpu` nor `ucsi_ccg`, and its signed kernel
  loads only Debian's modules, so the USB-C port of a GTX 16xx/RTX 20xx
  card works as USB but reports no roles or power. Only a kernel of
  Paritas's own (signed with its own key) would fix this.
- **Hardware support is checked by PCI ID only, at build time.** Devices
  on USB (network adapters, SATA bridges), and the system's own report
  of devices without a driver, are not covered. A Settings › Hardware
  page listing every device with its driver (or "no driver"), and a
  warning when a device has none, would show gaps on real systems.
- **All firmware is copied to RAM.** The system runs from RAM, so the
  graphics firmware for GPUs a server does not have still takes memory
  (adding the Intel, AMD and NVIDIA graphics firmware grew the system
  from 236 to 320 MB, and the initrd, which copies GPU firmware too, from
  57 to 103 MB). Loading the root file system from the stick instead of
  RAM, keeping GPU firmware out of the initrd, or firmware on demand,
  would spare small boards.
- **The IPv4 link-local address changes at every boot.** networkd picks
  it from the machine ID, which is made new at each boot (the system runs
  fresh from RAM), so the 169.254.x.x address differs each time (seen on
  the ZimaBoard). Keeping the machine ID on the stick, or setting
  `IPv4LLStartAddress=` from the MAC address, would keep it stable.
- **Edge and Chrome refuse `paritas.local` with only an IPv6 link-local
  address.** Cabled straight to a computer whose port has a fixed IPv4
  address (not 169.254.x.x), the server is reachable only by its IPv6
  link-local address, which browsers will not open by name or literal. A
  DHCP server on the server for such direct links (as some appliances
  offer), or announcing the IPv4 link-local address over mDNS only, would
  help.
- **Finding a page searches names, not settings.** The side menu's
  *Find a page* box matches page names and a few keywords each (typing
  "ssh" finds Settings › System), but not the settings on the pages, and
  opens the page rather than the setting. Indexing each setting, and
  scrolling to and highlighting it, would make it a real settings search
  (as macOS and UniFi have).
- **Menu markers show what the status poll knows.** The side menu shows
  the array's state, a parity check's progress and unread notifications,
  but the count of unassigned disks only once that page has been opened
  (listing the disks reads them, so it is not polled from other pages), and
  nothing for the Shares or Users pages.
- **Getting started cannot be dismissed.** The Dashboard's *Getting
  started* panel stays until every step is done: an administrator who
  wants no notifications sent, or no shares (using the disks over SSH
  only), sees it for good. Wanted: a *Dismiss* button on the panel, and
  *Skip* on each step that is optional (notifications, a share), each
  asking nothing more. Kept on the server, not in the browser, so it
  stays gone on every computer, and with a way back (*Show Getting
  started* on the Dashboard, or under Settings › System). Its first step,
  choosing the password, is now always done by the time the Dashboard
  can be seen (nothing shows before logging in), so it can go from the
  list.
- **The Dashboard is fixed.** Its parts cannot be moved, hidden or added
  to (Synology and UGREEN let widgets be chosen), and it shows no history
  (network or disk throughput, CPU, memory).
- **A disk with another OS on it is only "has data".** The ZimaBoard's
  eMMC holds Home Assistant OS; it is refused as an array disk without
  `--force` like any disk with data, but naming what is on it (an OS, by
  its partition labels) would make the warning clearer.
- **`paritas-usb` is Linux only.** Most people write their first stick
  on Windows or macOS, where only the raw image works, through Rufus,
  Etcher or `dd`, which cannot keep settings when updating. A Windows (and
  macOS) build, ideally with a simple window, matters most here. It should
  also offer the releases published on GitHub (downloading and checking
  the chosen one), besides a zip or folder already downloaded.
- **No update from the running system.** `paritas-usb update` refuses a
  mounted stick, so updating means shutting down and moving the stick to
  another computer. Planned: the web interface's update page lists the
  releases published on the project's GitHub Releases (with their notes),
  downloads the chosen one, checks it, and replaces `paritas/` on the
  stick in place, keeping the previous release for a fallback boot entry
  (as Unraid keeps `previous/`). For a server without internet access (or
  when GitHub cannot be reached), a release downloaded by hand, with its
  checksum checked, can be uploaded to the page instead.
- **Releases are not checked, or published.** Neither the build nor
  `paritas-usb` produces or checks a checksum or signature, and nothing
  publishes releases yet. Each GitHub release should carry the zip, the raw
  image, a `SHA256SUMS` file and a signature over it, and the tool and the
  updater should refuse a file that fails the check.
- **The build is not reproducible.** Package versions and file times
  depend on the day it runs. Pinning a Debian snapshot and setting
  `SOURCE_DATE_EPOCH` would make the same commit produce the same image.
- **No legacy BIOS boot, no arm64.** Only UEFI x86-64 boots. Older servers
  without UEFI need a BIOS boot loader (GRUB's `i386-pc` or syslinux) on
  the stick; arm64 boards need their own build.
- **The console logs in as root without a password until one is set.**
  The web page warns, but a new system is open at its keyboard until
  then. A first-boot setup (asking for the web and root passwords on the
  console, or in the web page before anything else) would close that gap.
  `passwd` on the console still works, but lasts only until reboot.
- **A network change cannot lock you out safely.** A wrong fixed address
  or gateway set from the web page takes effect at once, and is kept; the
  only way back is the console, or editing `config/network/` on the stick
  in another computer. Routers' approach would help: apply, then go back
  by itself unless the change is confirmed from the new address within a
  minute.
- **Only one fixed address.** The network settings cover DHCP, or one
  address (IPv4 or IPv6) with a gateway and DNS servers on one interface.
  Bonds, bridges (for VMs), VLANs, several addresses, jumbo frames and
  IPv6-only setups need systemd-networkd files written by hand in
  `config/network/`, and the page does not show them.
- **The host name reaches SMB clients late.** Samba is reloaded, but
  clients that cached the old NetBIOS name, and Windows' network browsing,
  can take minutes to catch up; avahi (`<name>.local`) is restarted at
  once.
- **No time servers setting.** The clock is set by `systemd-timesyncd`
  from Debian's NTP pool; a local time server cannot be chosen from the
  page.
- **Logs are lost at reboot.** The journal lives in RAM. An option to keep
  logs on the array or a pool, send them to a syslog server, or save the
  last boot's log to the stick at shutdown (Unraid's "mirror syslog to
  flash") would help find what went wrong.
- **The stick is not watched or backed up.** If it fails, the settings
  are gone unless backed up by hand. The system should warn about stick
  write errors, and keep a backup of `config/` (on the array, or
  downloadable from the web page). How much it is written is not measured
  yet either.
- **Settings on FAT have no permissions.** Every file in `config/` is
  root-only by mount options, so no service other than root can own a file
  there. Fine for now; a service running as another user would need its own
  place.
- **Firmware is limited** to `firmware-linux-free`, Realtek's and the
  graphics firmware (Intel, AMD, NVIDIA). Common NICs and HBAs need more
  (`firmware-misc-nonfree`, `firmware-bnx2x`, `firmware-qlogic`), at some
  cost in image size.
- **Software emulation only in tests.** The dev VM has no nested
  virtualization, so the boot test runs QEMU without KVM (still under a
  minute per boot). Boot problems specific to real firmware (USB hubs,
  slow sticks, Secure Boot with enrolled keys) need the hardware tests.
- **The stick's partition holds only two systems.** The image's FAT
  partition is sized for twice the system files plus 256 MiB (896 MiB
  today), whatever the stick's size: on the 15 GB test stick, the running
  system, the previous one kept as a fallback and a new one (416 MiB
  each) do not fit, so an update must delete the fallback first, and
  stays without one until it is done. The USB tool could make the
  partition fill the stick (or a few GiB), as Unraid's tool formats the
  whole stick, or first boot could grow it; the updater should check for
  room before downloading.

## Code

- **The independent parity checker** (`tools/verify-parity.py`) and the
  ublk failure tests (`tools/vm-tests/`) are run by hand. Make them part of
  an automated test run on the VM.
- **Bad sectors that a rewrite fixes are not tested on real devices.**
  device-mapper's `dust` target simulates them, but Debian's kernel does not
  include it, so `tools/vm-tests/bad-sector-test.sh` covers only sectors
  that stay unreadable; the usual case is covered by unit tests. A kernel
  with `CONFIG_DM_DUST` (or the module built separately) would close the gap.
- **Test binary location on the VM.** The VM tests run whichever `paritas`
  is first in root's `PATH` (`/usr/local/sbin` there); a copy installed
  elsewhere is silently ignored. The scripts should take the binary as an
  argument, or check its version.
- **`serve.rs` has no unit tests.** It needs root and the ublk driver, so it
  is tested on the VM only.
- **UUID parsing** lives in the CLI; it belongs in `paritas-core` as
  `FromStr` for `Uuid`.

## Far off

- **No scale-out** (the last on the roadmap). One storage pool spread
  over several servers (GlusterFS, Ceph, or mergerfs over network
  mounts). It would change what Paritas is: per-disk filesystems with
  parity, in one box. Working with such a cluster (as a client, or as a
  storage node exported to it) would come before building one.

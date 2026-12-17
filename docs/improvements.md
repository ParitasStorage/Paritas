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

**1. Now: data safety.** Nothing open. Power cuts under load passed on
the test board: seven on 2026-12-16 (including one during the resync at
start and four during a parity check), then a series of 80 overnight
(writes to the user share and an eMMC disk, a parity check running in 29,
every file verified after each, and a full check at the end without a
mismatch). What is left of that is *Power cuts were tried on one board
only*, below.

**2. Before a first release:** what a user expects of any NAS on day one.

1. *No release is published yet.* The updater, signing and the release
   script are done; the first release needs publishing, and the
   repository making public.
2. *Spinning down has not been tried on a real hard disk*, with
   *Detaching has not been tried on real hardware.* Power, heat and noise;
   the main reason to choose an Unraid-style array over RAID.
3. *Notifications are sent once*, and *Every start repeats its
   notifications.* Alerts must arrive, and must not drown.
4. *Logs are lost at reboot.* After a crash there is nothing to look at.
5. *Notifications and health history are written to the USB stick.*
   Wear on the one device the system boots from (parity check records
   too, every 10 seconds while one runs).
6. *The console logs in as root without a password until one is set*,
   *No HSTS*, and *The login rate limit is global.* Cheap security
   basics.
7. *A server that dies takes the shares with it.* It now recovers by
   itself within a minute; ublk recovery would make it invisible.
8. *A network change cannot lock you out safely.* A wrong address on a
   headless box needs a monitor and keyboard to fix.
9. *Firmware is limited.* Common server NICs and HBAs must work out of
   the box.

**3. Soon after:** expected features, and polish.

- Disks: *A member written to elsewhere is not noticed*, *Parity in doubt
  is recomputed only at a start*, *A data disk cannot be emptied onto the
  others*, then *Disks are added only with the array stopped, and none can
  be taken out*
  (emptying a disk and folding it out together retire a disk), *A
  replacement disk's extra space is unused*, *Array disks do not show
  their connection or serial*, *No schedule for SMART self-tests*, *Disks
  outside the array are not watched*, *Some missing disks are not
  tracked*.
- Shares: *A share's used space is not shown*, *A share's files cannot be
  browsed from the web page*, *No high-water allocation*, *Keeping
  folders together is all or nothing*, *Shares cannot be renamed*, *SMB
  permissions are share-wide*.
- Checks: *A parity check's findings name bytes, not files*,
  *Corrections trust parity*.
- Web: *One web password, no users*, *The web certificate is
  self-signed*, *The web interface polls*, *The web interface's script
  has no automated tests*, *The chassis view places disks in order*.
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

- **A member written to elsewhere is not noticed.** Member partitions
  are now read-only in the kernel (a udev rule while the disks are
  present, and Paritas whenever it opens them), so nothing on the server
  writes under parity by mistake. Not covered: a disk taken to another
  computer and mounted there, or an administrator who clears the flag
  (`blockdev --setrw`). Paritas could notice at start: keep each data
  disk's filesystem identity at a clean stop (XFS's and ext4's superblock
  fields that a mount changes: mount count and time, log position) and,
  if one differs, resync that disk's parity in full, as when the dirty
  bitmap is lost, saying why. Related: design doc §11, open question 3.
- **Partitions are writable for a moment when udev remakes them.**
  Closing a member disk that was open for writing (at a stop) makes udev
  look at it again, and it can re-read the partition table: the new
  partition devices are writable until Paritas's udev rule marks them
  read-only, a moment later. Something mounting one in that moment would
  mount it writable (the boot test met it, as a flaky check). Marking
  the partitions read-only from the kernel's side, or keeping the disk
  open while stopped, would close it.
- **A damaged primary GPT hides the partitions.** The Linux kernel does not
  fall back to the backup GPT, so a disk with a damaged primary table has no
  partition devices until Paritas repairs it at array start. Consider
  repairing on `scan` too, or offering a repair command.
- **Folded-out disks keep their old superblock.** After a fold-out, the
  removed disk still carries the array's superblock and shows up as
  "foreign" at the next assembly. It should be marked as removed (or its
  metadata wiped, keeping the filesystem).
- **The read error budget is simple.** A member is failed after 20 corrected
  read errors since the array started. md's budget decays over time; and
  the counts are lost at stop, rather than kept with the disk's health
  history (see the disk health monitoring goal).
- **The I/O deadline is fixed, and costs a little.** A read, write or
  flush to a member with no answer in 60 seconds fails the disk (see
  `crate::deadline`), for every disk alike: not a setting, and not
  learned from how the disk usually answers (a disk behind a port
  multiplier, or spinning up once spin-down exists, may need longer). To
  give up on a request, each one runs on a worker thread with its own
  copy of the buffer: about 5 µs more per request, which is nothing on
  hard disks but measured 20–40% fewer operations per second on RAM-backed
  test disks, so fast SSDs would feel it. A request given up keeps its
  thread and buffer until the kernel ends it; one that never ends holds
  them until a reboot. I/O outside the array (`smartctl`, `blkid`,
  mounting, the stick) has no deadline.
- **A disk that hung is not taken back when it answers again.** It is
  failed like any other and must be replaced or re-added, with a
  rebuild, even if it was only a long stall (see *A disk that comes back
  is taken back only at a start*).
- **The write retry budget is simple.** As for read errors: 10 failed
  writes since the start fail a disk, never forgotten until a stop, and
  the count is not kept with the disk's health history.
- **The lost-bytes record is small and sticky.** It holds up to
  680 ranges in all (one 16 KiB block per disk, two copies); a
  rebuild that would need more stays stopped at that place, as before.
  Replacing or trusting a disk keeps its record: only writes clear it, so
  a disk replaced again still lists bytes as lost that a later rebuild
  may have been able to give back. `paritas lost` finds files with
  `fsmap` (XFS and ext4), not on Btrfs (`btrfs inspect-internal
  logical-resolve` could), and the web page shows only how much is lost,
  not which files.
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
- **Block size can change.** The devices report the largest member logical
  block size at start. `replace` refuses a disk with larger blocks, but
  nothing records the size: an array created from mixed disks, or whose
  only 4 KiB-sector disk is missing at start, gets a different size, which
  some filesystems will not mount. Record a fixed size per array at creation.
- **Catching up comes before everything else.** While disks found again
  are brought up to date, or a resync runs after an unclean stop (both
  in the background now), rebuilds, folds and checks wait. A rebuild of
  another disk that failed meanwhile waits for the resync, which is
  usually right (it needs parity right) but can be long after a crash
  with the bitmap lost.
- **A stop during the resync counts as unclean.** The regions not yet
  resynced keep their marks and the next start finishes them, but its
  notification says again that the array was not stopped cleanly.
- **Only a disk that appears again is taken back.** While the array runs,
  a missing disk is taken back when it appears (a new `diskseq`: plugged
  in again, or found again after a bus reset), as md re-adds a disk only
  when it is added again; a disk that failed and stayed attached is left
  alone, so that a failing disk is not tried again and again. A disk that
  was missing for a reason that went away without it disappearing (a
  device-mapper table resumed, a cable that never dropped the link) is
  taken back only at the next start. On kernels without `diskseq` a disk
  re-plugged under the same name between two looks is missed.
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
- **Power cuts were tried on one board only.** Seven cuts through a
  smart outlet on the test board (USB sticks behind a hub, and its eMMC),
  under load: every finished file read back exactly, the regions being
  written were resynced at start, and a parity check under way went on
  where it was. Not tried: SATA disks with their write caches on, a VM
  with its host's caches off, and many cuts in a row (a script could run
  hundreds through the outlet overnight). The test USB sticks may not
  honour flushes as disks do.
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

- **No schedule for SMART self-tests.** They are started by hand only;
  Unraid users often run an extended test monthly. A schedule per disk (or
  all disks, one at a time) would catch failing sectors before a rebuild
  needs them.
- **Temperatures between health readings are not kept.** The disk page
  charts temperature and the problem sector counts over time, but a
  reading is only kept when the state or a count changes, or once a day,
  so the temperature chart shows one point a day.
- **Health is only read every 30 minutes.** A disk getting worse is told
  at the next reading, and nothing reads the disks of a stopped array
  unless asked (`paritas health`), so none are told then.
- **Health limits are global.** Temperature limits are per kind of disk
  (hard disk, SSD), not per disk, and the attributes watched are fixed.
- **Disks outside the array are not watched.** Unassigned disks' health
  shows on their page, read when it lists them, but nothing reads them on
  a schedule or notifies when one gets worse, and the boot drive is only
  read by `paritas health <disk>`.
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
- **A check slows down by a fixed share.** While the shares are busy (a
  read or write in the last 2 seconds) a check takes at most about a
  fifth of the disks' time, at full speed otherwise. Neither the share
  nor the window can be set, and a check cannot be kept to quiet hours.
  How much file I/O it still costs on the board is to be measured.
- **A check's estimate is not in its notifications.** `paritas status`,
  Storage › Parity check and the side menu's tooltip show the time left
  and when a check should end, from its recent speed (smoothed over a few
  minutes, not counting pauses and waits). The notification a scheduled
  check sends when it starts cannot say yet, and none follows once it is
  known; the history could also compare a check's duration with the
  last ones.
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
- **Spinning down has not been tried on a real hard disk.** The server
  spins idle disks down (`paritas spin-down`), but the test board has only
  USB flash sticks and an eMMC, which refuse the command (the sticks
  answer ATA PASS-THROUGH with ILLEGAL REQUEST, the eMMC takes no SCSI
  command at all: each is reported once and left spinning), and the dev
  VM's disks are virtual. A SATA disk, on a SATA port and in a USB enclosure, must be seen
  to stop (the drive's power mode, `smartctl -n standby`), to stay
  stopped while the server runs (nothing of Paritas's own reads it: the
  health reading, the status, the stick backups), and to spin up for a
  read with no error reaching the filesystem.
- **A slow flash stick is warned about as if it were failing.** In 80
  power cuts on the test board, the parity stick (a USB flash stick, its
  write cache off) took over 10 s for a few requests in 18 of them, while
  writes and a parity check ran at once, and each time "Parity P is
  answering slowly" suggested checking its health and cable. The limit
  could follow what the disk usually takes, or the warning could wait
  for it to happen again outside heavy writes.
- **A disk that refuses to spin down is told about at every start.** The
  refusal is remembered only until the server restarts, so a server of USB
  sticks sends one notice per disk after each boot. It could be kept with
  the disk's serial, and told again only if the disk changes.
- **Disks spin down only while the array runs.** With the array stopped,
  nothing spins its disks down, nor unassigned disks, which Unraid also
  spins down.
- **The spin-down state is the server's own.** A disk counts as spun down
  from the command until its I/O count moves; one woken by something that
  is not counted (a `smartctl` run by hand) still shows as spun down. The
  drive's power mode could be asked (CHECK POWER MODE), on disks where that
  does not itself wake them.
- **New ext4 disks are busy for a while.** ext4 zeroes its inode tables in
  the background after formatting (`lazy_itable_init`), which keeps a new
  disk from spinning down until done; formatting with
  `lazy_itable_init=0` (slower to format) or XFS avoids it.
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
  each member's serial number and bay (see *The chassis view places disks
  in order*) would let the page say which bay to open.
- **"In use" is detected by an exclusive open.** The disk list marks a disk
  in use when the kernel refuses to open it exclusively; it names the
  devices built on it, but not the mount point of a mounted partition.
- **The web interface polls.** Every open page asks for status every 2
  seconds, and each request opens a connection to the control socket. Fine
  for a few viewers; events (server-sent events fed by the control API)
  would be cheaper and more immediate.
- **The web interface's script has no automated tests.** It was checked
  by driving headless Edge through the DevTools protocol (log in, replace,
  stop, log out) with a script kept outside the repository, and by
  screenshots. A browser test in the repository (with its own dependency
  on a browser) would keep it checked.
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
- **No per-disk settings.** A disk's page shows its full SMART attribute
  table, but not settings of its own as Unraid has (spin-down delay,
  temperature limits); the limits are the same for every disk.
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
- **The boot hold is not a setting.** Whether a disk missing at boot
  holds the start (`serve --if-disks-missing hold`) is chosen in the
  systemd unit only; the web page could offer it (Unraid's "start array
  automatically" and its check for missing disks), and how long the boot
  waits for disks (`--wait 120`).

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
- **Finding a setting knows only labelled ones.** *Find a page* also
  lists the settings on the pages (each field's label and each panel's
  heading) and opens one, scrolled to and highlighted; a setting with no
  label of its own, such as a share's options inside its dialog, is not
  found.
- **The unassigned disk count shows once its page has been opened.** The
  side menu counts shares and users and shows the array's state, a parity
  check's progress and unread notifications, but the count of unassigned
  disks only once that page has been opened (listing the disks reads
  them, so it is not polled from other pages).
- **The chassis view places disks in order.** The Dashboard's chassis view
  fills its bays with the data disks, then parity, in order; it does not
  know which bay each disk is really in. Letting the administrator assign
  each disk (by serial number) to a bay, with empty bays left where they
  are, would make the drawing true and let replacing a disk say which bay
  to open. The chassis is also only a grid of bays: shapes such as a
  4-bay tower with a 2.5" slot, or a rack front with drives in columns,
  are not drawn.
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
- **Stick backups stay on the server.** They are on every data disk now,
  but a fire, a theft or a lost array takes them all. Sending one off the
  server (by email, or to a share of another machine) would keep one
  safe; a downloaded copy is the only one today.
- **A backup cannot be uploaded to restore it.** The web page restores
  only backups it finds on the array's disks; a downloaded one is
  restored with `paritas system restore FILE` on the server, or written
  with a new stick (`paritas-usb write --config`, which takes the
  unpacked folder, not the archive itself).
- **Restoring needs a restart, and replaces everything.** The settings
  are put on the stick and used at the next start; until then the
  running system has a mix (the web password and shares change at once).
  A restore cannot pick parts of a backup (only the users, or only the
  shares).
- **No release is published yet.** `tools/release/publish.sh` publishes
  a signed build on GitHub, and the updater reads GitHub's release list;
  nothing is published, and the repository is private, so the list cannot
  be read without a token. Until then, updates are installed from a zip.
- **The release key lives on the dev VM.** It was made there
  (`~/.paritas-release/paritas.key`, no password, so builds can sign by
  themselves): it should be kept offline, or in CI's secrets, with a
  backup, and the build should sign in CI rather than on a desktop.
- **The boot loader is replaced in place.** An update copies the release's
  `EFI/` files over those that differ (written beside, then renamed): a
  power cut at that moment can leave the stick unable to start. They
  change rarely; Debian's shim and GRUB updates (Secure Boot revocations)
  will. A second copy of the boot loader, or writing it only when it
  changed and with the user told, would narrow it.
- **A new version that hangs is not restarted.** A failed update falls
  back to the previous version at the next start, which happens by itself
  only if the kernel panics (`panic=30`); a system that hangs in user
  space waits for someone to restart it. A hardware watchdog (most boards
  have one), armed until the new version is up, would restart it.
- **A release is held in memory while it is installed.** A download or
  an upload (about 440 MB) is kept in `/var/cache`, in the RAM that holds
  the whole system, until it is on the stick: a server with 2 GB has room,
  but little to spare. Unpacking straight from the download onto the stick
  would need none, at the cost of checking the signature only after.
- **New releases are not announced.** Nothing checks for a newer release
  by itself: the update page lists them when opened. A daily check, with
  a notification and a mark in the side menu, as Unraid does.
- **An older version may not read newer settings.** Going back to the
  previous version (a failed update or a rollback) keeps `config/` as the
  newer version left it. Settings files have no format version yet, so a
  version cannot tell it is reading settings from a newer one.
- **The stick's wear is not followed over time.** Bytes written since boot
  are shown (`paritas system stick`), but not kept across boots, so a
  stick written heavily cannot be told from one written little.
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

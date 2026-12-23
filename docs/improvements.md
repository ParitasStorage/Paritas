# Areas for improvement

A running list of things noticed during development that should be improved
later. Each entry says what was seen and why it matters. Remove an entry when
it is done (the commit that does it should say so).

## Priorities

The order in which these are worked through, for all three repositories, is in
[the roadmap](https://github.com/ParitasStorage/ParitasOS/blob/main/docs/roadmap.md),
which names entries by their titles below. It ranks what can cost someone their
files first, then what cannot be changed once the beta (0.9.9) is out, then what people
meet in their first week. An entry not named there comes later. A new entry that
can lose files goes to the next milestone, whatever else is in it.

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

- **A member written to elsewhere is noticed by its superblock only.**
  Member partitions are read-only in the kernel on the server, and a data
  disk written to in another computer while the array was stopped is
  noticed at the next start (its filesystem superblock differs from the
  fingerprint kept at the clean stop: see `paritas serve`), which rewrites
  parity from the data. Not covered: writes that do not touch the
  superblock (`dd` to the partition, or a filesystem other than XFS, ext4
  and Btrfs), a disk written to after an unclean stop (no fingerprint is
  kept then), and an administrator who clears the read-only flag on the
  server itself (`blockdev --setrw`). Until the rewriting check passes a
  place, a disk failing would be rebuilt wrong there. Related: design doc
  §11, open question 3.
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
  recomputed at the first start with every data disk back. A disk
  replaced meanwhile is rebuilt from that parity: those places are kept
  and told (`paritas lost` lists the files there, until `--checked`). Not
  yet:
  - A disk brought back while served, whose changed parts are rebuilt
    from that parity, is not marked so (which parts were rebuilt is not
    kept), nor is a replacement rebuilt by `paritas replace` without the
    server. The web page shows how much is in doubt, but cannot list the
    files or mark them checked.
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
- **A replacement disk's extra space is unused.** A *missing* member replaced by a
  larger disk gets a data region of the old size (design doc §7.1). Changing a disk that
  is in use takes all of it (`paritas swap`, 2026-12-23); a disk replaced by a larger one can
  be used in full only by changing it again. The rebuild could take the new size as well: the
  engine allows it for parity.
- **Changing a disk is a first version** (added 2026-12-23), tried on the boot test's virtual
  disks. Not there:
  - Going on after a restart: the copy begins again, which for a 12 TB disk is a day. The place
    reached could be kept on the new disk itself, with the dirty regions of the time since.
  - If the old disk fails before the end, what was copied is thrown away, and a rebuild
    starts from nothing. It could go on from the place reached.
  - Several at once; a whole array moved to larger disks in one go.
- **A refused `add` opens the array first.** With the server running, the
  array is stopped; `add` starts it to check the disk, then stops it
  again, even when the disk is too large (the generation goes up by two,
  and the members' partition tables are read again). The size and slot
  checks could use the superblock the server already read.
- **A missing member's row lags its catch-up.** When a missing disk comes
  back while served, the health line says it "is back and being brought
  up to date", while its row still says `not present … missing` until the
  catch-up ends (seconds for a short absence, longer after many writes).
  The row should say what the health line says.
- **Disks are added only with the array stopped.** Adding a data disk stops
  the shares while the array restarts (as in Unraid); serving a new slot
  while running would avoid that. Taking one out does not stop it (added
  2026-12-22), but a parity disk cannot be taken out, and the device of a
  disk that was stays until the array stops.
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
- **No Mirror Backup** (roadmap; called "No replication to another server"
  until 2026-12-23). A parity array survives a failed disk, not a lost
  server (fire, theft, a power surge, a mistake deleting files), and nothing
  copies a Paritas server's data to another by itself. Wanted: a share, or a
  folder of it, kept on another Paritas server on a schedule: one's own at
  another place, or a friend's, each keeping the other's (HexOS has this as
  *Buddy Backup*).

  What is there already, and is not it: *File Transfer* copies what is
  ticked once, by hand, to any computer with SSH, FTP or SMB, and keeps no
  versions; *Remote Access* (Tailscale) lets two servers in different homes
  reach each other without opening a router. Mirror Backup would use both:
  the copying of the first, over the network of the second. New is all that
  follows:
  - The two servers paired once, from the web page, by exchanging keys
    over HTTPS (not the web password); the copy runs over SSH with that
    key, limited to receiving replicas. A code one person reads to the
    other, and nothing to know of keys or addresses.
  - **Encrypted before it leaves**, always to a server of someone else's,
    and by choice to one's own: contents and names. The friend sees how much
    room it takes and when it last came, and cannot open it. The key is made
    here, never sent there, and has to be kept somewhere else than this
    server (printed, or in a password manager): the page insists on it, as a
    copy without its key is worth nothing once this server is gone.
  - The friend chooses how much room to give, and may pause or end it.
  - Each mirror: which share or folder, to which server and share,
    how often (hourly, nightly, weekly, or a time window so it runs at
    night), and how much bandwidth it may use.
  - The first copy, which can take weeks over a home's upload, made with the
    two side by side or on a disk carried there.
  - Incremental: only what changed is sent, taken from a share's snapshot
    so that files in use are whole (*No Share Snapshots*), with
    deletions either copied or kept on the other side for a chosen time,
    so a file deleted by mistake, or encrypted by ransomware, is not lost
    on both at once. Versions kept on the receiving side for a chosen
    number of days.
  - A history (when, how much, how long, what failed) and a notification
    when one fails or has not run for too long; status in `paritas
    status`, the web page and SNMP.
  - Restoring: a folder, a file or the whole share, from any kept version,
    back to the first server or to a new one (with the key).
  - Checking now and then that what is there can be read back, without
    fetching all of it.
  - Either direction, and one server receiving from several.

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
  under load, then 80 in a row overnight: every finished file read back
  exactly, the regions being written were resynced at start, and a
  parity check under way went on where it was. Not tried: SATA disks with
  their write caches on, and a VM with its host's caches off. The test
  USB sticks may not honour flushes as disks do.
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

- **A larger data disk's extra space waits for larger parity** (added
  2026-12-21). A data disk larger than the smallest parity disk is added, but only that much
  of it is used; the rest stays unpartitioned. Once parity is on larger disks (*Change…*), the
  data region and its filesystem could be grown into the rest: `paritas grow <disk>`, zeroing
  the new part first, as when a disk is changed.
- **Assign Disks offers two parity disks** (added 2026-12-21). The format
  and `paritas add --parity` take up to six parity rows; the page, like
  Unraid, stops at Q. Taking a disk out of the array (folding it out) and
  moving parity to a larger disk are not on the page either: the format
  has the fold-out state, but no command uses it yet.
- **The boot stick is hidden from the disk lists by its mount at /boot**
  (added 2026-12-21). On the Paritas OS that is the stick; on a Debian
  system with a separate `/boot` partition, the system disk is hidden
  from Unassigned disks for the same reason (it is in use anyway). If the
  stick is not mounted (it failed or was pulled), it shows up as an
  ordinary disk until the next start.

- **The diagnostics report's redaction is by rule, not by understanding**
  (added 2026-12-20). Settings and status keep only fields known to be
  safe, which errs on hiding; free text (logs, the kernel's messages) is
  scrubbed of the values hidden from the settings and of what looks like
  an address, a serial number, a key or a file name below a share. A name
  a program writes in its own words (a person's name in an SMB client's
  machine name, a folder path outside `/mnt` and `/home`, a host under a
  domain not in its list) can still slip through; the page and the
  command say to read it before posting. It is one text file, read whole
  into memory (a few hundred KB at most, each section cut to its last
  256 KB). Ideas: a list of words to hide, typed on the page; a check
  against the names of shares' top folders.
- **The Hardware pages are read, not watched** (added 2026-12-20). They
  are read when opened and on *Refresh*: the kernel log does not follow
  new messages, sensors are not charted over time, and nothing warns
  of a device without a driver or a sensor running hot. Sensors need
  their driver: on boards whose chip Linux does not detect by itself
  (some ITE and Nuvoton chips), none are shown. Disks' own temperatures
  are on their pages (SMART), not here.

- **Scheduled self-tests are for the array's disks only** (added
  2026-12-22): not the cache's, nor unassigned ones. All share one interval,
  and only extended tests are scheduled. Not yet seen run on a real disk by
  the schedule: the test board's disks report no self-tests.
- **Temperatures between health readings are not kept.** The disk page
  charts temperature and the problem sector counts over time, but a
  reading is only kept when the state or a count changes, or once a day,
  so the temperature chart shows one point a day.
- **Health is only read every 30 minutes.** A disk getting worse is told
  at the next reading, and nothing reads the disks of a stopped array
  unless asked (`paritas health`), so none are told then.
- **Health limits are global.** Temperature limits are per kind of disk
  (hard disk, SSD), not per disk, and the attributes watched are fixed.
- **Disks outside the array are watched while it runs only** (since
  2026-12-22, with the array's own): not while it is stopped, and their
  health has no history.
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
- **A check slows down by a fixed share.** While the shares are busy (a
  read or write in the last 2 seconds) a check takes at most about a
  fifth of the disks' time, at full speed otherwise. Neither the share
  nor the window can be set, and a check cannot be kept to quiet hours.
  How much file I/O it still costs on the board is to be measured.
- **A rebuild shows no speed or time left.** `paritas status` gives a
  parity check's speed and time left, but a rebuild only its percentage
  (`rebuilding 37.6%`); the speed is only in the journal. A rebuild is
  when the array is least protected, so how long that lasts matters most
  then. The journal also gets a progress line every 3 seconds, about 1,200
  lines an hour (about 800 for a 58 GB parity disk rebuilt at 25 MB/s on
  the test board); one a minute, plus the start and end, would do.
- **A replaced disk still calls itself a member.** Once replaced, the old
  disk keeps its superblock: `paritas scan` lists it as `parity P active
  gen 2505` beside the array's real parity P (test board, 2026-12-17).
  A start does tell them apart (each member's own UUID; tried there with
  the new parity detached: the old disk was not taken for it), but a
  person reading `scan`, or the disk list, could. Both should say the
  disk was replaced (its member UUID is no longer the array's), and offer
  to wipe it.
- **A member replaced by its by-id path shows that path.** `paritas
  replace P /dev/disk/by-id/usb-…` makes the member's row show the long
  by-id path until the next start, where other rows show `/dev/sdX`; the
  path should be resolved, as at a start.
- **A check's estimate is not in its notifications.** `paritas status`,
  Storage › Parity Check and the side menu's tooltip show the time left
  and when a check should end, from its recent speed (smoothed over a few
  minutes, not counting pauses and waits). The notification a scheduled
  check sends when it starts cannot say yet, and none follows once it is
  known; the history could also compare a check's duration with the
  last ones.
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
- **A public share asks Windows for a user.** That is meant (decided 2026-12-23):
  a guest who gives a name unknown here is refused, though many NAS systems
  take them in (`map to guest = Bad User`). Windows 11 (24H2) does not go on
  as a guest by default, as nothing would be signed or encrypted: made one, it
  gives up with an error about its policies, without asking who to sign in as,
  also at shares that need a user. Refused, it asks. What could be better: the
  Shares page saying so when a share is made public.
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
- **Network sharing needs Samba and the NFS server set up by hand** off
  the Paritas OS (whose image ships both, configured): installing them
  and adding the include line to `smb.conf` is manual; `share list` and
  the web page only warn.
- **Network sharing is not refused while clients are connected.** At stop,
  the shares are withdrawn from Samba and NFS and their connections closed
  before unmounting; a client in the middle of a copy sees it fail. Unraid
  behaves the same; a warning listing connected clients (`smbstatus`)
  before stopping would help.
- **Emptying a disk is a first version** (added 2026-12-22). Docker's data
  and the virtual machines' disks have to be moved by their own settings
  first (it says so). Names of one file split into two files if a restart
  comes between them. Docker's *auto* may choose an emptied disk when it is
  turned on for the first time. Files moved by hand to the disk's own mount
  point are not kept off it. The cache's mover does not read its copies
  back, as emptying does.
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
- **No Share Snapshots** (roadmap, added 2026-12-23). A file deleted,
  overwritten or encrypted by ransomware is gone at once, on the array and in
  parity alike. Wanted: a share as it was at earlier times, kept by itself:
  - For each share, **how often** (every 15 minutes, hourly, daily, weekly,
    monthly, or several of these together) and **how many of each** are kept,
    such as 24 hourly, 7 daily and 4 weekly. The oldest goes when a new one
    is made. One made by hand, with a name, stays until it is deleted.
  - Getting back: on the Files page, and in Windows as *Previous Versions*
    (Samba's `shadow_copy2`), each person for the files they may read; or a
    whole folder put back as it was.
  - They cannot be changed through a share, so ransomware on a computer does
    not reach them.
  - They take only the room of what changed since; the page says how much,
    and the oldest go first when a disk runs low, never silently.
  - How: a share lies on several disks, each with its own filesystem, so a
    snapshot is one on each of them, made together. Btrfs has them; XFS, the
    default here, can keep files that share their data (reflinks), made file
    by file, which takes longer with very many files; ext4 has neither, and
    would say so. Writing must pause a moment for all the disks to agree.
  - A snapshot is on the same disks: it undoes a mistake, and is no backup.
- **No recovery of deleted or formatted-over files** (roadmap, added
  2026-12-20). Parity does not help here: deleting a file updates parity
  with it, so the file is gone from the array as from a single disk.
  Getting files back today means taking the disk out and using tools on
  another computer. Wanted: data recovery and forensics tools on the
  server, under a *Recovery* page (and `paritas recover`), working on
  one disk at a time, never on a running array's member while it is in
  use:
  - **Image first.** A failing or important disk is copied to an image
    on another disk with GNU `ddrescue` (read-only, a map file so it can
    stop and resume, easy areas first, then retries of the bad ones),
    with its SHA-256 taken, so every later step works on the image and
    the disk is read once. The source is made read-only (`blockdev
    --setro`) and never mounted read-write.
  - **Undelete by filesystem**, on the image or a read-only disk: XFS
    (`xfs_undelete`), ext4 (`ext4magic`/`extundelete`, best soon after
    the delete), Btrfs (`btrfs restore`, from older tree roots), NTFS
    (`ntfsundelete`), FAT/exFAT (`fsck.fat`'s and TestDisk's undelete).
  - **After a format or a lost partition table**: TestDisk to find and
    rewrite lost partitions, and PhotoRec to carve files by their content
    (photos, videos, documents, archives) when the filesystem is gone,
    losing names and folders.
  - **Forensics**: The Sleuth Kit (`fls`, `icat`, `mactime`) to list deleted
    entries with their times and build a timeline, with the image's hash
    recorded and every tool working read-only on it.
  - **Where results go**: a share or disk chosen by the user, never the
    disk being recovered from (writing to it overwrites what is to be
    found), with a report of what was found, recovered whole, or partly.

  Each tool is a package in the image (some tens of MB, so perhaps an
  add-on), run in the background with progress, cancellable, and
  explained on the page in plain words, as most users reach it after a
  mistake. Prevention would come first and is cheaper: a recycle bin for
  SMB shares (Samba's `vfs_recycle`, emptied after N days) and snapshots
  (Btrfs disks) would make most of these recoveries unnecessary.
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
- **Every file is the administrator's.** The file browser works as root:
  anyone logged in to the web page can read, change and delete every file
  in every share, whatever the share's SMB permissions say. That is the
  one-administrator model (*One web password, no users*); with several
  web users, it should act as the user, within their share permissions.
- **Undo lasts ten minutes, and the trash takes space meanwhile.** What is
  deleted waits in `.paritas-trash` at the top of its disk, so deleting to
  free space frees it only ten minutes later (or at once, with *Delete at
  once*, which cannot be undone). Undoing a copy deletes the copy for good
  (the page asks first). An undo fails, changing nothing more, if a name
  it would put back has been taken since.
- **A download from a URL cannot always be cancelled.** *Cancel* is seen
  between reads; a server that stops sending in the middle of the body
  holds the job (and its temporary file) until it is given up, 30 seconds
  later.
  It is not resumed either, and nothing checks it against a checksum.
- **A zip that fails part-way is cut short.** A folder's zip is made as it
  is sent, so an item that cannot be read (a disk error, a file removed
  meanwhile) can only end the download early: the browser may keep a
  truncated zip as if whole. Leaving the item out, with a note of it in
  the zip, would be kinder.
- **An image written to a disk is not read back.** *Write to a disk…*
  writes and flushes it, but does not compare the disk with the image
  afterwards, as some USB writers do.
- **The demo does not make zips, fetch URLs or write images.** These
  answer with an error in `paritas web --demo`, so the page's handling of
  them is tried on the dev VM only.
- **Disks mounted to browse are watched by polling.** An unassigned disk
  pulled out while mounted is noticed within 30 seconds by comparing the
  mounts with the block devices, not from the kernel's removal event;
  until then the dead mount gives I/O errors. Only ext4 has been mounted
  so (on the dev VM); FAT, exFAT and NTFS (ntfs3, the kernel's own driver,
  whose owners and permissions are made up) are untried, on the board too.
- **Shares cannot be renamed** from Paritas; rename the folder on each
  disk with the array served, then restart.
- **mergerfs runs with `cache.files=off`.** Safe, but reads and writes go
  through FUSE without the page cache; `cache.files=auto-full` and FUSE
  passthrough (mergerfs 2.40 and kernel 6.9 have it) would be faster, and
  need measuring.
- **mergerfs is an outside dependency.** The OS image ships it; elsewhere
  a missing binary only shows as a mount error per share. Checking for it
  at start would say so plainly.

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
- **No encrypted shares** (roadmap, added 2026-12-23). With an encrypted
  array everything is open once the server has started; and an array that is
  not encrypted cannot have one private corner. Wanted: *Encrypted* as a
  choice when making a share, with a passphrase of its own:
  - Its files and their names are encrypted one by one on the disks they lie
    on, so it spans disks, moves through the cache and is protected by parity
    like any other share, and a disk read elsewhere shows only that something
    is there and how large.
  - Locked after each start: it is not shared, and its folder is empty, until
    someone unlocks it on the Shares page with the passphrase. It can be
    locked again at any time, or after a while unused.
  - Mirrored as it is, still encrypted (*No Mirror Backup*).
  - How: the kernel's own file encryption (fscrypt) exists for ext4 and not
    for XFS, the default here, so either a layer above the filesystem
    (gocryptfs, tried and slower) or ext4 for the disks such a share uses.
    To be measured before it is chosen.
  - A recovery key at the making, and words that say it: without the
    passphrase or that key the files are gone.
- **No encrypted array** (roadmap; called "No array encryption" until
  2026-12-23). A disk pulled out, sent back under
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
- **HTTPS and HTTP share one port.** Plain HTTP to the HTTPS port is
  redirected, which needs a peek at the first byte; there is no separate
  port 80 redirect, so `http://nas/` without the port does not find it.
- **The Console is a first version** (added 2026-12-21). Its terminal is
  Paritas' own, with no mouse in programs (`htop`, `mc`), no reflow of
  long lines when the window changes size, no links or images, and
  one session a page. It cannot be turned off, nor asks for the password
  again when opened: whoever holds a login's browser has a root shell
  (they could already run containers as root).
- **The network diagram leaves some links out** (added 2026-12-21): it
  shows wired interfaces, VLANs, Docker and virtual machines, not bonds,
  bridges made by hand or Tailscale and WireGuard links, nor which shares
  and services listen where.
- **Silent damage is found, not mended** (added 2026-12-23: file checksums, and
  the files at a parity check's mismatches). Next:
  - **Mend it from parity.** With one parity disk a check cannot tell which disk is
    wrong; a file's checksum can: make the damaged place anew from parity and the
    other disks, and if the file then has its old checksum, that was it. The user
    is asked, and nothing else is written.
  - Files on the cache are not compared, and one that is moved (by hand, the mover,
    or the emptying of a disk) loses its checksum. Both could carry it over: they
    read the file anyway.
  - Btrfs has checksums of its own, which `btrfs scrub` would check.
  - It gives way by watching the disk's traffic, not by a priority: Linux's idle
    I/O class does nothing for these devices.
- **Updating SAS cards has not been tried on a real card** (added
  2026-12-23): there is none here, and Broadcom's programs are not ours to
  download. Their commands are from the *SAS2Flash Utility Quick Reference
  Guide* (2011), and the firmware's header from the kernel; `sas3flash` is
  taken to know the same ones, as its users show. To be tried, with a card
  that may be lost: that both find the card inside the sandbox, what
  `-listall` prints (the card is found in it by its PCI address), saving, an
  update, and one that is refused. Not there: changing IR firmware to IT
  (Broadcom's UEFI program could be offered in the boot menu), and the newer
  chips (SAS34xx and up), whose program is `storcli`.
- **The UPS support is a first version** (added 2026-12-23). Tried with NUT's
  simulated UPS in the boot test, up to the server turning itself off; not
  yet with a real one. Not there:
  - Telling the UPS to cut its power once the server is off. Without that, if
    the power comes back before its battery is empty, the server stays off
    until someone presses its button: the BIOS sees no power loss.
  - One on a serial cable, over SNMP, or a second one (servers with two power
    supplies).
  - Being the NUT server for other computers (a UPS shared with a desktop).
  - A self-test of the battery, and its age. The settings of the UPS itself.
  - Stopping some containers or machines first, to make the battery last.
- **File transfers are a first version** (added 2026-12-23). Tried with SSH
  and Samba servers in the boot test, and its settings for FTP by hand with
  an FTP server; not with a real NAS of another make. Not there: from the command line; on a schedule,
  or keeping two folders alike; a limit on the speed; making a folder on the
  other computer; checksums compared after (size and time are); WebDAV, S3
  and others `rclone` speaks. With SCP, how much is left is not known, and
  one that is cancelled may leave a file cut short; so may any that is
  cancelled on its way to the other computer.
- **Remote access is Tailscale only** (added 2026-12-23), tried with a
  Headscale of the boot test's, not yet with an account at Tailscale. Not
  there: a certificate for the server's name in the network (`tailscale
  cert`), so browsers warn as on the local one; Tailscale's own SSH; using
  another device as this server's exit node or its routes; limits on what the
  other devices reach here but for Tailscale's own access rules; and plain
  WireGuard for those who want no coordination server.
- **One web password, no users.** There is one administrator password, set
  from a shell. Several users, roles (a read-only user, who must not get
  the Console), or the system's
  own accounts (PAM) may be wanted.
- **Web sessions live in memory.** Restarting `paritas web` logs everyone
  out; fine for one administrator.
- **Spinning down has not been tried on a real hard disk.** The server
  spins idle disks down (`paritas spin-down`), but the test board has only
  USB flash sticks and an eMMC, which refuse the command (the sticks
  answer ATA PASS-THROUGH with ILLEGAL REQUEST, the eMMC takes no SCSI
  command at all: each is reported once and left spinning), and the dev
  VM's disks are virtual. A SATA disk, on a SATA port and in a USB enclosure, must be seen
  to stop (the drive's power mode, `smartctl -n standby`), to stay
  stopped while the server runs (nothing of Paritas's own reads it: the
  health reading, the status, the stick backups), and to spin up for a
  read with no error reaching the filesystem. Some USB enclosures answer
  for the disk: a Seagate Backup+ portable on the board (2026-12-17) said
  "standby" to `smartctl -n standby` and `hdparm -C` while a rebuild
  wrote to it, so `status` showed `health standby` for a disk in full use.
  A disk that the array read or wrote in the last minute (its
  `/sys/block/*/stat` counters moved) is not in standby, whatever the
  bridge says.
- **A restart loop still adds notices.** A restart no longer repeats what
  was told before it (a disk still missing, protection still lost), but
  each start still adds "The array started", and each unclean one "The
  array was not stopped cleanly": a server restarting over and over adds
  two a time. Repeats of the same notice could be folded into one, with a
  count.
- **Notifications that could not be sent are given up after a day.** A
  destination down for longer gets nothing of that day (each stays in the
  history), and the summary sent when it is back names only what was
  still waiting. A daily summary of what was missed, or a second
  destination tried when one fails, would cover a long outage.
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
  rescan), which accepts the commands but has nothing to spin. On the test
  board (2026-12-17) a USB stick, the stopped array's parity disk, was
  detached, counted missing at the start, found by `paritas rescan` and
  brought up to date by itself within seconds. It still needs a test with
  a real SATA disk in a hot-swap bay, including that the disk actually
  stops.
- **A kernel panic's own message is not kept.** The logs on the stick
  have each boot's warnings, written within 30 seconds of each, and the
  whole log at shutdown; a panic or a hang leaves only the warnings before
  it, not the panic's message. The kernel can save that in the firmware's
  memory (`efi_pstore`), to be put on the stick at the next boot, but
  writing to the firmware during a panic is risky on some boards. Nor can
  logs be sent to a syslog server.
- **A stick made without Paritas Installer has no password at first.** The
  installer asks for the server's password and puts its hashes on the drive
  (2026-12-21), for the web page and root. A stick made with `paritas-usb`
  or from the image file has none: the first visitor of the web page, and
  whoever is first at the console, choose theirs. So does a recovery drive
  until it has restored the settings. A code shown on the server's screen,
  asked for by the page, would close that too.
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
- **The web page is tested in the demo only** (added 2026-12-21).
  `tools/web-tests` opens every page in a browser, at two sizes, and tries
  the main ones. Not tried there: the file browser, making and changing the
  array, users and shares, touch, Firefox and Safari.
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
- **The boot hold is not a setting.** Whether a disk missing at boot
  holds the start (`serve --if-disks-missing hold`) is chosen in the
  systemd unit only; the web page could offer it (Unraid's "start array
  automatically" and its check for missing disks), and how long the boot
  waits for disks (`--wait 120`).

## Docker

- **Docker is a first version.** Docker runs with the array, its data on
  one data disk, and Compose projects are kept with the settings and run
  from the web page or `paritas compose`. Not yet:
  - No `.env` file or secrets beside a project's Compose file: values go
    in the file itself, which is on the stick and in its backups (root
    only), shown on the web page to whoever is logged in.
  - Changing Docker's place (a disk, auto's choice, the boot stick)
    starts afresh: images, containers and volumes are not moved, and auto
    moves by itself when its disk is gone.
  - On the boot stick, Docker's image is outside the array and the
    stick's backups, wears the stick, is fixed in size (under 4 GiB, FAT's
    limit, though a 16 GB stick has room for more) and cannot be grown; and Docker still runs only while the
    array is started, though its data does not need it.
  - The web pages follow Portainer's (Templates, Stacks, Containers,
    Networks, Volumes, added 2026-12-21; Images and a container's console,
    2026-12-22), but there is no live resource use (*Stats*), a way to make a single container outside a stack
    (Portainer's *Add container*), or bulk actions on stacks.
  - Containers, networks and volumes have no `paritas` commands: only the
    web pages and the control socket reach them.
  - The templates are built into the page: no list fetched from a URL
    (Portainer's templates URL), and no logos; a new template needs a
    release. Their images are taken as `latest` or a major version, and
    were not each tried on the OS.
  - A volume's size is not shown (it would need `docker system df -v`,
    slow on a large disk).
  - Logs are followed by reading them again every 3 seconds, not
    streamed; a project's `pull` or `update` shows no progress, only
    when it ends.
  - Images that still have their name are never removed by themselves,
    however long unused; the build cache is not shown or cleared; and an
    image has no page of its own (its layers, what it runs).
  - The engine's version is Debian's (26.x, Compose 2.26), updated with
    the OS only.
  - Containers are not stopped before a disk spins down or is formatted,
    and their files on Docker's disk keep it from spinning down.
  - A project's ports are linked on the page, but there is no reverse
    proxy, nor a check that two projects publish the same port (the
    second one fails to start, and says so).
  - Tried in the demo and with unit tests; the OS boot test should run a
    small project end to end (it needs an image on the test image, as the
    test has no internet).

## Virtual machines

- **Virtual machines are a first version** (added 2026-12-21). They run
  while the array is started, from the web page or `paritas vm`. Not yet:
  - Tried on hardware with Linux only (2026-12-21, on the test board):
    Alpine from its disc image, and Debian 13 installed from its own onto
    its disk, started with the array and shut down with it. Not yet Home
    Assistant or Windows. Their disks were as fast as the data disk under
    them (USB sticks: 5 MB/s written, so Debian took an hour), so a real
    disk is needed to measure the difference.
  - No TPM (`swtpm`), which Windows 11's installer asks for, nor Secure
    Boot.
  - USB devices can be given to a machine (added 2026-12-22), but only
    while it is off is the choice made; they were tried with an emulated
    serial adapter, not yet a real Zigbee stick; one at USB 3 speed or that
    streams (a camera, a tuner) was not tried; and storage never can, so a
    USB disk cannot be used in a machine.
  - PCI devices can be given to a machine (added 2026-12-23), tried with a
    USB controller behind an emulated IOMMU, not yet with a real graphics or
    network card. A controller with any disk behind it stays with the
    server, also an unused NVMe disk's, and so does the graphics card the
    server's own screen is on, though many servers have no other. No ROM
    file can be given for a card that needs one, no part of a card (SR-IOV)
    chosen by itself, and no shared graphics. The machine's own screen stays
    beside the card's.
  - Up to 8 network cards, on VLANs or as trunks (added 2026-12-23), tried
    without a switch that tags. A trunk goes without the VLANs the server
    has on the same interface, as the kernel takes those first; a bridge
    that knows VLANs would do better. The interface a trunk is on stays
    promiscuous until a restart, and a VLAN made for a machine stays too.
  - One disk each, on the data disk all share: not on the cache, no
    second disk, no snapshots, no import of an existing image (a disk can
    be put in place by hand), no backup.
  - The disc in the CD drive is changed only while the machine is off.
  - On the local network (macvtap) a machine and the server cannot reach
    each other; a bridge on the interface would let them, but needs the
    server's own address moved to it.
  - On the local network an address is known only from the guest agent.
  - Guest tools (added 2026-12-23): the commands were run on Debian 13,
    Fedora 45, openSUSE Tumbleweed, Arch and Alpine 3.25, whose agents then
    answered; not on FreeBSD, and the disc for Windows was not tried in
    Windows. With its drivers in, a Windows machine keeps its slower SATA
    disk (its network cards can be changed): nothing moves it to virtio. The disc's version is fixed in
    `vm_tools.rs`, to be raised by hand (`cargo test the_disc_is_there --
    --ignored` checks it).
  - No limit on a machine's processor or disk use, and no graphs.
  - The screen is sent as drawn, not compressed as video: fine for
    installing and administering, not for films. No clipboard, no sound.

## Cache

- **The cache is a first version** (2026-12-18). One disk, shares set to
  `no`, `yes`, `only` or `prefer`, and a mover that keeps owners, modes,
  times, extended attributes and hard links and leaves files in use.
  Tried with unit tests, the demo, `tools/vm-tests/cache-test.sh` on a
  loop disk, the OS boot test, and on the board with the 1 TB USB disk
  as the cache: 3 GB moved to the array of USB sticks (about 5 MB/s,
  parity's writes on flash), with a power cut in the middle of the copy;
  after it the file was whole on the cache, the copy cut short was
  cleared, and the next run moved everything. Not yet:
  - **One disk, no redundancy**: no mirrored pool (Btrfs RAID 1 or two
    disks), so files waiting for the mover, and shares kept on the cache,
    are lost with the disk. The page and the CLI say they are not
    protected, but nothing backs them up.
  - **Overflow ignores the share's allocation**: once the cache is short
    of room, mergerfs's `ff` policy puts new files on the data disks in
    order (the first with room), not as the share's allocation or keep
    together would; only its disks are used. The mover's later placement
    follows them, for files written to the cache.
  - **The last run is not kept** across restarts of `paritas serve`, nor
    notified unless it failed; a history like the parity check's would
    do.
  - **Folder times are not copied** to the folders the mover makes, and
    a hard-linked file whose links are moved in different runs is copied
    twice (each run maps links within itself).
  - **A file opened between the last lease check and the unlink** (a
    moment) can be written after its copy was made: the lease is checked
    once more after the rename, which makes it unlikely, not impossible.
  - **No TRIM**: the cache is mounted without `discard` and no `fstrim`
    timer runs.
  - **Docker's data cannot go on the cache** (it is a data disk, auto or
    the stick), though that is where it would be fastest.
  - The mover runs at a fixed time; Unraid also runs it when the cache is
    past a percentage full, which the mover thread could do.
  - The format of the settings (`shares.json`) gained the cache without a
    new version number: nothing was released before it.

## System settings and the stick

- **The clock is not written to the hardware clock.** Setting it from the
  web page sets the system clock, and at boot it is moved forward to the
  newest settings file on the stick or the release's build time; the
  board's own clock (RTC) is left wrong, and
  the time lost while the server was off is not regained. Writing the RTC
  (`RTC_SET_TIME`), or taking the time from the network (an NTP server on
  the LAN, or the browser at each visit), would keep it right.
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
- **The chassis is only a grid of bays.** Disks can be arranged in the
  Dashboard's chassis view (*Arrange*), but the chassis itself is a grid:
  shapes such as a 4-bay tower with a 2.5" slot, or a rack front with
  drives in columns, are not drawn. Replacing a disk could also say which
  bay to open, now that the bays are known.
- **The Dashboard is fixed.** Its parts cannot be moved, hidden or added
  to (Synology and UGREEN let widgets be chosen), and it shows no history
  (network or disk throughput, CPU, memory).
- **A disk with another OS on it is only "has data".** The ZimaBoard's
  eMMC holds Home Assistant OS; it is refused as an array disk without
  `--force` like any disk with data, but naming what is on it (an OS, by
  its partition labels) would make the warning clearer.
- **A network change waits two minutes, whatever it is.** A change is
  undone unless confirmed in that time; the time cannot be set, and a
  confirmation from the old address, if it still answers, counts as one
  from the new (a change that cuts off only another interface passes).
  Confirming at a new address means logging in there again.
- **Only one fixed address.** The network settings cover DHCP, or one
  address (IPv4 or IPv6) with a gateway and DNS servers on one interface.
  VLANs, each with its own address, were added 2026-12-23. Bonds, bridges
  (for VMs), several addresses, VLANs within VLANs, jumbo frames and
  IPv6-only setups need systemd-networkd files written by hand in
  `config/network/`, and the page does not show them.
- **The host name reaches SMB clients late.** Samba is reloaded, but
  clients that cached the old NetBIOS name, and Windows' network browsing,
  can take minutes to catch up; avahi (`<name>.local`) is restarted at
  once.
- **No time servers setting.** The clock is set by `systemd-timesyncd`
  from Debian's NTP pool; a local time server cannot be chosen from the
  page.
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
- **A release is held in memory while it is installed.** A download or
  an upload (about 440 MB) is kept in `/var/cache`, in the RAM that holds
  the whole system, until it is on the stick: a server with 2 GB has room,
  but little to spare. Unpacking straight from the download onto the stick
  would need none, at the cost of checking the signature only after.
- **Announcing releases is set on the web page only** (added 2026-12-21):
  `paritas system update` has no way to turn the daily look for a new
  release on or off, or to count development versions.
- **Newer settings block every change, not only theirs.** A version that
  finds settings in a newer format (`format.json`) changes none, rather
  than knowing which files changed; and only the server's requests and
  the web password are held back, not the system's own records (health
  history, notifications, parity check records), which are kept apart and
  read leniently.
- **The stick's wear is not followed over time.** Bytes written since boot
  are shown (`paritas system stick`), but not kept across boots, so a
  stick written heavily cannot be told from one written little.

The OS image itself (its build, hardware support, booting, releases and
the USB stick tool) has its own list, in [ParitasOS](https://github.com/ParitasStorage/ParitasOS/blob/main/docs/improvements.md).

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

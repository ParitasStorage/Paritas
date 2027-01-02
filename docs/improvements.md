# Areas for improvement

A running list of things noticed during development that should be improved
later. Each entry says what was seen and why it matters. Remove an entry when
it is done (the commit that does it should say so).

## Priorities

The order in which these are worked through, for all three repositories, is in
[the roadmap](https://github.com/ParitasStorage/ParitasOS/blob/main/docs/roadmap.md),
which names entries by their titles below. It ranks what can cost someone their
files first, then what cannot be changed once others run it, then what people
meet in their first week. An entry not named there comes later. A new entry that
can lose files goes to the next milestone, whatever else is in it.

Read through and ranked again 2026-12-23. The beta, 0.9.9, is out since 2026-12-25, and 0.9.13 with its corrections since 2026-12-30. What was to be done
before it is done, and what is left of each is in its entry. The work for 0.9.10, 1.0.0 and 1.1.0 was listed anew on
2026-12-25, in tables in the roadmap. **For 1.0.0**, of this list:

1. To build: *Going back a version drops newer settings*, and the health of a disk whose USB enclosure always says that it sleeps (*Spinning down has not
   been tried on a real hard disk*).
2. To try on hard disks: that entry, *Detaching has not been tried on real hardware*, *Power cuts were tried on
   one board only*, *Measuring on real disks*, *The read error budget is simple*.
3. *Nobody else has reviewed it*.
4. To try with the real thing: *Updating SAS cards has not been tried on a real card*, *The UPS support is a first
   version*, *USB bridges vary*, and Windows 11 in a virtual machine (*Virtual machines are a first version*).

## Parity checks

- ***Repair* can put old contents back where parity is out of date** (found by reading, 2026-12-30). With two or more parity rows that all missed the
  same write, they agree with each other and with the old contents: the one that differs is the data disk with the new ones, which is then
  "fixed". Only `--policy rewrite` is right there (on the page since 2026-12-31: *Make parity anew*, with a word beside each on when it is right). The server resyncs after an unclean stop, so that this should not
  come up; where it did (see the notes of 0.9.13), *Repair* must not be the advice. Wanted: that a repair notices this by itself, such as by asking when many regions all blame
  one data disk.

## The server's own files

- **A server that is killed while it reads or writes its own disks cannot end** (found 2026-12-30). A thread of it waits for an answer
  that only it could give, the kernel keeps the devices as long as that thread is there, and the next server waits for them: all hangs until
  the machine is reset. Moving files (the mover, emptying a disk, a share's move to another array, bringing deleted files back) is done by a process of its own
  since then (`hands.rs`, tried by `stuck-test.sh`), and since 2026-12-31 the File Explorer's copies, moves, deletions, downloads and zips, each by
  one of its own (`errands.rs`, tried by `copying-test.sh`). Left in the server, each for moments only: snapshots, checksums, counting what
  shares hold, and writing an image to a disk (which reads it from a share). They should go the same way. It takes a crash of the server, or `kill -9`, in such a moment; it is the last to be ended when memory runs out.

## Moving files

- **Files on two disks that differ are not settled on the page** (`paritas share doubles`, since 0.9.13; on the Shares page since
  2026-12-31, which removes the second ones of those that are the same). It could show both, and let the user choose.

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
  data disks are spinning, read-modify-write otherwise) is not built. The server
  knows which disks it spun down (`spindown.rs`), and writes always use read-modify-write
  unless `--write-mode reconstruct` is given.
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
  multiplier, or one that spins up, may need longer). To
  give up on a request, each one runs on a worker thread with its own
  copy of the buffer: about 5 µs more per request, which is nothing on
  hard disks but measured 20–40% fewer operations per second on RAM-backed
  test disks, so fast SSDs would feel it. A request given up keeps its
  thread and buffer until the kernel ends it; one that never ends holds
  them until a reboot. I/O outside the array (`smartctl`, `blkid`,
  mounting, the stick) has no deadline.
- **A disk that hung is not taken back when it answers again.** It is
  failed like any other and must be replaced or re-added, with a
  rebuild, even if it was only a long stall (see *Only a disk that appears
  again is taken back*).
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
- **Stop checks only mounts, holders and exclusive opens.** A process that
  has an array device open without `O_EXCL` (`dd`, a VM's disk image) is not
  detected, and its I/O fails when the devices stop. Check open handles
  too, as is done for programs using a mounted filesystem.
- **An older array keeps its block size.** New arrays serve devices of 4 KiB
  blocks, whatever their disks have, so that any disk can join them (recorded in the
  superblock since 2026-12-23). One made before is served, and recorded, as its
  disks were: if those have blocks of 512 bytes, a disk of 4 KiB blocks (*4Kn*) is
  refused, as its filesystems might not mount. Making them anew, one emptied disk at a
  time, would allow raising it.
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
- **Two disks that drop out one after another lose more than they have to** (seen 2026-12-25). With one
  parity disk, what is written after the first is gone is held by parity alone. If the second was being
  written to as well when it went, each place both were written in is taken as the disks have it, a whole unit of the
  out-of-date record (64 MiB, more on large disks) at a time, though only the few writes under way then
  are in doubt. It is told, with the advice to check the files and filesystems. The server knows those writes
  while it runs: kept with the record, the rest of each unit could be rebuilt.
- **Some missing disks are not tracked.** The out-of-date record lives on
  the parity disks and holds 16 members: a disk that drops out while no
  parity disk is present (or with 16 already tracked), and any missing
  disk after software that does not keep the record ran the array, is
  out of date everywhere and must be rebuilt in full or accepted.
- **Parity in doubt after a crash.** After a crash while
  a data disk is missing, the places parity could not be recomputed are
  kept (the parity disks' entries in the out-of-date record) and
  recomputed as soon as every data disk is back (without a restart since 2026-12-24). A disk
  replaced meanwhile is rebuilt from that parity: those places are kept
  and told (`paritas lost` lists the files there, until `--checked`). Not
  yet:
  - A disk brought back while served, whose changed parts are rebuilt
    from that parity, is not marked so (which parts were rebuilt is not
    kept), nor is a replacement rebuilt by `paritas replace` without the
    server. The web page shows how much is in doubt, but cannot list the
    files or mark them checked.
  - With two parity disks and one data disk missing, P and Q could be
    compared to tell whether parity there is actually torn, rather than
    treating all of it as in doubt.
- **Memory grows with the number of data disks** (seen 2026-12-24): about 55 MB for each,
  which stay taken once they were used. Measured in virtual machines, all disks written to and read
  from at once: 742, 1137 and 1588 MiB with 8, 16 and 24 (0.7.0: 3169 with 24). Of the 55, 32 are the
  buffers of requests; what the rest is, about 20 for each disk even when idle, is not known. It is no leak: 40 rounds of
  writing, reading and a parity check (2026-12-25, two data disks) raised what the allocator has in use from 99.5 to
  100.7 MB, and it gave almost nothing back when asked to. Giving buffers back when a disk is
  idle would do more, but libublk took that out again: it raced with the kernel.
- **An array without parity is a first version** (2026-12-24, for 1.1.0). It can begin with data disks alone,
  one or more, and get its parity later. The last parity disk cannot be taken out again (no parity disk can).
  A change of a data disk (`paritas swap`) that a crash interrupts begins anew, as what was being written is
  recorded on parity disks only. What cannot be read from a disk is made good by nothing there, and is
  told only to the program that reads it and in the server's log, not by a notification; and a change of
  that disk ends at the first such place, though a disk that is getting worse is the reason to change it
  (`paritas empty` moves its other files to the other disks). It could go on as a rebuild does, with the
  place recorded as lost.
- **The files of a disk that was replaced cannot be looked at here** (seen 2026-12-25). A data disk whose place
  another one took, or that was taken out of the array while it was missing, is an array's disk still:
  *Mount to browse* refuses it, and the files are read on another computer. It is no danger to the
  array. Its partition is read-only (a udev rule), and its filesystem's log may not be in effect yet, so it would
  be mounted without that (`norecovery`), or be made an ordinary disk first, as one is that is taken out while it is there.
- **A program holds up a disk that came back** (2026-12-24). Where nothing stood in for a missing disk, its
  filesystem has to be unmounted and mounted anew once it is back, which waits for every program that
  uses it: Docker with its data on that disk, or a virtual machine, has to be stopped by hand (a
  notification says so). They could be stopped, and started again, as for a stop of the array.
- **A replacement disk's extra space is unused.** A *missing* member replaced by a
  larger disk gets a data region of the old size (design doc §7.1). Changing a disk that
  is in use takes all of it (`paritas swap`, 2026-12-23); one replaced by a larger one uses the rest
  after `paritas grow` only (2026-12-24), which takes one more pass and a restart of the array. The rebuild could take the new size as well, as it does
  for parity: past the old size a disk counts as zeros in parity. But if the new disk then fails before
  it is done, one of the old size would no longer do, so the size should change at the end only, as it
  does when a disk in use is changed.
- **Growing a disk needs the array started again** (added 2026-12-24). The rest of its disk is made ready
  while the shares are used, but its device keeps its size until the next start, as after a change of its
  disk. Linux 6.16 can change a ublk device's size (`UBLK_U_CMD_UPDATE_SIZE`); the kernel of Paritas OS, 6.12,
  cannot. The partition and the superblocks would then have to change with the array in use.
- **Changing a disk is a first version** (added 2026-12-23), tried on the boot test's virtual
  disks and on the ZimaBoard. Not there:
  - If the new disk is not there when the array starts (a loose cable), what was copied is of no
    more use, though only a little changed meanwhile. The array could mark on its own disks what
    the new one misses, as it does for a member.
  - If the old disk fails before the end, what was copied is thrown away, and a rebuild
    starts from nothing. It could go on from the place reached.
  - Several at once; a whole array moved to larger disks in one go.
- **Disks are taken out and put in one at a time.** One is added while the array is used
  (2026-12-25), but only once every other is in use: several new ones wait for each other. A
  parity disk cannot be taken out, and the device of a disk that was stays until another
  gets its place, or the array stops.
- **Several arrays are half built** (roadmap; ADR 0008 has the plan). A second one can be made
  (2026-12-26), with disk numbers of its own, and is served beside the first if it was let in (`paritas array add`), and a share belongs to
  one of them. Disks are added, changed, replaced and grown, and parity is checked, in each by itself (2026-12-27), with a
  choice of the array on the page, only where there are two. Left:
  - A virtual machine's disk or Docker's data in a share that is moved stays while it runs.
  - The page's guides (*Storage › Actions*) keep one set of choices, not one for each array.
  - Parity checks of different arrays on different days.
  - Arrays that have a number in common (disks from another server) cannot be served together; numbers cannot be
    changed yet.
  - **Going back to 0.9.11 or older with two arrays connected starts none** (tried 2026-12-27): those know of one only.
    `paritas status` and the page say "disks from 2 arrays found; choose one", no share is there, and nothing is changed on
    the disks. The way out is to unplug the second one's disks and start again: the first is served, with every file. Forward
    again both are back. But a share that was saved anew there, as all are when any is changed, has lost which array it is
    of (*Going back a version drops newer settings*): its new files go to the first one, what it has in the other is still
    seen, and `paritas share set NAME --array Fast` puts it right.
- **After a crash the devices are not taken over if a disk was changed for a larger one since the last start** (found
  2026-12-27). The disk's device keeps its size until the array is started anew, and the next server would give it the new
  one. So it removes the devices and makes new ones, and programs with files open on any disk get errors, as before 0.9.9.
  Nothing on the disks is lost. It could take the devices over with the sizes that were noted.
- **What was written to a disk just before it went missing for good can be lost** (found 2026-12-27, a data disk pulled out of an
  array without parity). Files are in memory for up to half a minute before they are on the disk, as on every Linux system, and only
  a program that asks for them to be there (`fsync`) is told. The shares leave such a disk out within a second now, so that new
  files go to the others; it took up to three before.
- **What Mirror Backup cannot do yet** (2026-12-25; called *No Mirror Backup* before). It is there
  ([ADR 0006](adr/0006-mirror-backup.md)): shares are sent to another Paritas server, encrypted here, on days and at a
  time chosen, from a snapshot; files are got back; old versions are removed once a month, with a way back; a new server
  takes the place of a lost one with the key. It is on *Tools › Mirror Backup* and in `paritas mirror`, and was tried with the
  real restic (`tools/vm-tests/mirror-test.sh`). Left:
  - **Not tried between two homes,** nor with terabytes, or over a slow line, where an hour may not be enough for removing old
    versions: what is not done is done the next month. Nor was a whole server got back.
  - **Nothing is read back** now and then, to be sure that what is there can be used.
  - **The first copy on a disk that is carried over.** Over a home's upload it can take weeks.
  - **That much was removed is told to the owner of the server that keeps the copies only,** not to the one whose copies they
    are. And that the place for them is full is told to neither before a run fails.
  - **A folder instead of a whole share**, and more often than once a day.
  - **How it goes is on its page and in `paritas mirror show` only**, not in `paritas status`.

  Built on it later: managing several paired servers from one page
  (their health, notifications and checks), and failover, a standby
  serving the replica at the primary's address when it stops answering
  (with fencing, and only as current as the last replication). The
  servers must agree on time.

  The first copy of a large share is sent in parts, each a version of its own: what a stopped run had read would have
  to be read again otherwise, and a copy of more than 4 TB, stopped each morning, would never have ended (measured
  2026-12-25). A folder with very many files in it is one part.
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
- **What pools cannot do yet** (2027-01-01: `paritas pool`, *Storage › Pools*). Left:
  - Docker's data and the machines' disks are not moved when another place is chosen: Docker begins afresh there.
  - A pool needs an array beside it, which has to be started.
  - Files that are damaged on every disk are named in the system's log only.
  - Which disks are in a pool is not drawn under *Disk Connections*, nor are its disks spun down.
  - *File Checksums* leaves pools out, which have their own; *Deleted Files* cannot look for files there.
  - A disk that missed a few minutes is filled again whole. Btrfs itself could bring it up to date faster, by a check, but would use it meanwhile.
  - Compression, and quotas for shares.
- **Syslog is not encrypted** (2027-01-01: *Settings › Notification Delivery*): no TLS (RFC 5425), only UDP and TCP.
- **What shares of other computers cannot do yet** (2026-12-27: `paritas remote-share`, *Shares › Remote Shares*). Left:
  - SMB only, no NFS.
  - The shares that the other computer has are not listed to choose from: the name has to be typed.
  - Docker and virtual machines do not wait for one at the start: a container without `:rslave` finds an empty folder until it is
    started again.
  - They are not offered on over SMB or NFS from here, and Kerberos is not spoken.
  - The File Explorer shows no free space for them; *Remote Shares* does.
- **What the disks are attached to is drawn from what the kernel says** (2026-12-27: *Storage › Array*, *Disk Connections*,
  `paritas drives`). Left:
  - SAS expanders one behind the other, and port multipliers, were tried with copies of `/sys` only, not with real shelves.
  - A shelf with two ways to it (multipath) is drawn once for each way.
  - RAID cards with a driver of their own show their disks at the card, whatever is between.
  - Which card is in which slot of the board, and bays that a backplane does not number, are not known.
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

- **Shares are renamed and deleted without a look at Mirror Backup** (read in the code, 2026-12-25).
  Renaming takes a share's snapshots along, but not its sending: the next run finds no share of the old name, and says
  so, and what was sent stays there under that name. Deleting a share with its files does not say that the copies of other
  servers are in it, which may be the last there are. (Whether the program that takes them in happens to
  hold the share was not tried.) Wanted: sending goes on under the new name, and a share with the copies
  of others is not deleted before they are.
- **What is noticed when old copies are removed is coarse** (read in the code, 2026-12-25). The owner of the server that
  keeps the copies is told if all versions, more than half of the bytes or what the copies cannot be opened without
  are gone. Less than that is not told, and the state before is removed after 31 days. The receiver does not know
  the sender's rule, so it cannot tell by itself what should have stayed. Wanted: the number of versions and the
  bytes before and after each removal on the page, and told when many more versions go than the months before.

## Usability

- **The boot stick is hidden from the disk lists by its mount at /boot**
  (added 2026-12-21). On the Paritas OS that is the stick; on a Debian
  system with a separate `/boot` partition, the system disk is hidden
  from Unassigned disks for the same reason (it is in use anyway). While
  no disk is mounted there (the stick was pulled out and put back), any disk
  with a partition labelled `PARITAS` is taken for it (2026-12-25), also
  another server's.

- **The diagnostics report's redaction is by rule, not by understanding**
  (added 2026-12-20). Settings and status keep only fields known to be
  safe, which errs on hiding; free text (logs, the kernel's messages) is
  scrubbed of the values hidden from the settings, of the names of the folders at
  the top of the shares, of words given for it (both added 2026-12-24), and of what looks like
  an address, a serial number, a key or a file name below a share. A name
  a program writes in its own words (a person's name in an SMB client's
  machine name, a folder path outside `/mnt` and `/home`, a host under a
  domain not in its list) can still slip through; the page and the
  command say to read it before posting. It is one text file, read whole
  into memory (a few hundred KB at most, each section cut to its last
  256 KB).
- **The Hardware pages are read, not watched** (added 2026-12-20). They
  are read when opened and on *Refresh*: the kernel log does not follow
  new messages, sensors are not charted over time, and nothing warns
  of a sensor running hot. A disk's, network or USB controller, or a graphics
  card, that has no driver is told of (added 2026-12-24); a USB network adapter only if it calls
  itself one. Sensors need
  their driver: on boards whose chip Linux does not detect by itself
  (some ITE and Nuvoton chips), none are shown. Disks' own temperatures
  are on their pages (SMART), not here.

- **Scheduled self-tests are for the array's disks and the cache's only** (added
  2026-12-22): not unassigned ones. All share one interval,
  and only extended tests are scheduled. Not yet seen run on a real disk by
  the schedule: the test board's disks report no self-tests.
- **Temperatures are kept for three days, in memory.** The disk's page shows them, read every 30
  minutes, since the last start only; what is kept on the stick is one a day.
- **Health is only read every 30 minutes.** A disk getting worse is told
  at the next reading, and nothing reads the disks of a stopped array
  unless asked (`paritas health`), so none are told then.
- **No settings of one disk's own.** Temperature limits are per kind of disk
  (hard disk, SSD), and the attributes watched are fixed; Unraid has both per disk. (The
  spin-down delay can be set for each disk.)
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
- **USB bridges vary.** A bridge smartctl does not know is tried as `sat`, then with the
  commands of its maker, told by its USB vendor ID (JMicron, ASMedia, Realtek, Cypress,
  Sunplus, Prolific; added 2026-12-24). An enclosure sold under another vendor's ID with one of
  those chips is not tried, as the commands may mean something else to another chip: the page
  shows the ID, so that it can be reported, and a choice per disk would help. None of these was
  tried with real hardware.
- **Health is read even while a rebuild runs.** smartctl's queries are
  small, but reading every disk every 30 minutes during heavy I/O is not
  free on slow USB links; worth measuring on the hardware rig.

- **The shares outlive the server, but not in every moment** (2026-12-24). The next server takes over the
  devices of one that died (`serve/takeover.rs`). Not covered: `systemctl stop paritas`, or a
  shutdown, within the second before that next start: the devices wait then, a shutdown until systemd gives
  up on them (under three minutes, tried). An update of the running system could use the same way, without
  stopping the shares; nothing does yet. The pause is the time a start takes, about 3 seconds with three disks,
  longer with many, and then the resync of what was being written.
- **A check slows down by a fixed share.** While the shares are busy (a
  read or write in the last 2 seconds) a check takes at most about a
  fifth of the disks' time, at full speed otherwise. Neither the share
  nor the window can be set (a scheduled check can be kept to quiet hours, 2026-12-25; comparing
  the files' checksums and the disks' self-tests, on schedules of their own, cannot).
  How much file I/O it still costs on the board is to be measured.
- **A check's estimate is not in its notifications.** `paritas status`,
  Storage › Settings and the side menu's tooltip show the time left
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
- **SMB permissions are share-wide.** Access is per share and per user, as
  on Unraid; there are no groups of users, per-folder permissions or ACLs,
  and no SMB settings beyond these (signing, encryption). Time Machine (added 2026-12-24) has the
  settings Samba says it needs, and is announced, but no Mac has made a backup yet: `fruit` is on for
  these shares only, and a Mac that opens another share of the server first may see them otherwise. Samba's global settings are left to the system's
  `smb.conf`, which must include Paritas's file by hand.
- **NFS has no per-user access.** Every client is squashed to
  `nobody:users`; access is by client address only, without Kerberos.
  NFS clients with `root_squash` off, or other export options, cannot be
  set.
- **Users are system accounts.** Each Paritas user takes a uid in
  `/etc/passwd`, from 3000 on, and never one that another had (added 2026-12-24; the highest given
  is kept with the settings). A server set up anew without its settings begins at 3000 again:
  files on its disks then belong to whoever gets their old number, and which numbers are in
  use on the disks could be looked at first. Passwords pass through the control socket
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
- **What snapshots of shares cannot do yet** (2026-12-25). They are there: by the
  hour, day, week and month, or by hand; in the File Explorer and in Windows'
  *Previous Versions*. Left:
  - **Not of one moment.** Files are copied one after another, so two files of a
    program (a database and its log) can be of different moments, and a file
    moved to another folder meanwhile can be missed in that one. Holding all writes
    until the copying is done would take too long on shares with many files.
  - **Very many files take long.** Every snapshot makes a name for every file, some
    thousands a second. A share with a million files takes minutes each time, and
    100 MB or more of names. Btrfs has snapshots of a folder at once, whatever is in
    it; a share's folder would have to be a subvolume from the beginning.
  - **How much room they take is not said**, only that they do when a disk
    fills up. Deleting one frees what only it has, which nothing counts yet.
  - **A whole share is not put back at once.** *Put Back* copies files and folders to where they were; a
    whole share as it was has to be copied over it, by hand.
  - **Not on ext4**, which cannot have files share their data; and not for NFS
    clients, nor in the macOS Finder, which looks for them in Time Machine only.
  - **Earlier versions of files do not leave a disk with the files.** On a disk that is
    taken out they are lost; on the cache they take room until their time is past.
  - **Their settings are for the shares one by one**, and at most hourly.
- **Deleted files come back from XFS only** (`paritas undelete`, *Tools › Deleted Files*, 2026-12-30). Left: ext4 and Btrfs;
  disks outside the array; the names from small folders that something was written over (the others are read since
  2026-12-31), which the log may still have: such a file may be shown with the name of an older one that had its number; files in thousands of pieces, whose list is
  elsewhere; and the rest of the entry below.
- **No recovery of deleted or formatted-over files** (roadmap, added
  2026-12-20). Parity does not help here: deleting a file updates parity
  with it, so the file is gone from the array as from a single disk.
  Getting files back today means tools on another computer, or on the Console: GNU ddrescue and
  TestDisk with PhotoRec are optional packages. Nothing leads through it. Wanted: data recovery and forensics tools on the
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
  mistake. Prevention is cheaper: the recycle bin is there (0.5.0), and
  a share's snapshots make most of these recoveries unnecessary, where they are on.
- **A share's size is counted, not known.** *Count sizes* and `paritas share
  size` walk its folders (2026-12-23), and the count is forgotten when the array
  stops. XFS project quotas could give it at once, at the cost of setting them up
  for each share's folder.
- **Every file is an administrator's.** For them the file browser works as root, whatever the
  share's SMB permissions say. For someone logged in as *user*, the server takes on their user number
  and the `users` group (since 2026-12-31, `acting.rs`), as Samba does. Not as over SMB for them: a share's
  recycle bin and snapshots are not offered as such, a deletion goes to the trash for ten minutes and
  not to the recycle bin, and access lists (ACLs) count for all but a deletion, which goes by the
  folder's plain permissions.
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
- **The demo does not make zips, fetch URLs or write images.** These
  answer with an error in `paritas web --demo`, so the page's handling of
  them is tried on the dev VM only.
- **Disks mounted to browse are watched by polling.** An unassigned disk
  pulled out while mounted is noticed within 30 seconds by comparing the
  mounts with the block devices, not from the kernel's removal event;
  until then the dead mount gives I/O errors. Only ext4 has been mounted
  so (on the dev VM); FAT, exFAT and NTFS (ntfs3, the kernel's own driver,
  whose owners and permissions are made up) are untried, on the board too.
- **mergerfs runs with `cache.files=off`.** Safe, but reads and writes go
  through FUSE without the page cache; `cache.files=auto-full` and FUSE
  passthrough (mergerfs 2.40 and kernel 6.9 have it) would be faster, and
  need measuring.
- **mergerfs is an outside dependency.** The OS image ships it; elsewhere
  a missing binary only shows as a mount error per share. Checking for it
  at start would say so plainly.

- **Filesystems are found by `blkid`.** A device that is not empty, though `blkid`
  recognises nothing on it, is said to hold data that is not known, and formatted only if
  that is asked for (added 2026-12-24). Only its first and last MiB are looked at: a disk
  that was used before has old data in between, which means nothing. A filesystem with its
  first and last MiB wiped still counts as empty.
- **Erasing is quick, not thorough** (added 2026-12-24). `paritas erase` zeroes what a disk is known by, not
  the files' contents. Before a disk is sold or sent back, all of it should be overwritten, or, on an SSD,
  erased by the drive itself (ATA Secure Erase, NVMe Sanitize): a job for hours, with progress, that could
  look for bad places on the way.
- **A filesystem is checked with its disk away.** Its files are not in the shares meanwhile, hours
  on a large disk. XFS can look at itself while mounted (`xfs_scrub`), which would do for a look
  every so often; Btrfs has its scrub, which also compares checksums. Neither is used yet.
- **The recycle bin is for SMB only** (added 2026-12-23). What is deleted over NFS, in the File
  Explorer (10 minutes to undo it), by containers or on the Console does not go there, nor what is
  overwritten. Samba deletes for good what it cannot move there, and tells only its log: none is
  known to be left (folders kept together was one), but a warning would be better.
- **A failed mount is told of late.** A filesystem that does not mount at the start is tried again after
  20 seconds, a minute, 5 and 20 minutes, and then every hour, and told of (Alert) once it failed three
  times. It cannot be tried at once from the page: checking the filesystem does that too, but takes longer.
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
  - Mirrored as it is, still encrypted (*What Mirror Backup cannot do yet*).
  - How: the kernel's own file encryption (fscrypt) exists for ext4 and not
    for XFS, the default here, so either a layer above the filesystem
    (gocryptfs, tried and slower) or ext4 for the disks such a share uses.
    To be measured before it is chosen.
  - A recovery key at the making, and words that say it: without the
    passphrase or that key the files are gone.
- **No encrypted array** in a release yet. Data disks, the cache and pools can be encrypted on `development` (built 2027-01-01, [ADR 0010](adr/0010-encryption.md): `paritas encryption`,
  `paritas unlock`, *Storage › Encryption*, a switch where a disk is formatted). Left:
  - *A pool of another server* that is encrypted cannot be taken in: it is not shown. Its passphrase would have to be asked for.
  - *A pool or cache in the clear* cannot be encrypted later: it is made anew. A pool in the clear beside an encrypted array is allowed, and said where
    it is made, not afterwards.
  - *TRIM* goes through to the disks of the cache and pools, so a stolen one shows how much of it is in use. A switch for that could come.
  - *A recovery drive* finds no backup of the settings on encrypted disks before they are opened, which needs a login on the page, and that ends the
    search. A downloaded backup, or setting a password, unlocking and restoring by hand, is the way now.
  - *The key on the stick* (`paritas encryption start-alone`, 2027-01-01) opens the disks, not more: to format another one encrypted, the passphrase has to be given.
  - *No key in the board's TPM* (asked for 2027-01-01): the server would start by itself, and a stolen disk or stick would still give nothing away. The key has
    to be tied to what was started, or any other system started on that board can ask for it: that needs the image signed for Secure Boot. An
    update changes what is started, so the key has to be tied anew before the restart, and the passphrase has to open the disks where that failed. It
    does not help when the whole server is stolen.
  - *The header copies in backups of the settings* are as old as the backup, and open with the passphrase of that day: changing it does not reach them.
  - *An array with files* is encrypted one disk after the other (`paritas encryption convert`, `converting.rs`). Snapshots are lost by it, it has not been tried on real disks, and Docker's data
    and the machines' disks have to be put elsewhere by hand before the disk they are on has its turn.
  - *A new stick* without the folder `encryption` opens the disks with the passphrase, but cannot format another one encrypted, as it does not have the
    recovery key. It should ask for it.
  - *Speed with parity* has not been measured, and nothing was tried on real disks.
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
- **The web certificate is made here, brought, or gotten.** Let's Encrypt gives one for a domain of
  the user's since 2026-12-24, by a DNS record (tried with a test authority, not yet with Let's Encrypt
  itself and a real DNS provider). Not there: names with a wildcard, several names, other
  authorities, one's name made to lead to the server by Paritas. For those without a domain, Paritas
  could be a small authority that the user's computers are told of once. The one it makes
  keeps the old name when the host name changes.
- **The Console is a first version** (added 2026-12-21). Its terminal is
  Paritas' own, with no mouse in programs (`htop`, `mc`), no reflow of
  long lines when the window changes size, no links or images, and
  one session a page. It can be turned off (added 2026-12-24), which closes those open, and takes the
  password to turn on again; it does not ask for the password when it is opened.
- **The network diagram leaves some links out** (added 2026-12-21): it
  shows wired interfaces, VLANs, Docker and virtual machines, not bonds,
  bridges made by hand or Tailscale and WireGuard links, nor which shares
  and services listen where.
- **Silent damage is found by comparing, and mended when asked** (added 2026-12-23: file checksums, and
  the files at a parity check's mismatches; mending 2026-12-24). Next:
  - A file is repaired from what one plan gives. With two parity disks of which one is wrong too, the other
    could still give the right contents: both could be tried.
  - The files at a check's mismatches are only named: those with a checksum could be repaired from there.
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
- **File transfers are a first version** (added 2026-12-23; on a schedule 2026-12-24). Tried with SSH
  and Samba servers in the boot test, and its settings for FTP by hand with
  an FTP server; not with a real NAS of another make. Not there: made from the command line;
  keeping two folders alike (what is deleted here stays there); a limit on the speed; making a
  folder on the other computer; checksums compared after (size and time are); WebDAV, S3
  and others `rclone` speaks. With SCP, how much is left is not known, and
  one that is cancelled may leave a file cut short; so may any that is
  cancelled on its way to the other computer. Those on a schedule are done side by side if
  their times are the same, wake the disks, and are not held back by a parity check.
- **Remote access is Tailscale only** (added 2026-12-23), tried with a
  Headscale of the boot test's, not yet with an account at Tailscale. Not
  there: a certificate for the server's name in the network (`tailscale
  cert`), so browsers warn as on the local one; Tailscale's own SSH; using
  another device as this server's exit node or its routes; limits on what the
  other devices reach here but for Tailscale's own access rules; and plain
  WireGuard for those who want no coordination server.
- **Logins to the web page: what is not there.** Besides the administrator's password, since
  2026-12-31 a user can have a login of their own, as administrator, viewer or user; each can turn on a
  second step (codes of an authenticator app, and recovery codes). Not there: passkeys, a browser that is
  remembered, groups, roles made to measure (a user has the File Explorer only, not one container
  or VM), a list of who is logged in and who did what (the log names them), the same password for SMB and the
  page, or the system's own accounts (PAM). A viewer sees the paths of files found damaged. A wrong clock on the server makes the codes
  wrong: a recovery code or the console helps then.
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
- **Slowness is told of by count.** A disk that was slow is told of the second time, ten
  minutes or more after the first, and then each time there were twice as many (2026-12-24): a
  flash stick that is slow once, while much is written to it, is no news. A disk that is slow for
  hours without a pause counts once, and could be told of sooner.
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
  or from the image file has none, nor has a recovery drive until it has restored
  the settings: the web page asks for a code from the server's screen
  (2026-12-23), but on that screen, whoever is first chooses root's.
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
  for a few viewers; events (failures, progress, a rebuild done), which the control API does not
  have either, would be cheaper and more immediate.
- **The web page is tested in the demo only** (added 2026-12-21).
  `tools/web-tests` opens every page in a browser, at two sizes, and tries
  the main ones. Not tried there: uploads, making an array, adding users, touch, Firefox and
  Safari.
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
- **States between two looks are not notified.** The server compares the
  array's state every 10 seconds, so a rebuild that starts and ends between
  two looks is told only as finished, and a disk that goes missing and comes
  back as quickly not at all. Events could be sent where they happen instead.
- **Quiet hours and the daily summary are for every destination.** One could want
  the phone quiet at night but not the mail (2026-12-23). A burst outside of them (a disk
  failing with many read errors) still sends many: grouping them would help.
- **The demo sends nothing.** `paritas web --demo` records test sends as if
  they went, so delivery to real services is only checked on the VM (with a
  local catcher, not the real services).

## Security

Reviewed 2026-12-23 (the web server, logging in, uploads, the file browser, the console, names
given to programs, what is read from disks), by the same hands that wrote most of it. Found and
fixed: guesses of the password sent all at once were not all counted; eight slow downloads held up
the whole page; one address could take every connection; permissions were set by a file's name,
which someone writing to the share could have made a link meanwhile.

- **Disks that spin up in turn are a first version** (built 2026-12-25). Not tried on real SATA disks that sleep: two USB
  enclosures were asked, and refuse the question. SAS disks are not asked at all (they would answer REQUEST SENSE). Not yet: what
  each disk takes by its own data sheet, the cache and unassigned disks, spinning a disk down to stay under the limit, and the
  processor's part in the power.
- **What the allowlists do not do** (built 2026-12-25). Only the networks the server is in, private ones and Tailscale reach it,
  unless more is allowed (*Settings › Remote Access*). Not yet:
  - Each service has the same networks; there is no list of its own for one.
  - A container with an address of its own in the home's network counts as a device of its own: the lists do not cover it.
  - Tried in virtual machines (2026-12-25), not with Tailscale on, and not with a public address of a real provider.
- **Nobody else has reviewed it.** What the network reaches and the parity engine deserve a second
  reader before 1.0.0.
- **Hostile input is made up from a seed, not guided.** `hostile.rs` changes valid input at random
  (`PARITAS_HOSTILE_ROUNDS` for longer runs). A fuzzer that follows the code's paths (`cargo fuzz`)
  would get deeper.

## Docker

- **The included stacks are run before a release only** (2026-12-24), by a part of the OS's boot test
  that takes an hour (`stacks`): they start, stay up for 100 seconds, answer on their ports, and
  their programs may write to the folders in shares. What they do after that is not looked at.
  Their images are `latest`, so one that worked may stop to.
- **No NVIDIA graphics in containers** (2026-12-24): it needs NVIDIA's own driver, built for the kernel, and
  its container toolkit, as an optional package. Intel and AMD graphics are given by `/dev/dri`.
- **One template for virtual machines** (2026-12-24), Home Assistant OS. A machine whose download was
  cut short, as by a restart, has to be removed and made anew.
- **Docker is a first version.** Docker runs with the array, its data on
  one data disk, and Compose projects are kept with the settings and run
  from the web page or `paritas compose`. Not yet:
  - Newer images are told of (added 2026-12-23) by their tag only: not a new version under
    another tag, not from a registry that asks for a login, and not when a container of no stack
    was made anew by hand until the next day's look.
  - A project's variables (`.env`, added 2026-12-23), the passwords the templates make up
    among them, are on the stick and in its backups as they are, for root only. Compose's own
    `env_file: .env` and `secrets:` need files in the project's folder.
  - In 0.9.9 and 0.9.10 a shutdown or a restart could take five minutes, and leave the array unclean: the engine gave up
    on a container and left its filesystem mounted on the disk (seen on the ZimaBoard, 2026-12-26). Fixed in
    0.9.11: what it leaves is released. Why it gives up on a container that ended seconds before is Docker's own
    fault, and not looked into.
  - A stop of the service that was refused as a disk was in use could start Docker before its disk was mounted: it came
    up empty, and the containers were missing until the next restart (seen 2026-12-26 in a build for 0.9.11; by the
    code 0.9.10 does it too). Fixed in 0.9.11: the stop is tried again, and nothing is started in between.
  - Changing Docker's place (a disk, auto's choice, the boot stick)
    starts afresh: images, containers and volumes are not moved, and auto
    moves by itself when its disk is gone.
  - On the boot stick, Docker's image is outside the array and the
    stick's backups, wears the stick, is fixed in size (under 4 GiB, FAT's
    limit, though a 16 GB stick has room for more) and cannot be grown; and Docker still runs only while the
    array is started, though its data does not need it.
  - The web pages follow Portainer's (Templates, Stacks, Containers,
    Networks, Volumes, added 2026-12-21; Images and a container's console,
    2026-12-22), but there is no way to make a single container outside a stack
    (Portainer's *Add container*), or bulk actions on stacks.
  - What containers take is shown as it is now (added 2026-12-24), of the processor and the memory only: not
    their network and disk use, no history, and no sum for a stack.
  - Containers, networks and volumes have no `paritas` commands: only the
    web pages and the control socket reach them.
  - The templates are built into the page: no list fetched from a URL
    (Portainer's templates URL), and no logos; a new template needs a
    release. Their images are taken as `latest` or a major version.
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

## Virtual machines

- **Virtual machines are a first version** (added 2026-12-21). They run
  while the array is started, from the web page or `paritas vm`. Not yet:
  - Tried on hardware with Linux only (2026-12-21, on the test board):
    Alpine from its disc image, and Debian 13 installed from its own onto
    its disk, started with the array and shut down with it. Not yet Home
    Assistant or Windows. Their disks were as fast as the data disk under
    them (USB sticks: 5 MB/s written, so Debian took an hour), so a real
    disk is needed to measure the difference.
  - Secure Boot and a TPM (added 2026-12-23) were tried with the firmware
    only: Windows 11's installer was not run yet. Windows' disk encryption
    is tied to that TPM, kept unencrypted beside the machine's disk.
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
    second disk, no snapshots, no backup. A disk can be copied from an image (added 2026-12-24),
    but how far that is is not shown, and an image packed with xz or zip has to be unpacked first.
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
  - No limit on a machine's processor or disk use. What it takes of the processor and the memory is shown
    as it is now (added 2026-12-24), without a history; the memory is what QEMU has of the server, not what the
    machine's own system says it uses.
  - The screen is sent as drawn, not compressed as video: fine for
    installing and administering, not for films. No clipboard, no sound.

## Cache

- **A pool cannot be the cache, and there are no tiers** (asked about 2027-01-01). Left, in this order:
  1. *A pool as the cache:* chosen where a disk is chosen now. Two fast disks then serve apps and new files, where a cache and a pool need disks of their
     own today. A share's new files go to its folder in the pool, and the mover takes them to the array. What stays in the pool and what only waits there
     has to be told apart, and the pool needs room that waiting files may not take.
  2. *When files move,* for each share: after so many days without a change, or once the fast place is fuller than so much, the oldest first. The mover
     takes all of them daily now.
  3. *More than two places in a row* (NVMe, then SSDs, then hard disks): a share has a list of places, and the mover takes files one step down by
     the same rules. Back up only when asked: moving what was merely read wakes disks and wears SSDs.
  - Not: new files held in memory only. A power cut would lose them, and Linux already keeps what was read there.
- **No disks over the network: NVMe-oF, iSCSI** (asked for 2027-01-01). Shares give files to other computers (SMB, NFS), not whole disks. Left,
  in this order:
  1. *Giving disks:* a volume of a fixed size, kept as a file on the array or in a pool, that another computer uses as a disk of its own: for its
     virtual machines, databases or games. NVMe-oF over TCP first, as it needs ordinary network cards only, and iSCSI for what does not know
     it. Debian's kernel has both (`nvmet-tcp`, LIO); neither is in use here or was tried. To settle: who may connect (the allowlists, and a login for each volume),
     that the connection is not encrypted by itself, that two computers on one volume destroy its filesystem, and what snapshots and Mirror Backup make of a
     volume in use.
  2. *Using disks* of another computer or a shelf on the network, for a pool or the cache. As members of an array with parity only after it is clear what
     happens when the network fails: every disk behind it is gone at once.
  3. *Faster ways:* NVMe-oF over RDMA (RoCE, InfiniBand) and Fibre Channel, which need special cards. Only with somebody who has them to test.
- **The cache is a first version** (2026-12-18). One disk, or two that mirror each other, shares set to
  `no`, `yes`, `only` or `prefer`, and a mover that keeps owners, modes,
  times, extended attributes and hard links and leaves files in use.
  Tried with unit tests, the demo, `tools/vm-tests/cache-test.sh` on a
  loop disk, the OS boot test, and on the board with the 1 TB USB disk
  as the cache: 3 GB moved to the array of USB sticks (about 5 MB/s,
  parity's writes on flash), with a power cut in the middle of the copy;
  after it the file was whole on the cache, the copy cut short was
  cleared, and the next run moved everything. Not yet:
  - **A mirror is new** (added 2026-12-24): Btrfs on two disks, tried with virtual ones that were
    pulled out, brought back and exchanged, not yet with real ones. A cache with another
    filesystem has to be made anew for it. Its files are not checked at intervals (a *scrub*). Files
    whose copy-on-write is off, as some programs set it, have no checksums, so that a difference between
    the two disks is not noticed there. Going back to one disk is not offered.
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
  - **Virtual machines cannot be on the cache** (Docker can, since 2026-12-24), though they
    would be fastest there.
  - **Docker's data is not moved** when its place is changed: it starts afresh there. Moving
    it with its volumes and the projects' folders would spare setting apps up again.
  - The mover runs at a fixed time; Unraid also runs it when the cache is
    past a percentage full, which the mover thread could do.
  - The format of the settings (`shares.json`) gained the cache without a
    new version number: nothing was released before it.

## System settings and the stick

- **A clock set by hand drifts.** Without internet the time is set on the web page, and kept by the
  board's own clock while the server is off (since 2026-12-24). An NTP server on the local network
  can be named in the settings; taking the time from the browser at each visit would do without one.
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
  to (Synology and UGREEN let widgets be chosen).
- **The Dashboard's history is short and in memory** (added 2026-12-24). It goes back a day, and begins
  anew when the server starts, as writing it to the stick would wear it. It could be kept on the cache or
  a data disk that spins anyway, for weeks. A day's values are averages of 4 minutes, so a short peak
  does not show; the most in each could be kept too. The disks are added up: neither each disk's nor each
  network interface's own is shown, nor a cache's apart from the array's.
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
- **Stick backups leave the server only if someone sets it up.** They are on every data disk,
  but a fire, a theft or a lost array takes them all. A scheduled file transfer can send them to another
  computer (2026-12-24), and one can be downloaded; nothing reminds of either.
- **Restoring most settings needs a restart.** Shares and notifications restored by themselves are
  used at once (2026-12-23); users, Docker, the network and the rest are put on the stick and used
  at the next start.
- **A release is held in memory while it is installed.** A download or
  an upload (0.9.9: 573 MB) is kept in `/var/cache`, in the RAM that holds
  the whole system, until it is on the stick: a server with 2 GB has room,
  but little to spare. Unpacking straight from the download onto the stick
  would need none, at the cost of checking the signature only after.
- **Announcing releases is set on the web page only** (added 2026-12-21):
  `paritas system update` has no way to turn the daily look for a new
  release on or off, or to count development versions. And a new version is told of as *info*, which mail and push
  leave out unless that is chosen: whoever does not look at the page hears nothing of a beta that puts something right.
  (That a server with a beta is told of the next one without a box ticked comes with 0.9.10.)
- **Newer settings block every change, not only theirs.** A version that
  finds settings in a newer format (`format.json`) changes none, rather
  than knowing which files changed; and only the server's requests and
  the web password are held back, not the system's own records (health
  history, notifications, parity check records), which are kept apart and
  read leniently.
- **Going back a version drops newer settings** (read in the code, 2026-12-25). A version leaves out what it does not
  know when it reads the shares' settings, and writes the file without that at the next change. So whoever goes back
  to 0.9.9 from a version with snapshots, and changes a share, has no rule for snapshots any more, also after the next
  update, and nobody says so. The format's number (*Newer settings block every change*) was not raised for
  them, as that would block every change after going back. Wanted, in 1.0.0 already, as only the older version can
  do it: what is not known is kept and written back.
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
- **`serve.rs` has hardly any unit tests:** two, for 7,000 lines, and few in its parts (`serve/`). Most of it
  needs root and the ublk driver, so it is tested on the VM only.
- **UUID parsing** lives in the CLI; it belongs in `paritas-core` as
  `FromStr` for `Uuid`.

## Far off

- **No scale-out** (the last on the roadmap). One storage pool spread
  over several servers (GlusterFS, Ceph, or mergerfs over network
  mounts). It would change what Paritas is: per-disk filesystems with
  parity, in one box. Working with such a cluster (as a client, or as a
  storage node exported to it) would come before building one.

# Areas for improvement

A running list of things noticed during development that should be improved
later. Each entry says what was seen and why it matters. Remove an entry when
it is done (the commit that does it should say so).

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
- **Flushes per checkpoint.** Every checkpoint costs several rounds of flushes
  on every disk (bitmap, data, superblock copy A, superblock copy B). Flushes
  are now issued in parallel and checkpoints are every 512 MiB, but the cost
  per checkpoint could be lower, for example by flushing only the disks
  written.

## Reliability and data safety

- **Writing to a member's partition directly bypasses parity.** Each data
  disk's filesystem partition (for example `/dev/sdb2`) is visible to the
  system and can be mounted or written directly, which silently invalidates
  parity. While the array is started, Paritas should keep exclusive access to
  member disks (it does while running, via `O_EXCL`), and when it is stopped,
  should warn about, or stop udev and automounters from using, member
  partitions. Related: design doc §11, open question 3.
- **A damaged primary GPT hides the partitions.** The Linux kernel does not
  fall back to the backup GPT, so a disk with a damaged primary table has no
  partition devices until Paritas repairs it at array start. Consider
  repairing on `scan` too, or offering a repair command.
- **Folded-out disks keep their old superblock.** After a fold-out, the
  removed disk still carries the array's superblock and shows up as
  "foreign" at the next assembly. It should be marked as removed (or its
  metadata wiped, keeping the filesystem).
- **One unrecoverable operation blocks the others.** The operation furthest
  behind always runs first; if it cannot proceed (too many members lost),
  every step fails and other operations make no progress. Skip it, and
  report it, instead.
- **Real power-loss testing.** Crash recovery has been tested with `SIGKILL`
  and simulated crashes, but not with an abrupt VM power-off or hard reset,
  which also loses the disks' unflushed write caches.

## Usability

- **Stopping takes up to one step.** Ctrl-C stops after the current step,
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

## Code

- **The independent parity checker** (`tools/verify-parity.py`) is run by
  hand. Make it part of an automated test run on the VM.
- **UUID parsing** lives in the CLI; it belongs in `paritas-core` as
  `FromStr` for `Uuid`.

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
- **The first I/O error fails a member.** There is no retry, and no
  read-error correction: a single unreadable sector fails the whole disk.
  Like md, a read error should be answered by reconstructing the sector from
  parity and rewriting it, and only repeated or write errors should fail the
  disk. Timeouts need a policy too.
- **The daemon's death takes the devices with it.** If `paritas serve` is
  killed, its ublk devices disappear and mounted filesystems get I/O errors
  (parity stays consistent: the dirty bitmap covers it). ublk's user
  recovery (`UBLK_F_USER_RECOVERY`) would let a restarted daemon take over
  the devices with I/O queued meanwhile.
- **Stop checks only mounts and holders.** A process that has an array
  device open without mounting it (`dd`, a VM) is not detected, and its I/O
  fails when the devices stop. Check open handles too, and integrate with
  the shutdown order (design doc §10).
- **Block size can change.** The devices report the largest member logical
  block size at start. `replace` refuses a disk with larger blocks, but
  nothing records the size: an array created from mixed disks, or whose
  only 4 KiB-sector disk is missing at start, gets a different size, which
  some filesystems will not mount. Record a fixed size per array at creation.
- **Re-adding a stale disk rebuilds all of it.** A disk that dropped out
  briefly (a loose cable) is rebuilt in full, although only the regions
  written while it was out differ. A per-member record of those regions, as
  md's write-intent bitmap keeps, would let it catch up in seconds.
- **A replacement disk's extra space is unused.** A larger disk gets a data
  region of the old size (design doc §7.1). Growing a data disk (§7.4) and
  swapping in a larger parity disk (§7.5) are not implemented yet.
- **ublk device numbers are the slot numbers.** Another ublk user holding
  `/dev/ublkb0` stops the array from serving. Choose free ids and publish a
  stable name (for example a udev symlink per slot).
- **Real power-loss testing.** Crash recovery has been tested with `SIGKILL`
  and simulated crashes, but not with an abrupt VM power-off or hard reset,
  which also loses the disks' unflushed write caches.

## Usability

- **Replacing needs the array stopped.** `paritas replace` starts the array
  itself, so it cannot run while `paritas serve` does: replacing a disk means
  unmounting and stopping first. `Array::replace` works on a running array;
  it needs the control API to be reachable from the CLI and web UI.
- **`check` ignores Ctrl-C.** Interrupting it kills the process, leaving
  the array marked unclean (harmless for `--policy report`, which writes
  nothing, but the next start must look at the bitmap). It should stop
  cleanly between regions, as `run` does between steps.
- **A server started right after a killed one can fail.** The killed
  server's ublk devices take a moment to be removed, and creating devices
  with the same ids meanwhile fails with an unhelpful "io_uring IO failure".
  Wait and retry, and say what is happening.
- **Stopping `serve` needs a second Ctrl-C after unmounting.** A refused stop
  is forgotten; it could instead wait for the devices to be unmounted. The
  first Ctrl-C also prints a message meant for `run` ("stopping after the
  current step").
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

## Code

- **The independent parity checker** (`tools/verify-parity.py`) and the
  ublk failure tests (`tools/vm-tests/`) are run by hand. Make them part of
  an automated test run on the VM.
- **Test binary location on the VM.** The VM tests run whichever `paritas`
  is first in root's `PATH` (`/usr/local/sbin` there); a copy installed
  elsewhere is silently ignored. The scripts should take the binary as an
  argument, or check its version.
- **`serve.rs` has no unit tests.** It needs root and the ublk driver, so it
  is tested on the VM only.
- **UUID parsing** lives in the CLI; it belongs in `paritas-core` as
  `FromStr` for `Uuid`.

# Parity array design

- **Status:** Draft
- **Related:** [ADR 0002](../adr/0002-array-model.md) (array model), [ADR 0003](../adr/0003-userspace-parity-engine.md) (userspace engine)

This document describes how the Paritas array stores data and parity on disk, and how the parity engine (`paritasd`) handles writes, failures, rebuilds and changes to the set of disks.

## 1. Terms

| Term | Meaning |
|---|---|
| **Member** | Any disk in the array, data or parity. |
| **Data disk** | A member holding a filesystem. Identified by a permanent **slot** number. |
| **Parity disk** | A member holding parity. P (XOR) is parity 1; Q (Reed–Solomon) is parity 2. |
| **Data region** | The part of a member covered by parity (partition 2, see §2). Offsets in this document are relative to its start. |
| **Array device** | The ublk block device `paritasd` serves for one data disk, e.g. `/dev/ublkb3`. The filesystem is mounted from here, never from the raw disk. |
| **Region** | A fixed-size range of offsets (default 64 MiB) used for dirty tracking and progress checkpoints. |
| **Stripe** | All members' bytes at the same offset range. Concurrent writes to one stripe are serialised. |

## 2. On-disk layout

Every member uses a GPT partition table with two partitions:

```
┌──────────┬──────────────────────────┬───────────────────────────────────────────┐
│ GPT      │ Partition 1: metadata    │ Partition 2: data region                  │
│          │ (16 MiB, Paritas type)   │ (rest of disk, 1 MiB aligned)             │
└──────────┴──────────────────────────┴───────────────────────────────────────────┘
```

- **Partition 1 (metadata)** has the Paritas GPT type GUID `2d2ba867-ffb4-4505-bdfd-d380b8dba6dc` and this layout:

  | Offset | Size | Contents |
  |---|---|---|
  | 0 | 16 KiB | Superblock, copy A |
  | 32 KiB | 960 KiB | Out-of-date record, slot 0 (parity disks only) |
  | 1 MiB | 7 MiB | Dirty-region bitmap, slot 0 (parity disks only) |
  | 8 MiB | 7 MiB | Dirty-region bitmap, slot 1 (parity disks only) |
  | 15 MiB | 960 KiB | Out-of-date record, slot 1 (parity disks only) |
  | 16 MiB − 16 KiB | 16 KiB | Superblock, copy B |

- **Partition 2 (data region)**
  - On a **data disk**, it contains the filesystem directly (XFS, btrfs or ext4), or inside LUKS2 if the disk is encrypted ([ADR 0010](../adr/0010-encryption.md)), and uses the standard Linux filesystem type GUID. This keeps ADR 0002's promise: the disk can be mounted on any Linux machine without Paritas.
  - On a **parity disk**, it holds raw parity.
- Parity covers partition 2 only. Because every member uses the same metadata size, "data disk ≤ parity disk" holds at the partition level.
- **Exact placement:** partition 1 starts at 1 MiB; partition 2 starts at 17 MiB and ends at the last usable byte rounded down to 1 MiB, so disks of the same size always get the same data region. On a parity disk, partition 2 has the Paritas parity type GUID `99252c02-a7d9-42ef-bfe1-e51c48715132`, so tools do not mistake it for a filesystem. The partition names are `paritas-metadata`, `paritas-data` (`paritas-growing` for the moment that one is made larger, §7.8) and `paritas-parity`.
- **Finding members:** a disk is a member if its GPT has exactly one metadata partition; its data region is the partition that starts right after it. Members are identified by the UUIDs in their superblocks, never by device name or port. At assembly, a disk whose data region size or partition type does not match its member table entry is refused, unless it says that it was being made larger (§7.8).
- **Creating an array** wipes the first 18 MiB and last 1 MiB of each disk (old partition tables and filesystem signatures), zeroes the metadata partitions, and writes the GPT and superblocks. The parity disks start `rebuilding` from zero (§7.6), so parity is computed on first start.

> **Caution for users:** mounting a data disk read-write outside the array changes its contents without updating parity. The array marks the disk as possibly modified if its filesystem shows a mount it did not make, and recommends a parity check.

### 2.1 Superblock

Fixed size (16 KiB, enough for a full member table of 257 entries), little-endian, protected by CRC32C. Two copies; on read, the valid copy with the higher generation wins, and the other is rewritten. The exact byte layout is documented in `crates/paritas-core/src/format/superblock.rs`.

| Field | Notes |
|---|---|
| `magic`, `format_version` | `PARITAS\0`; version 1, or 2 for an array that has no parity disk (§7.7). |
| `array_uuid` | Same on every member. |
| `member_uuid` | The disk this copy is stored on. Its role and slot come from its member table entry. |
| `generation` | Incremented on every array state change (start, stop, member change). Detects stale members. |
| `region_size` | Bytes per region: a power of two from 1 MiB to 1 GiB, default 64 MiB. |
| `clean` | Cleared at array start, set at clean stop. |
| `member_table` | One 40-byte entry per member: UUID, role (data or parity), slot or parity row, state, data region size, and a progress checkpoint. |
| `checksum` | CRC32C of everything before it. |

Member states: `active`, `missing`, `rebuilding`, `folding_in`, `folding_out`, `missing_folding_in` and `missing_folding_out`. The folding states are for data disks only. A disk that fails while folding moves to the matching `missing_folding_*` state and keeps its checkpoint: its data is emulated where parity includes it and reported lost elsewhere. The checkpoint is used by every state except `active` and `missing`, and must be region-aligned or equal to the data region size. "Emulated" is not stored: it is how the UI describes a missing data disk that parity can reconstruct.

Decoding rejects anything that breaks a format rule, including a data disk larger than the smallest parity disk (ADR 0002, rule 4).

**Superblock updates.** Every superblock write increments the generation and goes to every present member. At assembly, a disk is *stale* (untrusted, must be rebuilt) only if the newest member table marks it missing. A disk whose own superblock is merely older, because a crash interrupted an update, has received every write and is used normally; its superblock is rewritten. This relies on one rule: **a member is marked missing in a persisted superblock before any write proceeds without it.**

Every member carries the full member table, so the array can be reassembled correctly from the disks alone, regardless of which ports they are plugged into, even if the boot device is lost.

### 2.2 Dirty-region bitmap

One bit per region of the largest data region (20 TB ÷ 64 MiB ≈ 300,000 bits ≈ 37 KiB). Stored on **every parity disk's** metadata partition, so tracking writes never wakes a sleeping data disk. See §5.

The bitmap has two slots written alternately (slot = sequence number mod 2), each with its own sequence number and CRC32C. A write torn by power loss leaves the previous copy intact, and the valid slot with the higher sequence wins. If neither slot is valid after an unclean stop, every region is treated as dirty. A 7 MiB slot holds about 58.7 million regions: 3.5 PiB at the default region size, or 56 TiB at the 1 MiB minimum.

### 2.3 Out-of-date record

For each member that dropped out while active, the parts of the array where its contents may no longer match the rest: where it was written, or would have been, while missing, and where a write may have been under way when it dropped out. It lets a disk that comes back (a cable, hub or controller that failed and was fixed) catch up by rebuilding only those parts, as md's write-intent bitmap does; a member without an entry is out of date everywhere, as before.

- **Granularity:** units of the smallest power-of-two multiple of the region size at which 16 entries fit in a slot (the region size itself up to about 30 TiB at 64 MiB regions). At most 16 members are tracked at once.
- **Storage:** on every parity disk, two slots written alternately with a sequence number and CRC32C, like the bitmap. The exact layout is in `crates/paritas-core/src/format/outdated.rs`. Old arrays have zeroes there, which is an empty record.
- **Trust:** the record is rewritten after every superblock change and stores the superblock generation. At assembly a record is used only if its generation equals the newest superblock's: any change it did not see (software that does not keep it, a crash between the two writes, every parity disk gone) makes every missing member untracked.

## 3. Parity maths

See [ADR 0004](../adr/0004-parity-coding-scheme.md). For data slot *i* with byte *Dᵢ* at offset *X* (0 if the disk's data region is shorter than *X*), parity row *p* is:

**Pₚ = ⊕ cₚ,ᵢ · Dᵢ** in GF(2⁸), polynomial 0x11D

| Row | Name | Coefficient *cₚ,ᵢ* |
|---|---|---|
| 0 | P | 1 (plain XOR) |
| 1 | Q | 2ⁱ (identical to Linux md RAID 6) |
| 2–5 | parity 3–6 | 1 / (2ᵖ⁻¹ + 2⁻ⁱ), i.e. Cauchy rows with xₚ = 2, 4, 8, 16 |

Consequences:

- **The slot number is part of the maths.** A disk's contribution to every parity row except P depends on *i*, so slots are permanent. Moving a disk to a different slot means removing it and adding it again.
- **Disks can be added to or removed from parity on their own.** Each disk's contribution (*cₚ,ᵢ · Dᵢ*) can be computed separately. Adding or removing a disk is therefore a pass over that disk and the parity disks only (§7).
- **Slot limit:** 251 data slots. Each slot uses the field element 2⁻ⁱ, and rows 3–6 use four other elements, which exhausts the 255 non-zero elements (ADR 0004).
- **Recovery:** one general routine. For each set of failed members (up to the number of parity disks), the matching submatrix is inverted once, cached, and applied to every stripe.

Computation uses ISA-L's SIMD routines where available, with a pure-Rust implementation as fallback and as the reference for tests.

## 4. Write path

A write to array device *i* at offsets [*X*, *X+L*) proceeds as follows:

1. **Lock** the affected parity offsets [*X*, *X+L*): parity there depends on every data disk, so overlapping writes to different array devices must not interleave. Operation steps, checks and the bitmap cleaner lock whole regions.
2. **Mark dirty:** if any affected region is not already marked in the bitmap, set it and persist it to all parity disks before continuing (§5).
3. **Choose an update method** for each stripe:
   - **Read-modify-write (RMW):** read old *Dᵢ*, old P and old Q. Compute Δ = *Dᵢ* ⊕ *Dᵢ′*, then P′ = P ⊕ Δ and Q′ = Q ⊕ gⁱ·Δ. Touches only disk *i* and the parity disks, so other disks can stay asleep.
   - **Reconstruct-write (RCW):** read the other data disks at the same offsets and compute P′ and Q′ from scratch. Fewer total reads for large writes, but wakes every disk.
   - **Automatic mode (default; not yet implemented, RMW is used until disk spin state is tracked):** use RCW when every other data disk in parity is readable and already spinning, and RMW otherwise. RCW reads more disks, but the parity disks, which every write must touch, are then only written, never read. That avoids a read-then-write on the busiest disks and makes large writes much faster (Unraid calls this "turbo write"). RMW never wakes a sleeping disk. Users can force either method.
   - **Data only:** where the target is not in parity (being folded in or out) or no parity is valid, only the target is written.
   - **Missing target:** where the target is missing or not yet rebuilt, it is not written. Its old contents are reconstructed for RMW, or skipped by RCW, and parity alone records the new data.

   Before choosing, a write is split into segments at every offset where any member's role changes: the end of each data region and each progress checkpoint. The implementation is `crates/paritas-core/src/engine/plan.rs`.
4. **Write** *Dᵢ′*, P′ and Q′.
5. **Unlock** and complete the I/O.

**Flush and FUA:** a flush on an array device flushes the underlying data disk and all parity disks (for now, every member disk). A FUA write completes only after the data and parity writes are durable.

**Alignment:** array devices report one logical block size, the array's, whichever disks are there, and a physical block size of at least 4 KiB. It is recorded in the superblock: 4 KiB for an array made since 0.4.0, so that disks with blocks of either size can join it. An array made before has none recorded; at its first start with a version that records it, it gets the largest logical block size of its members, since filesystems made on 512-byte devices may not mount on 4 KiB ones. A disk with larger blocks than the array's is refused.

**Serving:** each data slot is served as `/dev/ublkb<slot>`. Each device has several queues (one per CPU, up to 4), and each queue a pool of worker threads that run requests through the parity engine; a worker signals a finished request through an eventfd read queued on the queue's io_uring, and the queue thread completes it. The daemon runs in its own mount namespace, so filesystems mounted from the array devices do not pin them inside the daemon. It refuses to stop while any array device is mounted or held by another block device. The code is `crates/paritasd/src/serve.rs`.

**Discard (TRIM):** not advertised on array devices in the first version. A discarded block may read back as anything, which would silently break parity. Supporting it later means translating discards into "write zeros" with a parity update.

## 5. Crash consistency

If power is lost mid-write, a data disk and its parity can disagree (the **write hole**).

- At start, `paritasd` clears the `clean` flag. At clean stop, it sets it again and clears the bitmap.
- A region's dirty bit is cleared lazily, once the region has had no writes for a whole cleaning interval (2 s, so 2–4 s after its last write): the region is locked, every disk flushed, and the bit cleared and persisted. Hot regions stay dirty without extra metadata writes.
- **Recovery:** if the array starts unclean, `paritasd` recomputes parity from the data disks for each dirty region only, not the whole array. The array is usable during this resync.
- **Start-up order:** assemble; open every present member exclusively; repair damaged primary GPTs; write the next superblock generation (not clean, absent members marked missing) to every present member, which also repairs damaged or out-of-date superblock copies; then load the bitmap from the parity disks (cleared after a clean stop; all regions dirty after an unclean stop with no usable bitmap) and write it to both slots of every parity disk so they agree. Only then are dirty regions resynchronised. The code is `crates/paritasd/src/runtime.rs`.
- **Remaining risk:** if a disk fails before the resync finishes, rebuilt data in dirty regions may be wrong. Those regions are reported to the user by file, where the filesystem allows mapping offsets to files.
- **Future option:** a write journal on the cache SSD that records data and parity before they are written, as in md RAID 5's journal. This closes the write hole entirely, at the cost of SSD wear and write speed.

## 6. Failures and degraded operation

When a member fails (a write or flush error, a read error that cannot be corrected, or the disk disappears), it is marked `missing`, the generation is bumped, and the array keeps running. The request that hit the error is retried without the member; a write that had already written some members is retried as a reconstruct-write, since old contents may be gone. Errors in metadata writes and flushes (bitmap, superblock) fail the member the same way. There is no timeout policy yet.

**Read errors are corrected, not fatal.** A drive reports an unreadable sector as a read error, and remaps the sector when it is next written. So, as md does, a read error from a member (data or parity) is answered by:

1. **Locating** the unreadable blocks within the range being worked on: the range is read in 4 MiB chunks, a failing chunk in 64 KiB pieces, and a failing piece block by block, so an isolated bad sector costs three failed reads. More than 64 failed reads means the disk is failing as a whole: it is failed.
2. **Reconstructing** just those blocks from the other members, as for an emulated disk. Readable blocks are never rewritten, so parity that is wrong elsewhere cannot spread to good data.
3. **Rewriting** them, and reading them back to check. A rewrite that fails, or blocks that are still unreadable or read back wrong, fail the member.
4. **Retrying** the request, check or operation step.

The range is locked throughout, so no write changes it meanwhile. A member is failed after 20 corrected read errors since the array started, since a disk that keeps growing bad sectors is on its way out. Where too few other members are readable to reconstruct a block, only the request fails (the filesystem sees an I/O error for that block); failing the member would lose the rest of it too.

A read error in an operation step can leave the step part-done. A rebuild step can simply be run again, but a fold step cannot (folding a range twice undoes it), so after a failed fold step the range's parity is first recomputed for the old checkpoint, as after a crash (§7).

| Situation | Reads | Writes |
|---|---|---|
| **Data disk *k* missing** | Reads to *k* are reconstructed from P and the other data disks (or from Q if P is also unavailable). | Writes to *k* update parity only, by RCW: P′ = ⊕ (all other *Dⱼ*) ⊕ *Dₖ′*, and likewise for Q. Writes to other disks use RMW as normal. |
| **Parity disk missing** | Unaffected. | The remaining parity is updated; the missing parity is ignored. |
| **More failures than parity** | Surviving data disks remain readable. Failed disks are lost; their array devices return errors. | Writes to surviving data disks continue, with whatever parity remains. |

An array in that state starts only when asked to explicitly (`StartOptions::allow_lost`; `paritas start --force`, never the automatic start): the lost slots get no array device, and the others are served. Writes to them update parity by read-modify-write, which needs neither the lost disks nor their contents, so parity stays right for the lost disks as they were; when they come back they are brought up to date as in §6.1, usually with nothing to rebuild.

Device *k* while emulated is labelled `emulated` in the UI and API, so users know its data is being reconstructed and the array is unprotected against further failures.

### 6.1 Members coming back

When an active member fails or is not found at a start, it gets an entry in the out-of-date record (§2.3), seeded with the regions dirty at that moment, all under the state lock before any write proceeds without it. From then on, before a planned write that leaves missing members behind, its units are marked for them and the record persisted: for a write to data slot *k*, missing data disk *k*; for any write, and any fold step, every missing parity disk. A write that cannot be planned (too many members lost) marks nothing, since nothing is written.

At the next start, a member marked missing whose disk is found and which has an entry **comes back**: its disk is opened, it is counted as available when deciding whether the array can start, and before the array devices are served `bring_back` goes through every unit where a returning member is out of date:

1. **Rebuild:** the returning members out of date in the unit are reconstructed from the others (the returning members not out of date there count as sources).
2. **Accept:** if too many are out of date there at once to reconstruct them (a controller failed under load), the data disks are taken as they are and parity recomputed from them, as after a crash. Anything written there to a member while it was missing is lost; the user is told.
3. If parity cannot be recomputed either (a data disk is still missing), the unit is left, and the member stays missing.

Members with no units left become active again. A member found again without an entry is stale, as before: it must be replaced (rebuilt in full) or accepted with `paritas trust` (§7.6).

## 7. Member operations

All long-running operations are **resumable**: they record a checkpoint in the superblock at each completed region and continue from it after a reboot or restart. All are **throttled** by default to keep the array responsive, and run while the array is in use.

Each operation is a loop of region-sized **steps**: take the stripe lock, **mark the region dirty and persist the bitmap**, run the step, then advance and persist the checkpoint. Marking the region dirty first makes a crash mid-step safe. On restart, dirty regions are resynced against the last persisted checkpoint before the operation resumes. This matters for folding, which XORs a disk into or out of parity, so repeating a fold step without the resync would undo it. The implementation is `crates/paritas-core/src/engine/ops.rs`.

### 7.1 Rebuild (replace a failed data disk)
1. Partition the new disk, write a superblock with state `rebuilding` and checkpoint 0.
2. Walk the regions in order, reconstructing each from parity and the other disks onto the new disk.
3. Below the checkpoint, reads and writes go to the new disk normally. Above it, the disk is treated as emulated.
4. When the checkpoint reaches the end, mark the disk `active`.

Rebuilding a **parity** disk works the same way, recomputing parity from the data disks.

**Replacing** (`Array::replace` in `runtime.rs`; `paritas replace` in the CLI):

- Only a `missing` member can be replaced. Its entry keeps its slot or row, takes the new disk's UUID, and moves to `rebuilding` at checkpoint 0. The change is committed to every member's superblock, the new disk included, under the state lock, so no request sees it half-made. This works while the array is in use.
- The new disk's data region is made exactly the member's recorded size, even on a larger disk: every member's partition must match its table entry (§2), and parity's size sets the bitmap's size (§2.2). Using the extra space is §7.8.
- A disk with larger logical blocks than the array's devices is refused, since filesystems on them may not mount on the larger size (§4, Alignment).
- A stale disk (§2.1) is re-added the same way, by replacing its member with it, and is rebuilt in full.
- If the new disk fails during the rebuild, it is marked `missing` again and the checkpoint is lost; a further replacement starts over.

**Running operations.** Members rebuilding from the same checkpoint, with the same size, are rebuilt together in one pass that reads every source once; this is how a new array computes P and Q. A member that is behind goes first, and its step stops at the next member's checkpoint, so they meet and continue together. Each step covers several regions (512 MiB by default): all its regions are marked dirty in one bitmap write, and the checkpoint is persisted once at the end, so a crash repeats at most one step. Within a step, the members to be read are read in parallel, one thread per disk, and writes are issued in parallel.

### 7.2 Add a data disk (fold-in)
1. Assign the next free slot *n*, partition the disk, write a superblock with state `folding_in` and checkpoint 0.
2. Walk the regions: read the new disk's data, then update P and Q with its contribution (P ⊕= *Dₙ*, Q ⊕= gⁿ·*Dₙ*).
3. Below the checkpoint, the disk is a full member. Above it, writes to the disk do not update parity yet; the fold pass covers them when it gets there. The stripe lock prevents a write and the fold pass from racing on the same stripe.
4. The new disk can be formatted and used immediately.

**Pre-clear alternative:** if the user chooses to zero the disk first, as Unraid does, its contribution is zero and step 2 can skip the parity updates. This is slower overall, but a common way to stress-test new disks.

**Adding** (`Array::add_data_disk` in `runtime.rs`; `paritas add` in the CLI, `add_disk` on the control socket, *Add to array…* and Storage › Array › Assignment on the web page): only when every member is active. The disk takes the lowest free data slot and its whole data region, or, on a disk larger than the smallest parity disk, a data region that size (its partition is made so, and the rest of the disk is left unpartitioned; `array::create` does the same for the data disks it is given), so rule 4 holds; the `folding_in` entry is committed to every member's superblock under the state lock, as for a replacement. The server adds disks only with the array stopped, then starts it again, since each data slot's ublk device is created when serving starts; the fold runs in the background. Folding reads whatever the disk holds, so it needs no zeroing first: it is not erased beyond its new partition table.

**Adding a parity disk** (`Array::add_parity_disk`; `paritas add --parity`, `add_disk` with `parity`, an empty parity slot on Storage › Array › Assignment): only when every member is active, in the next parity row (Q after P; rows stay contiguous, up to `MAX_PARITY`). `ops::start_parity_add` appends a `rebuilding` entry with its checkpoint at zero, so the new row is computed from the data disks by the same rebuild steps as a replaced parity disk, and covers nothing until it is done (no more failures are survived meanwhile). It must be at least as large as the largest data disk, and is used only as far as the largest parity disk already in the array, which the dirty-region bitmap covers. Its bitmap slots are written at once, as for a replacement.

Whether a disk can be added, and where, is decided from the superblock and the disk's size alone
(`runtime/adding.rs`), so the server refuses one that cannot be before it opens the array.

### 7.3 Remove a data disk (fold-out)
The reverse of fold-in. The disk's contribution is XORed back out of P and Q region by region, in state `folding_out`. When complete, the slot is freed and the disk can be removed with its filesystem intact.

**A missing disk** (`missing_folding_out`) cannot be XORed out. It is taken out by recomputing every parity row from the *other* data disks, region by region (`ops::leave_step`): below the checkpoint parity excludes it, above it the disk is still emulated. As a step does not build on what parity holds, repeating it after a crash does no harm, unlike a fold step. The same step finishes the work when the disk fails while it is folded out. What was on the disk is given up, so it is emptied first.

**Taking a disk out** (`Array::take_out`; `paritas remove` in the CLI, `take_out` on the control socket, the disk's page on the web): only when every other member is active, and never the last data disk. While served, the server first takes the disk out of the shares and unmounts it, then commits the state, so nothing writes to it any more; its ublk device stays, unused, until the array stops, and is not made again. When the fold is complete, the entry is dropped from every member's superblock, and only then is the disk released (`MemberDisk::release`): its metadata partition is cleared and dropped from its partition table, which leaves an ordinary disk with its data region as its only partition. Cut short between the two, it is a disk that no array names.

### 7.4 Replace a data disk with a larger one
### 7.5 Replace a parity disk with a larger one (parity swap)

Both are one operation (`Array::start_swap`, `swap_step` in `runtime/swap.rs`; `paritas
swap`, control `change_disk`, *Change…* on Storage › Array › Assignment), which also changes a
disk that is failing for one as large. The first plan was to mark the member missing and
rebuild it (§7.1), which leaves the array with one failure less to survive for as long as
that takes. Instead the old disk stays the member until the new one has everything:

1. The new disk is partitioned with a data region of its whole size (for a data disk, no
   larger than the smallest parity disk, by rule 4), and becomes the *twin* of the old one,
   in memory only.
2. The member is copied range by range, each range locked against writes. A write to the
   member below the place reached goes to both disks (`MemberDisk::write_data`, which every
   write passes). An unreadable place of the old disk is corrected first, as for any read. The
   twin's errors end the operation and fail nothing else.
3. Beyond the old size the new disk is filled with zeros. For parity that is right, as no data
   disk reaches there. For a data disk it adds nothing to parity.
4. With no write under way, the table gets the new disk's UUID and size, and the dirty-region
   bitmap grows with the largest parity disk. The bitmap, the records and the superblock are
   written to the new disk *first*, then the superblock to every disk.

Before 4 nothing depends on the new disk, and no member says anything of it. A crash within 4,
after the new disk's superblock, finds the highest generation on the new disk, whose table
names it, and the others active: the old disk is then foreign.

**Going on after a restart.** The new disk has a *filling record* in its metadata partition
(two 4 KiB slots written alternately, with sequence numbers and CRC32C; the layout is in
`crates/paritas-core/src/format/filling.rs`): the member and its disk's UUID, how far the copy
is, and the superblock generation it goes with. It is written at the start, every 30 seconds
(after flushing the new disk, so that everything below the place recorded is there), and after
every superblock change. At a start the copy goes on if:

- the generation is the one found on the array's disks. An array that ran without the new disk,
  or was changed in any way, has another one, and what was copied is not used;
- the member is active, on the same disk;
- the bitmap survived, if the stop was not clean. The dirty regions below the place reached are
  then copied again before the copy goes on.

For that, a dirty bit is cleared only once the new disk, too, was flushed, and not while it
failed or still lacks something there. A new disk that failed keeps its places marked until the
change is given up, which blanks it, or, if it cannot be written to, raises the generation. A
data disk whose filesystem was written to elsewhere while the array was stopped ends the change
as well. An earlier version of Paritas sees a disk it cannot read, and raises the generation by
starting the array.

A data disk's served device keeps its size until the next start; its filesystem is grown when it
is mounted then.

### 7.6 New configuration (recompute all parity)
The fallback for anything else, such as reordering slots, recovering from a mistake or importing disks. Parity is recomputed from scratch from all data disks. The array is unprotected until it finishes.

**Accepting out-of-date disks** (`array::trust`; `paritas trust`, control `trust`, *Accept as it is…* on the web page) is the first piece of it: with the array stopped, named data disks that are marked missing but found are made active as they are, and every parity row whose disk is present restarts `rebuilding` from zero. Every data slot must be active afterwards. It is the way back when more disks dropped out at once than parity covers (a hub or controller failure) but the disks are fine.

### 7.7 No parity yet

An array can be made of data disks alone, and be given parity later. It is the same array with zero
parity rows, and little is special about it:

- **Its superblocks are of format version 2,** the only difference, so that a version that knows arrays with
  parity only refuses it rather than misjudge it. The first parity disk makes them version 1.
- **Nothing is recorded of writes.** The dirty-region bitmap and the out-of-date record are kept on parity disks;
  without any there is nothing that a crash could make disagree. The bitmap is in memory only, and covers the
  largest data disk.
- **A missing disk is not emulated:** its files are away, and the array starts without it only if asked
  (`--force`). Found again, it is active at once and as it is, since nothing was written in its place.
- **A disk that fails while served is *cut off*** (`Array::cut_off`; the same with parity that does not cover all
  of the slot). What it was given last may not have reached it, and any slot's flush may be the one that finds out, so
  from then on no flush of that slot succeeds, also once the disk is back: its filesystem stops. When the disk is back,
  the filesystem is unmounted, the slot reconnected, and the filesystem mounted anew, replaying its log.
- **Disks are added and taken out at once,** with nothing to fold.
- **The first parity disk** (`add_parity_disk`) can be of any size not smaller than the largest data disk, and is
  used in full. The bitmap grows to its size, and it is computed from zero like any parity disk that is
  rebuilt: until that is done, nothing is protected.
- There is nothing to check, so scheduled parity checks are left out.

### 7.8 Grow a data disk into the rest of its own disk

A data disk may hold more than its data region: it was larger than the smallest parity disk when it
was added, or it replaced a smaller one. Once rule 4 allows for more, its data region is made larger in
place (`Array::start_grow`, `grow_step`, in `runtime/growing.rs`; `paritas grow`, control `grow`):

1. **Zeros.** While the array is served, the disk is filled with zeros from the end of its data region
   to where that is to end. No partition is there, and nothing of the array reads or writes there. A
   partition that someone else made behind the data region is the limit. Errors end the operation only.
   A *growing record* in the metadata partition (in the slots of the filling record, which a member never
   has, with a magic of its own; `crates/paritas-core/src/format/growing.rs`) says how far it is. It is
   written every 30 seconds, after a flush, and names the disk by its member's UUID, which is
   new for every disk that is made a member.
2. **The size**, at the next start, before anything uses the array. For parity, a disk counts as zeros
   beyond its data region (§3), and zeros are what it holds there by now: parity is right for the old size
   and the new one, so no parity is written, and it does not matter in which state the other members are.
   What the record says is not taken on trust alone: 17 places of 1 MiB are read, since a copy of
   a disk made by its partitions has the record without the zeros. The size is that of the smallest parity
   disk by then, if that is less. A disk that was ready and does not grow is told of, with why.

The size is in the disk's partition table and in the member table on every disk, which cannot be
written at once. In order:

- The partition table, with the partition larger *and named `paritas-growing`*: one write, so never one
  without the other. The backup table is made durable before the primary is touched, so that one of them is
  whole at any moment.
- The superblock, as at every start.
- The partition table again, with the partition's usual name, and the record is erased.

`check_against` takes a partition that is larger than its member table entry for right if it has that name.
A crash after the first step finds the old size in every superblock: the array is as it was, and
that start does it again, or puts the partition back if there is no record. A crash among the superblocks
finds the newest one with the new size, which the partition has already; no superblock ever names more than the
partition holds. Versions before 1.1.0 refuse a disk between the first two steps, and take it as it is
before and after.

## 8. Parity check

A scheduled, throttled, resumable pass that reads every member region by region and recomputes P and Q to compare.

- **P mismatch only:** with P alone, it is impossible to say which disk is wrong.
- **P and Q both present:** the RAID 6 syndrome identifies a single corrupt member at that offset.
- **btrfs or ZFS data disks:** filesystem checksums can also identify the corrupt disk.

Ranges where a data disk in parity is unreadable cannot be checked and are reported as skipped.

**Locating the corrupt member.** At each mismatched offset the check computes a syndrome per parity row (stored ⊕ expected), assuming at most one member is wrong there:

- **One non-zero syndrome:** that parity row is wrong.
- **Every syndrome equal to c(r, j) · e for a single data slot j:** data disk j is off by e. With two or more parity rows this identifies j uniquely, because the coefficients are distinct (ADR 0004).
- **Anything else,** or only one parity row: not attributable.

**While served** (`crates/paritasd/src/check.rs`, `serve.rs`): the server checks one region at a time, under the region's range lock, between operation steps and with a short pause between regions, so file I/O goes on (only requests to the region being checked wait). A check waits while a rebuild or fold runs, or while any member is not active (it could only skip what it cannot read, and on the hardware test board a hub failure under a check otherwise had it skip 9.4 GiB). Its position and findings are saved every 10 s, so it resumes after a restart; a schedule (every 30 days by default, from the last finished check) starts report-only checks. These can be kept to hours of the day (`Book::hours`, `quiet.rs`): outside them a scheduled check neither begins nor goes on. Each check ends in a notification and a history record.

**Policy options:**

- *Report:* count and attribute mismatches, change nothing. Default for scheduled checks.
- *Rewrite parity:* make parity match the data. Used to resync dirty regions after a crash.
- *Repair:* fix the identified member, data or parity, and rewrite parity elsewhere. Rewriting parity is the safe default, since the filesystem's own data is what users see.

## 9. Power management

- Idle data disks can spin down. RMW writes (§4) and bitmap updates (§2.2) never wake a data disk other than the one being written.
- Parity disks spin up for any write, so they see the most wear and should be the most reliable disks.
- Reads touch only the disk being read, unless that disk is emulated.
- **Spinning up in turn (optional, `paritas spin-up`, *Storage › Settings*):** disks that sleep come up one after another or a few at a time, or wait for each other above a power limit, so a large chassis does not draw every drive's peak spin-up current at once. It counts while the array is served, not when the server is switched on.

## 10. Components

| Component | Role |
|---|---|
| `paritasd` | Daemon: assembles the array from superblocks, serves ublk devices, runs the write path and member operations. |
| `paritas-core` (Rust crate) | Pure logic: on-disk format, parity maths, region and stripe state machines. No I/O, so it can be tested exhaustively. |
| `paritasd` (Rust crate) | Library and daemon: direct I/O on member disks, GPT, superblock and bitmap persistence, disk scanning, array creation and assembly, the concurrent array runtime (`runtime.rs`), serving array devices through ublk (`serve.rs`), filesystems on them (`fs.rs`), and the control API (`control.rs`). |
| Shares (`shares.rs`) | User shares as on Unraid: share `media` is the top-level folder `media` on each data disk, mounted as one at `/mnt/user/media` by mergerfs (one mergerfs mount per share, started in the system's mount namespace like the disk mounts). Each disk's folder is a branch: `RW` on disks the share may use, `NC` (no new files, existing ones seen) on others holding its folder. Allocation maps to mergerfs create policies: most-free `mfs`, fill-up `ff`, least-used `lup`, with `ep…` (existing path) when folders are kept together; plus `minfreespace` and `moveonenospc`. Settings live in `/etc/paritas/shares.json`; shares are also discovered as top-level folders. Changes, and disks formatted later, are applied to mounted shares through mergerfs's control file (`.mergerfs` xattrs), without remounting. `/mnt/user` is a 1 MiB tmpfs holding the mount points. Shares are mounted after the disks and unmounted before them; a busy share refuses the stop like a busy disk. mergerfs keeps every file whole on one disk, so a disk lost beyond parity takes only its own files. A Paritas FUSE filesystem could replace mergerfs if cache pools or tiers need more control. mergerfs runs with `noforget` and `inodecalc=path-hash` so that NFS file handles stay valid. With a cache, its folder for the share is the first branch: `RW` with its own minimum free space (mergerfs's per-branch `=RW,BYTES`) and the `ff` create policy for shares that write to it, so new files go to the cache until it is short of room and then to the data disks in order; `NC` for the others; and the data disks become `NC` for `only` while the cache is there. |
| A new boot drive (`stick_copy.rs`, `serve/sticking.rs`) | A disk in no use, erased as by `erase.rs`, gets a GPT with one EFI system partition, FAT32 and called `PARITAS`, as the image has it, and every file of `/boot`; each is read back from the drive and compared, and what differs, as settings are saved meanwhile, copied again. Its partition and filesystem have IDs of their own; the name is the same, so only one of the two may be there at a start. |
| Snapshots (`snapshots.rs`, `serve/snapping.rs`) | A share's folder on each disk copied into `.snapshots/<share>/@GMT-…` on the same disk, by one thread: regular files by `FICLONE`, or as a hard link to the same file in the snapshot before if its change time is older than that one. Change times say nothing of a folder renamed to another's name, so each folder of a snapshot has the inode of the one it was made of in an attribute (`trusted.paritas.folder`), and what is in a folder that does not match is copied anew. Made in `.snapshots/.new` and renamed when whole; removed by a rename to `.snapshots/.gone`, and deleted there. Folders are opened one from the other with `O_NOFOLLOW`. Whether anything changed since the last is found from XFS's own counters in `/sys/fs/xfs/<dev>/stats` (Btrfs: its generation), without the disk; only if they moved are the change times gone through. Files stay on their disks while one is taken (`Shared::files_stay`); who needs a disk has the thread let go of it (`Shared::snapshots_wait`). `follow` takes the snapshots' copies of a file along when it is moved to another disk. A read-only mergerfs at `/mnt/snapshots/<share>` shows those of all disks as one, and Samba's `shadow_copy2` finds them there. |
| Cache (`cache.rs`) | One disk outside the array, found by its filesystem's UUID (`blkid -U`), mounted on `/mnt/cache` after the data disks and unmounted after the shares. `cache set` writes a GPT with one partition named `paritas-cache` (the disk's first 2 MiB and last MiB zeroed first) and formats it. Its settings (UUID, filesystem, minimum free, the mover's time) are in `shares.json`. Shares choose `no`, `yes`, `only` or `prefer`, as on Unraid. The mover runs on its own thread, at the set local time once a day or when asked, one run at a time; a stop asks it to end after its file and waits up to 30 s. It moves file by file: a write lease (`F_SETLEASE`, `F_WRLCK`) is taken on the source, which the kernel grants only if no one has the file open for writing anywhere (any mount namespace, NFS and Samba included) and breaks when someone opens it; the copy goes to `.paritas-mover/moving` at the top of the destination's filesystem (outside the shares; each run starts by emptying that folder on the cache and every data disk, so a copy cut short by a crash is not left behind) in 4 MiB chunks, checking the lease, is fsynced and given the source's owner, mode, extended attributes and times, then renamed into place with `RENAME_NOREPLACE`, the folder synced, the lease checked once more, and the source unlinked. Hard links are kept by linking later names to the first one's new path within a run. The data disk for each file is chosen as the share's allocation says (`choose_disk`: most free, fill up or least used, among disks with room for it plus the share's minimum free, and with keep together only those holding its deepest existing folder). Writes to `/mnt/diskN` go through the array, so parity is kept as for any write; the cache itself has no redundancy. |
| Encryption (`crypt.rs`, `converting.rs`, `serve/locking.rs`, `serve/converting.rs`) | LUKS2 on the array device, so that parity is made of what is encrypted: [ADR 0010](../adr/0010-encryption.md). The filesystem is mounted from `/dev/mapper/paritas-disk<N>`, and after a start everything that needs one waits for the passphrase. An array that has files is encrypted one disk after the other. |
| Several arrays (`arrays.rs`, `serve/whose.rs`, `serve/apart.rs`) | One server serves all of them, with disk numbers that are unique on the machine: [ADR 0008](../adr/0008-several-arrays.md). |
| Pools (`pools.rs`, `serve/pooling.rs`) | Btrfs over several disks beside the arrays, mounted at `/mnt/pools/<name>`. Parity does not cover them: [ADR 0009](../adr/0009-storage-pools.md). |
| Disk health (`health.rs`) | `smartctl -j -a -n standby` per member disk (retried with `-d sat` for USB bridges smartctl does not know), judged from its JSON rather than its exit status: `smart_status.passed`, exit bit 4 (pre-fail attribute past threshold), ATA attributes 5, 197, 198, 199 by raw value, SCSI grown defects, NVMe critical warning, media errors and percentage used, and temperature against limits (hard disks 45/55 °C, SSDs 60/70 °C). States: ok, warning, failing, standby (spun down: not woken; the last reading is kept), unavailable (no SMART: not a fault). Serve reads every 30 minutes on its own thread into a cache kept across stops and starts, logs and notifies changes for the worse (a worse state or a growing count; temperature alone only through the state), and puts each reading in the member status; `check_health` reads now. Each reading is appended to a JSON-lines history per disk, keyed by model and serial number (`/var/lib/paritas/health/`), when its state or a count changed or a day has passed, trimmed to the newest 1500 past 2000. Self-tests: `smartctl -t short|long` and `-X`, and `-c -l selftest` for progress, estimated durations and the disk's log (ATA and NVMe); serve watches a test it started and notifies its result. |
| Notifications (`notify.rs`) | Levels info, warning and alert. Serve compares a snapshot of the array (redundancy, each member's state and read errors, data disks' use) every 10 seconds and turns differences into notifications: missing disks, protection lost and regained, rebuilds, parity changes, corrected read errors, disks crossing the full levels (with 2 points of hysteresis); plus health changes, self-test results and the array starting, stopping or failing. The newest 200 are kept in `/var/lib/paritas/notifications.json`, with read marks. A sender thread delivers each to the destinations whose level it meets, in parallel: email over SMTP (lettre; STARTTLS, TLS or plain, webpki roots) and push over HTTPS (ureq): ntfy (JSON to the server root with the topic), Gotify, Pushover, Telegram, Discord, Slack and a generic JSON webhook. The last result per destination is kept for display. Settings in `/etc/paritas/notify.json` (0600); secrets go out as `********` and are merged back by destination id when saved, so the web page never holds them. |
| Network sharing (`exports.rs`, `users.rs`) | Each share's SMB and NFS settings live with its others in `shares.json`. While shares are mounted, serve renders Samba share sections into `/etc/samba/paritas-shares.conf` (which `smb.conf` includes) and NFS exports into `/etc/exports.d/paritas.exports`, rewriting them only when they change, then runs `smbcontrol smbd reload-config` (and `close-share` for shares dropped) and `exportfs -ra` in the system's mount namespace. Unraid's model: SMB public (guests write), secure (guests read, a write list writes) or private (`valid users` plus a write list); `force group = users`, masks `0664`/`2775`; NFS `all_squash` to `nobody:users`, with a stable `fsid` per share (a hash of its name: FUSE filesystems need one). Both files are emptied before shares are unmounted, at stop and when a share is removed. Users are system accounts (`useradd -M -N -g users -s nologin`, comment `Paritas user`) with a Samba password (`smbpasswd -a -s`); only marked accounts are listed or changed. Share folders are made `root:users` `2775`. |
| Filesystems (`fs.rs`) | Once the devices are up, `paritas serve` mounts each one holding XFS, Btrfs or ext4 at `/mnt/disk<N>`, as Unraid does, and `paritas format` (or the web page) makes one on a device on which `blkid -p` finds nothing (`mkfs.<type>`, without discards, labelled `disk<N>`), then mounts it. The server runs in its own mount namespace, so that mounts made elsewhere do not pin its devices; it mounts and unmounts through `mount`/`umount` child processes that enter the system's namespace (`setns` on `/proc/1/ns/mnt`), and reads space through `/proc/1/root`. Mounts are found in `/proc/1/mountinfo` by device number or source (Btrfs shows an anonymous number). Stopping unmounts its own mounts; if one is busy it names the processes with a file, directory or root in it (`/proc/*/fd`, `cwd`, `root`), mounts the others again and refuses; it also refuses while a device is mounted elsewhere, held by another block device, being formatted, or still cannot be opened with `O_EXCL` after unmounting (a mount in another namespace). Status carries each device's filesystem, mount point, space and mount error. |
| `paritas` CLI (`paritas-cli` crate) | Start/stop the array, add/remove/replace members, run checks, show status. `paritas serve` is the daemon; while it runs, `status`, `replace` and `stop` go through its control socket, and commands that would start the array themselves are refused. Reference: [`docs/cli.md`](../cli.md). |
| Control API | A Unix socket, `/run/paritas/control.sock`, in a directory only root can enter. Each connection carries one request and one answer, each a line of JSON: `{"request":"status"}`, `{"request":"disks"}` (the disks not in the array, and whether each is blank, a member of this or another array, has data, or is in use by the system), `{"request":"replace","member":"disk2","disk":"/dev/sdf","force":false}`, `{"request":"detach","disk":"/dev/sde"}` (spin a disk not in the array down and detach it, for hot-swapping; `hotplug.rs`), `{"request":"rescan"}`, `{"request":"format","member":"disk2","filesystem":"xfs"}`, `{"request":"shares"}`, `{"request":"save_share","config":{…}}`, `{"request":"remove_share","name":"media"}`, `{"request":"users"}`, `{"request":"add_user","name":"alice","password":"…"}`, `{"request":"set_password",…}`, `{"request":"remove_user","name":"alice"}`, `{"request":"check_health"}`, `{"request":"notifications"}`, `{"request":"notify","level":"warning","subject":"…","body":"…"}`, `{"request":"set_notify_settings","settings":{…}}`, `{"request":"test_notify"}`, `{"request":"disk_detail","member":"disk2"}`, `{"request":"self_test","member":"disk2","test":"short"}`, `{"request":"set_clock","time":1765500000}` (Paritas OS only, when NTP does not keep the clock: `clock_settime`, and `state/clock` on the stick so the next boot moves a clock that is behind forward to it), `{"request":"create","parity":["/dev/sdb"],"data":["/dev/sdc","/dev/sdd"],"erase":false}` (only while no array is found; then it starts), `{"request":"add_disk","disk":"/dev/sde","erase":false}` (while the array is served, too; a stopped one starts with it), `{"request":"trust","members":["disk 2"]}` (only with the array stopped; then it starts), `{"request":"start","force":false}` or `{"request":"stop","exit":false}`, answered by `{"status":{…}}`, `{"stopped":{…}}` (with the array stopped), `{"disks":[…]}`, `{"done":"<message>"}` or `{"error":"<why>"}`. Requests are answered on their own threads, alongside the maintenance loop; a stop request waits to hear whether the stop was refused. Used by the CLI and the web UI. |
| Web interface (`paritas-web` crate) | `paritas web`: a separate process, so a fault in it cannot affect the array, serving a status page (static HTML, CSS and JavaScript built into the binary, no build step) and a JSON API relaying the control API. HTTP/1.1 with hyper on a small tokio runtime, requests answered on blocking threads; HTTPS with rustls (aws-lc-rs), with a self-signed certificate made at first start (rcgen) and kept in `/var/lib/paritas`, or one supplied, and plain HTTP on that port, or on a second plain port (`--redirect`, port 80 on the Paritas OS), redirected. Slow clients are cut off after 10 seconds of handshake or headers; bodies are limited to 16 KiB. Listens on localhost by default and then checks the `Host` header against DNS rebinding; sends a strict content security policy. Logged in, it replaces missing disks (never forced: only blank disks or the member's own), optionally spinning the old disk down and detaching it first for hot-swap bays, and stops the array. One administrator password, an argon2id hash in `/etc/paritas/web-password`, chosen on the page while none is set, with a setup code that is shown on the server's screen (HTTPS or localhost only, under a lock, then logged in) or with `paritas web-password`; sessions in memory, in an `HttpOnly`, `SameSite=Strict` cookie, plus a per-session CSRF token in a header and `Origin` and content-type checks on every change; failed logins rate-limited. Logging in over HTTPS (with a `Secure` cookie, and `Origin` checked against `https://`) or on localhost; over plain HTTP elsewhere, read-only. |
| Paritas OS ([ParitasOS](https://github.com/ParitasStorage/ParitasOS): `os/`, `paritas-usb` crate) | [ADR 0005](https://github.com/ParitasStorage/ParitasOS/blob/main/docs/adr/0005-os-image.md), [guide](https://github.com/ParitasStorage/ParitasOS/blob/main/docs/os.md). A Debian 13 system built by `os/build.sh` with `mmdebstrap` into one squashfs image, booted from a FAT32 USB stick labelled `PARITAS` by Debian's signed shim and GRUB, copied to RAM by `live-boot` (`toram`) under a RAM overlay. `paritas-flash.service` mounts the stick at `/boot` early and maps `config/` in (bind mounts for `/etc/paritas`, `/var/lib/paritas` and Samba's private folder; users, SSH keys, network files and host name copied in), before the network and Paritas start. `paritas user` saves the users' passwd and shadow lines to `/boot/config/users` when that folder's parent exists. `paritas-usb` partitions and formats a stick and copies a release in (or replaces only `EFI/` and `paritas/` on update), from the build's zip or folder. The web unit is overridden to listen on `[::]:443`. System settings (`system.rs`): host name, time zone, network (DHCP, or one fixed address written as `10-paritas.network`, ahead of the default `80-wired.network`, then `networkctl reload` and `reconfigure`), root's SSH keys and console password; each is written to the stick's file that `paritas-flash` reads at boot and to the running system (through `/proc/1/root`, as serve runs in its own mount namespace), only where `/etc/paritas-release` and `/boot/config` exist, and refused elsewhere. All are checked first (no newlines or `..` reach a file), and the network is changed last. |
| systemd unit | `contrib/systemd/paritas.service` runs `paritas serve --wait 120` after udev settles, and `paritas stop --exit` on shutdown. The server outlives the array: `serve::daemon` binds the control socket and enters a private mount namespace once, then loops: start the array (at once unless `--no-start`, otherwise on a `start` request), serve it until a stop is asked for and allowed, stop it cleanly, and wait, answering requests from an idle handler (status as found on the disks by `inspect`, start, disks, rescan, detach, users) until the next start or an exit. A start request is checked first (members not found need `force`) and answered at once; the client polls status. With an explicit device list, the disks the array last used are added to it, so a replacement is found at the next start. | `contrib/systemd/paritas-web.service` runs the web interface sandboxed: root only for the socket, with no capabilities, no devices and a read-only file system. The server mounts and unmounts the filesystems on the array devices itself; with `--no-mount`, fstab entries with `x-systemd.requires=paritas.service` order their unmounting before the array stops. |

**Start-up order:** `paritasd` assembles the array and serves the array devices, then mounts the filesystems and starts shares, containers and VMs. Shutdown reverses this, and the array is marked clean only after every array device is closed.

## 11. Open questions

1. **Write journal (§5):** whether to include it in the first version, and its on-disk format.
2. **Region size:** 64 MiB is a guess. Smaller regions mean faster crash resync but more frequent bitmap writes. To be benchmarked.
3. **Detecting outside mounts (§2):** how reliably each supported filesystem records its last mount.
4. **Minimum kernel and ublk features:** confirm the exact ublk feature set needed (user recovery, user copy or zero-copy) against the 6.12 LTS series.
5. **Error policy:** timeouts before a member is marked failed, how to treat a slow-but-alive disk, and whether the read error budget (§6) should decay over time.

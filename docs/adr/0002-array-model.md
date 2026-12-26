# ADR 0002: Array model — dedicated parity over independent, mixed-size data disks

- **Status:** Accepted
- **Date:** 2026-12-11

## Context

The defining feature of Paritas, as of Unraid, is an array that protects many disks of different sizes with one or more dedicated parity disks, and that can grow one disk at a time. This is the most important feature of the project.

## Decision

The Paritas array follows these rules:

1. **Dedicated parity disks.** One or more disks hold only parity. Parity covers every data disk in the array. (From 1.1.0 on, an array can begin with none, and get parity later. Until then nothing in it is protected, and earlier versions refuse it.)
2. **Independent data disks.** Each data disk holds its own complete filesystem. Data is never striped across disks. Any data disk can be read on its own, in another machine, without the array.
3. **Position-aligned parity.** The parity at byte offset *X* is computed from the bytes at offset *X* on every data disk. A data disk smaller than *X* contributes zeros at that offset.
4. **Mixed sizes.** A data disk may be any size up to the size of the smallest parity disk. No other size rule applies. (The rule is on the data region: a larger disk is still accepted, with a data region as large as the smallest parity disk's and the rest of it left unused.)
5. **Grow one disk at a time.** A disk of any allowed size can be added to an existing array without rebuilding or reshaping the other disks.
6. **Partial-failure safety.** If more disks fail than parity can cover, only the failed disks' data is lost. Data on every surviving disk remains readable.
7. **Parity algorithms.** Parity 1 is XOR (P). Parity 2 is Reed–Solomon over GF(2^8) (Q), as in RAID 6. Additional parity disks, if supported, extend the same code.

## Consequences

- Usable capacity is the sum of the data disks; parity disks add none.
- Reads come from a single disk, so read speed is that of one disk. Disks not being accessed can stay spun down.
- Every write must also update all parity disks, so write speed is bounded by the parity disks.
- Upgrading to a data disk larger than the current parity requires first replacing the parity disk(s) with larger ones.
- How parity is computed and kept up to date (kernel driver, userspace block device, or other) is a separate decision.

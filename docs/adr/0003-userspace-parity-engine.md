# ADR 0003: Implement the parity engine in userspace with ublk and Rust

- **Status:** Accepted
- **Date:** 2026-12-11

## Context

ADR 0002 defines the array model. Parity must be kept up to date in real time, on every write. The code that does this sits between each data disk's filesystem and the physical disks. Options considered:

- **A. Custom kernel block driver** (Unraid's approach): fastest, but a bug can crash the system or corrupt data, and the driver must be maintained against every kernel release.
- **B. device-mapper target:** cleaner kernel framework, same risks as A, and a poor fit because every data disk's device shares parity state with all the others.
- **C. Userspace block device using ublk:** a normal program serves block devices through io_uring at near-kernel speed.
- **D. Scheduled parity (SnapRAID-style):** simple, but data written since the last run is unprotected. Does not meet the real-time requirement.

## Decision

Paritas implements the parity engine as a userspace daemon, `paritasd`, written in Rust. It serves one ublk block device per data disk. Each data disk's filesystem lives on its ublk device.

## Rationale

- **Fault isolation:** a bug crashes a process, not the kernel. ublk's user-recovery mode holds I/O while the daemon restarts, instead of failing it.
- **Safety and speed of development:** Rust's memory safety, plus ordinary tools for debugging, unit testing, property testing and fuzzing. The engine's core logic can be tested without real disks.
- **Kernel independence:** no out-of-tree module to rebuild for each kernel, which keeps the kernel policy flexible.
- **Fast parity maths:** Intel ISA-L (BSD-licensed, GPL-compatible) provides SIMD erasure coding. A pure-Rust implementation serves as fallback and reference.

## Consequences

- Throughput and latency will be somewhat worse than an in-kernel driver. To be measured; for spinning disks the disks themselves should dominate.
- Requires a kernel with ublk and its recovery features. Target: the 6.12 LTS series or newer, with `CONFIG_BLK_DEV_UBLK` enabled.
- If profiling shows the userspace path is a real bottleneck, the hot path can move into a kernel module later. The on-disk format is independent of where the engine runs, so this needs no data migration.
- The daemon is critical infrastructure: it must start before any array filesystem is mounted and shut down after all are unmounted.

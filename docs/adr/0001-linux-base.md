# ADR 0001: Build Paritas on Linux, not BSD

- **Status:** Accepted
- **Date:** 2026-12-11

## Context

Paritas aims to match Unraid's feature set: a mixed-drive parity array, containers, VMs with hardware passthrough, and broad support for consumer and server hardware. Hardware support, especially for HBAs, NICs and GPUs, is a top priority.

## Decision

Paritas will use the Linux kernel.

## Rationale

- **HBAs:** Linux covers every common family (`mpt3sas`, `megaraid_sas`, `aacraid`, `smartpqi`). FreeBSD is strong for LSI but weaker elsewhere.
- **NICs:** Linux supports almost all consumer and server NICs, including the Realtek and Aquantia/Marvell multi-gig chips common on desktop boards. FreeBSD support for these has historically lagged or been unreliable.
- **GPUs:** NVIDIA's full driver stack (CUDA, NVENC) exists only for Linux. Intel (`i915`/`xe`) and AMD (`amdgpu`) drivers land in Linux first; FreeBSD ports them later. Hardware transcoding and passthrough are core NAS use cases.
- **Containers:** Docker/OCI depends on Linux kernel features, and the app template ecosystem users expect assumes Linux.
- **Virtualisation:** KVM with VFIO passthrough is mature. bhyve passthrough, especially for GPUs, is limited.
- **Precedent:** Unraid is Linux-based. TrueNAS has shifted from FreeBSD (CORE) to Linux (SCALE) for similar reasons.

## Consequences

- OpenZFS on Linux gives ZFS parity with FreeBSD, so ZFS remains an option for pools and single-disk filesystems.
- Kernel components (if any) must be GPL-compatible, which matches the project's GPL-3.0 licence. In-kernel code is GPL-2.0, so any kernel module will be licensed GPL-2.0 (or GPL-2.0-or-later).
- We give up BSD's single-tree coherence and `pf`. Neither is essential for a NAS.
- Base distribution and kernel policy are separate decisions.

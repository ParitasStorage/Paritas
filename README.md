<h1>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/brand/logo-dark.svg">
    <img src="docs/brand/logo-light.svg" alt="Paritas" height="64">
  </picture>
</h1>

A free, open source operating system for NAS devices, inspired by Unraid.

> **Want to use Paritas?** Start at
> **[ParitasOS](https://github.com/ParitasStorage/ParitasOS#getting-started)**,
> the main project: how to install it, its releases, and where to ask. This
> repository is for those who work on what runs inside it.

This repository is the Paritas runtime: the `paritas` program (the parity
engine, the server, the command line and the web interface), its systemd
units and its tests. The operating system image built around it, the USB
stick tool and the releases are in [ParitasOS](https://github.com/ParitasStorage/ParitasOS).

> *Paritas*: Latin for "equality", and a nod to the parity protection at the heart of the project.

## Goals

- **Mixed-drive parity array**: combine disks of different sizes and add them one at a time, protected by one or two parity drives.
- **Disk health monitoring**: watch every disk continuously where possible (and periodically otherwise) for signs of failure: SMART attributes and self-tests where the disk supports them, I/O errors and timeouts seen by the array, and slow responses, with alerts before a disk fails outright.
- **Power-loss safety**: abrupt power loss should be avoided (a UPS is recommended), but when it happens the system recovers as cleanly as possible, without losing data: on-disk metadata is never left half-written, writes are tracked so only the affected parts of the array need their parity repaired, and interrupted operations resume where they left off.
- **Cache pools**: SSDs (and NVMe drives) act as a cache in front of the array, as in Unraid. A pool can hold more than one cache disk.
- **Storage tiers**: group disks into tiers by speed, for example a RAM disk as tier 1 (fastest), SSDs as tier 2 (fast) and HDDs as tier 3 (standard). By default there are two tiers: the HDD parity array, plus an optional SSD cache in front of it. A tier can run in a read-only caching mode, where it holds copies of data from slower tiers: reads are served from the copy, while writes always go to a durable tier first and the copy is refreshed afterwards. RAM tiers only ever use this mode, so losing power loses no data.
- **Shares**: user shares spanning disks, exported over SMB and NFS.
- **Containers**: first-class Docker/OCI app management from the web UI.
- **Virtual machines**: KVM/QEMU with hardware passthrough, managed from the web UI.
- **Web UI**: a built-in, mobile-friendly administration page for managing everything from the browser.
- **Unassigned Disks**: built into the web UI, what Unraid's Unassigned Devices add-on provides: see every disk that is not in the array or a pool, and mount, unmount, format and share it (USB drives, spare disks, a disk with data to copy in), mount remote SMB and NFS shares, and spin disks down or detach them for hot-swapping.
- **Disk preclear (burn-in)**: built into the web UI, what Unraid's Preclear Disks add-on provides: test a new disk before it joins the array by reading it all, writing it all, and reading it back to check, comparing its SMART data before and after, so a weak disk fails on the bench rather than in the array. A disk does not need clearing to join a Paritas array (it is folded into parity as it is), so here this is purely a health check.
- **Hot-swap replacement**: replacing a failed disk from the web UI can first spin the old disk down and detach it, so it can be pulled from a hot-swap bay and the new disk put in its place without shutting down.
- **Chassis layout view**: arrange drive bays in a front or top-down view of the server in the web UI, matching the physical chassis, so admins can see exactly where each drive is (for example, which bay holds a failed disk).
- **Phased disk spin-up**: an option in the web UI to start disks in stages, so many drives don't draw peak power at once.
- **Minimal, appliance-style OS**: a Debian base stripped to the essentials (no compilers, desktop or unneeded services), for less attack surface, a small USB image and fast boot, with a read-only system image and configuration kept separately on the USB stick.
- **USB boot media tool**: a media creation tool that writes Paritas (a stripped-down Debian) to a USB stick, which the server boots from.
- **Plugins**: extend the system without forking it.

## Status

Early development; not for real data yet. The parity engine works end to
end: `paritas` can create an array, build its parity, and serve each data
disk as a block device (`/dev/ublkb0`, …) through ublk, surviving disk
failures, bad sectors (corrected from parity) and crashes, and
`paritas replace` rebuilds a failed disk onto a new one. `paritas serve`
runs as a systemd service with a local control API (status, replace, stop),
mounts each data disk's filesystem at `/mnt/disk1`, `/mnt/disk2`, …
(`paritas format` makes one), and user shares spanning the disks at
`/mnt/user/<share>` (`paritas share`), shared over SMB (public, secure or
private, with users from `paritas user`) and NFS. `paritas web` serves a web page
showing the array, the space on each disk and the shares, from which a
logged-in administrator can format a new disk, manage shares and users,
watch each disk's health (SMART and temperature), replace a failed disk,
and stop and start the array, over HTTPS from the network or on
localhost. [ParitasOS](https://github.com/ParitasStorage/ParitasOS) builds the Paritas OS around it, a
stripped-down Debian that boots from a USB stick and runs from RAM with its
settings kept on the stick.
See the [command-line reference](docs/cli.md) and the
[design](docs/design/parity-array.md).
Working on it: [CONTRIBUTING.md](CONTRIBUTING.md) and [AGENTS.md](AGENTS.md); what it is built from, for
tracking vulnerabilities: [DEPENDENCIES.md](DEPENDENCIES.md).

## License

[GPL-3.0](LICENSE)

Paritas is an independent project and is not affiliated with or endorsed by Lime Technology, Inc. "Unraid" is a trademark of its respective owner.

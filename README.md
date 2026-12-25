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
engine, the server, the command line and the web page), in Rust, its systemd
units and its tests. The operating system image built around it and the
releases are in [ParitasOS](https://github.com/ParitasStorage/ParitasOS), and the program that makes
the USB drive is [Paritas Installer](https://github.com/ParitasStorage/Paritas-Installer).

![A look around the web page: the dashboard with the disks drawn in their server, the array, the shares, apps to install and virtual machines](https://raw.githubusercontent.com/ParitasStorage/ParitasOS/main/docs/wiki/images/tour.webp)

> *Paritas*: Latin for "equality", and a nod to the parity protection at the heart of the project.

## What It Does

- **The array**: disks of different sizes, each with a filesystem of its own (XFS, Btrfs or
  ext4), protected by one or two parity disks. Files of a missing disk are made from the others
  while it is replaced. Disks can be added, taken out and changed for larger ones.
- **Crash safety**: what is on the disks is never half-written, writes are tracked so that only
  the affected parts get their parity checked after a crash, and rebuilds and disk changes go on
  where they were.
- **Looking after files**: snapshots of shares, scheduled parity checks, checksums against silent damage and
  its repair from parity, disk health (SMART) with self-tests, filesystem checks and repair.
- **Shares** that span disks, over SMB and NFS, with users, a recycle bin and Time Machine; a cache
  on one SSD, or two that mirror each other.
- **Docker** with Compose stacks and registries of your own, and **virtual machines** with USB and PCI devices passed through.
- **The web page**, for a computer and a phone: all of the above, a file explorer, file transfers
  to and from other computers, also on a schedule, a console, guides through changing disks, a drawing of the server with its
  drive bays, notifications, updates and settings backups. It is plain HTML, CSS and JavaScript,
  without libraries.
- **The `paritas` command**, for the same things in a terminal: its
  [manual](docs/cli.md).

Wanted, and not there yet: the rest of Mirror Backup (encrypted copies on another server are made by the command line only), encryption, more than one cache, tiers of
storage by speed, testing a new disk before it is used, starting disks in stages, and plugins. What comes
when is in the [roadmap](https://github.com/ParitasStorage/ParitasOS/blob/main/docs/roadmap.md).

## Status

A beta: it works, and has been tested hard on little hardware, so keep nothing on it that you
have no other copy of. [What has been
tested](https://github.com/ParitasStorage/ParitasOS#what-has-been-tested), and what has not, is
told in ParitasOS.

## Trying and Changing It

The web page runs anywhere with a made-up server, also [in your
browser](https://paritasstorage.github.io/ParitasOS/):

```sh
cargo run -p paritas-cli -- web --demo    # password: demo
```

The array itself needs Linux: each data disk is a block device (`/dev/ublkb0`, …) served from
user space through `ublk`.

| Folder | What is in it |
| --- | --- |
| `crates/paritas-core` | The parity engine |
| `crates/paritasd` | The server, `paritas serve`: disks, shares, users, containers, machines, updates |
| `crates/paritas-web` | The web page and its server, `paritas web` |
| `crates/paritas-cli` | The `paritas` command |
| `docs/design`, `docs/adr` | [How the array works on the disks](docs/design/parity-array.md), and why it was decided so |
| `tools` | Tests in a browser, on a Linux machine and on real hardware |

Working on it: [CONTRIBUTING.md](CONTRIBUTING.md) and [AGENTS.md](AGENTS.md); what is left to do:
[improvements.md](docs/improvements.md); what it is built from, for tracking vulnerabilities:
[DEPENDENCIES.md](DEPENDENCIES.md).

## License

[GPL-3.0](LICENSE)

Paritas is an independent project and is not affiliated with or endorsed by Lime Technology, Inc. "Unraid" is a trademark of its respective owner.

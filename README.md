# Paritas

A free, open source operating system for NAS devices, inspired by Unraid.

> *Paritas*: Latin for "equality", and a nod to the parity protection at the heart of the project.

## Goals

- **Mixed-drive parity array**: combine disks of different sizes and add them one at a time, protected by one or two parity drives.
- **Power-loss safety**: abrupt power loss should be avoided (a UPS is recommended), but when it happens the system recovers as cleanly as possible, without losing data: on-disk metadata is never left half-written, writes are tracked so only the affected parts of the array need their parity repaired, and interrupted operations resume where they left off.
- **Cache pools**: fast SSD/NVMe pools in front of the array.
- **Shares**: user shares spanning disks, exported over SMB and NFS.
- **Containers**: first-class Docker/OCI app management from the web UI.
- **Virtual machines**: KVM/QEMU with hardware passthrough, managed from the web UI.
- **Web UI**: a built-in, mobile-friendly administration page for managing everything from the browser.
- **Chassis layout view**: arrange drive bays in a front or top-down view of the server in the web UI, matching the physical chassis, so admins can see exactly where each drive is (for example, which bay holds a failed disk).
- **Phased disk spin-up**: an option in the web UI to start disks in stages, so many drives don't draw peak power at once.
- **USB boot media tool**: a media creation tool that writes Paritas (a stripped-down Debian) to a USB stick, which the server boots from.
- **Plugins**: extend the system without forking it.

## Status

Early planning. Nothing usable yet.

## License

[GPL-3.0](LICENSE)

Paritas is an independent project and is not affiliated with or endorsed by Lime Technology, Inc. "Unraid" is a trademark of its respective owner.

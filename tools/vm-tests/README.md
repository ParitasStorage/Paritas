# VM tests for the array devices

Tests for `paritas serve` that need root, the `ublk_drv` module and
device-mapper, so they run on a test VM rather than in `cargo test`. They
work on a throwaway array of RAM-backed loop devices (about 1.8 GB of
`/dev/shm`) and never touch other disks.

| Script | What it does |
| --- | --- |
| `setup-dm-array.sh` | Creates the throwaway array (`/dev/mapper/ftp1`, `ftp2`, `ftd1`..`ftd3`) and builds its parity. |
| `failure-test.sh` | Serves it, fills ext4 filesystems, fails a data disk then parity Q under load, and verifies every file. |
| `cache-test.sh` | After `setup-dm-array.sh`, with nothing serving it: makes the cache on a loop disk (refusing an array disk and a disk that is not blank), then checks each share mode (`yes` moved by the mover, keeping owner, mode, times, extended attributes, hard links, links and empty folders, and leaving a file in use; `only`; `prefer`), the minimum free space sending new files to the data disks, a stop and start, a parity check without a mismatch, and removing the cache (refused while shares' files are on it). About two minutes. |
| `diagnostics-test.sh` | After `setup-dm-array.sh`, with nothing serving it: plants personal details (a share and a Samba user with made-up personal names, a file named after a family event, a kernel message and a system log warning holding IP and e-mail addresses, a password and a serial number), then checks the diagnostics report from `paritas system diagnostics` and from the web interface (which needs a login and downloads it as a file): every section is there, the planted lines are in it scrubbed, and none of the planted details, the VM's host name, IP and MAC addresses or its disks' serial numbers is left. Also the Hardware pages' API, and the report with `paritas serve` stopped. About a minute. Needs Samba and `curl`. |
| `add-test.sh` | Standalone, on its own loop devices in `/dev/shm`: makes an array, adds a disk full of random data with `paritas add --erase` (no server), and checks parity covers it; also the refusals (not blank without `--erase`, larger than parity). |
| `replace-test.sh` | Run right after `failure-test.sh`: replaces the failed disk 2 and parity Q with new, larger disks, then drops disk 3 out, writes to it while emulated, and puts it back: the start brings it up to date, rebuilding only what was written. Every file must verify and parity checks must find no mismatch. |
| `bad-sector-test.sh` | Run after `setup-dm-array.sh`: makes a few sectors of disk 2 unreadable inside a file (device-mapper `flakey`, `error_reads`), and checks that every file still reads correctly, no error reaches the filesystems, and the disk is failed because the sectors stay unreadable after being rewritten. |
| `hang-test.sh` | Run after `setup-dm-array.sh`: makes disk 2 stop answering (device-mapper `suspend`) under writes and a read, and checks that the server gives up on it after 60 seconds, fails it and serves it from parity: the writes finish, every file verifies, no error reaches the filesystems, the status and the alert say why the disk was taken out (and no "slow" alert besides). Then the disk answers again and the server stops cleanly. About two minutes. |
| `comeback-test.sh` | Run after `setup-dm-array.sh`: disk 2 fails (device-mapper `error`) while the server runs and files are written; it is left alone while it stays attached, then made anew as a new device (as when plugged in again), taken back at once and brought up to date in the background while files are written, with notifications saying it was found and is back. Every file verifies, and an offline check finds parity right. About a minute. |
| `lost-bytes-test.sh` | Run after `setup-dm-array.sh`: with parity Q gone and disk 1 being rebuilt onto a new disk, a few sectors of disk 2 cannot be read inside a file. The rebuild records the bytes lost on disks 1 and 2 and goes on; both disks are still found and mounted, the file then reads with an error, `paritas lost` names it, other files verify, and rewriting it makes it whole for good. |
| `control-test.sh` | Run after `setup-dm-array.sh`: drives a running server through its control socket and the web interface (live status, refusing a second start, formatting disks from the shell and the web and finding them mounted at `/mnt/disk<N>`, creating, changing and removing shares from both and checking where their files land, browsing, uploading, downloading, copying, moving (between disks) and deleting files with the web's file browser (paths and links kept inside their place, nothing overwritten, an upload cut off leaving nothing), sharing them over SMB and NFS with a test user `ftuser` (if Samba, `smbclient` and the NFS server are installed and `smb.conf` includes `/etc/samba/paritas-shares.conf`; the user is removed at the end) and checking access from local clients, running parity checks while serving (starting, refusing a second, pausing, resuming from the web, finishing and being told; finding parity corrupted behind the array's back, rewriting it, and finding it right again; scheduling), refusing to stop while a disk is mounted elsewhere or in use, setting a web password and logging in, showing the system's settings but refusing to change them (the VM is not the Paritas OS), listing disks, refusing to detach an array disk or a device that cannot be detached, rescanning, detaching the dev VM's spare test disk `/dev/testdisk/spare1` (if present, and never the disk holding `/`) and finding it again, replacing a disk that failed under the server from the web while serving, stopping (which unmounts the disks and shares and ends network sharing) with the server staying up to show the stopped array, refusing a start while a disk is not found, not refusing to detach a disk of the stopped array as a member, starting again from the web and the shell, and ending the server; throughout, notifications are checked: kept and listed, set from the shell, their secrets never shown, and sent by email and to a webhook, ntfy and Gotify caught by `notify-sink.py` on 127.0.0.1:18099 and :18025, each at its own level, as is a disk's page and the refusal of a self-test on a disk without SMART; the settings and state go to `/tmp`), then runs the array and web interface under their systemd units (which mount the disks at start), installed in `/run` only and removed at the end. Needs `curl` and `python3`. |
| `notify-sink.py` | Used by `control-test.sh`: catches web requests and plain SMTP mail on 127.0.0.1 and writes them to a log. |
| `crash-test.sh` | Kills the server mid-write, restarts, and checks that parity is consistent. |
| `fail-disk.sh` | Fails one of the throwaway disks (device-mapper `error` target). |
| `teardown-dm-array.sh` | Removes the throwaway array, unmounting its disks (`/mnt/ft<N>`, and `/mnt/disk<N>` where they hold array devices) and stopping its server and web interface. |

`control-test.sh` also checks disk health reporting if `smartctl` is
installed: the throwaway device-mapper disks have no SMART, so it checks
that they are reported as unavailable (with smartctl's reason) by
`status`, `paritas health` and the web interface.

Run as root, with `paritas` installed in the `PATH`:

    sh tools/vm-tests/setup-dm-array.sh
    sh tools/vm-tests/failure-test.sh
    sh tools/vm-tests/replace-test.sh
    sh tools/vm-tests/crash-test.sh
    sh tools/vm-tests/control-test.sh
    sh tools/vm-tests/teardown-dm-array.sh

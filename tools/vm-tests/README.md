# VM tests for the array devices

Tests for `paritas serve` that need root, the `ublk_drv` module and
device-mapper, so they run on a test VM rather than in `cargo test`. They
work on a throwaway array of RAM-backed loop devices (about 1.8 GB of
`/dev/shm`) and never touch other disks.

| Script | What it does |
| --- | --- |
| `setup-dm-array.sh` | Creates the throwaway array (`/dev/mapper/ftp1`, `ftp2`, `ftd1`..`ftd3`) and builds its parity. |
| `failure-test.sh` | Serves it, fills ext4 filesystems, fails a data disk then parity Q under load, and verifies every file. |
| `crash-test.sh` | Kills the server mid-write, restarts, and checks that parity is consistent. |
| `fail-disk.sh` | Fails one of the throwaway disks (device-mapper `error` target). |
| `teardown-dm-array.sh` | Removes the throwaway array. |

Run as root, with `paritas` installed in the `PATH`:

    sh tools/vm-tests/setup-dm-array.sh
    sh tools/vm-tests/failure-test.sh
    sh tools/vm-tests/crash-test.sh
    sh tools/vm-tests/teardown-dm-array.sh

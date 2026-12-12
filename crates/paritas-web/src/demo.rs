//! A made-up array for trying the interface without one: two parity disks
//! and four data disks, one of them being rebuilt (the rebuild advances with
//! time and starts over every ten minutes) and one with corrected read
//! errors.

use paritasd::control::{ArrayStatus, DeviceStatus, MemberStatus};
use std::time::Duration;

const TB: u64 = 1_000_000_000_000;

/// How long the demo rebuild takes before it starts over.
const REBUILD: Duration = Duration::from_secs(600);

/// The demo array, `elapsed` after the demo started.
pub fn status(elapsed: Duration) -> ArrayStatus {
    let size = |tb: u64| tb * TB;
    let fraction = (elapsed.as_secs_f64() % REBUILD.as_secs_f64()) / REBUILD.as_secs_f64();
    let rebuilt = (fraction * size(8) as f64) as u64 / 4096 * 4096;
    let member = |name: &str, disk: &str, bytes: u64| MemberStatus {
        name: name.into(),
        state: "active".into(),
        disk: Some(disk.into()),
        bytes,
        checkpoint: None,
        read_errors: 0,
    };
    let members = vec![
        member("disk 1", "/dev/sdc", size(8)),
        MemberStatus {
            state: "rebuilding".into(),
            checkpoint: Some(rebuilt),
            ..member("disk 2", "/dev/sdh", size(8))
        },
        MemberStatus {
            read_errors: 3,
            ..member("disk 3", "/dev/sde", size(4))
        },
        member("disk 4", "/dev/sdf", size(4)),
        member("parity P", "/dev/sda", size(8)),
        member("parity Q", "/dev/sdb", size(8)),
    ];
    let devices = [size(8), size(8), size(4), size(4)]
        .into_iter()
        .enumerate()
        .map(|(slot, bytes)| DeviceStatus {
            name: format!("disk {}", slot + 1),
            path: format!("/dev/ublkb{slot}").into(),
            bytes,
            emulated: false,
        })
        .collect();
    ArrayStatus {
        pid: std::process::id(),
        array_uuid: "3f6c2a1e-8b4d-4e7a-9c15-0d2b6e8f4a71".into(),
        generation: 214,
        region_size: 64 << 20,
        members,
        devices,
        spare_redundancy: Some(1),
        rebuilding: vec!["disk 2".into()],
        dirty_regions: 2,
    }
}

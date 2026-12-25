//! What the demo's containers and machines take: made up from the time, so
//! that it changes by itself.

use paritasd::docker_objects::ContainerInfo;
use paritasd::usage::{UsageInfo, Use};
use paritasd::vms::VmInfo;

const MIB: f64 = 1_048_576.0;

/// A number from 0 to 1 that looks random, for a whole number.
fn dice(n: i64, seed: u64) -> f64 {
    let mut x = (n as u64 ^ seed.wrapping_mul(0x9E37_79B9_7F4A_7C15)).wrapping_add(1);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    ((x ^ (x >> 31)) >> 11) as f64 / (1u64 << 53) as f64
}

/// A line from 0 to 1 that wanders, turning about every `every` seconds.
pub fn wander(t: f64, every: f64, seed: u64) -> f64 {
    let at = t / every;
    let part = at - at.floor();
    let smooth = part * part * (3.0 - 2.0 * part);
    let n = at.floor() as i64;
    dice(n, seed) * (1.0 - smooth) + dice(n + 1, seed) * smooth
}

/// What one named `name` takes at `now`: up to `cpu` tenths of a percent, and
/// up to `memory` bytes.
fn takes(name: &str, now: u64, cpu: f64, memory: f64) -> Use {
    let seed = name
        .bytes()
        .fold(7u64, |h, b| h.wrapping_mul(31).wrapping_add(u64::from(b)));
    let own = 0.2 + 0.8 * dice(1, seed);
    let t = now as f64;
    Use {
        cpu: Some((1.0 + cpu * own * wander(t, 9.0, seed)) as u64),
        memory: Some((memory * own * (0.9 + 0.1 * wander(t, 40.0, seed))) as u64),
    }
}

/// What the containers and machines that are not stopped take at `now`; one
/// that is paused keeps its memory only.
pub fn usage(now: u64, containers: &[ContainerInfo], machines: &[VmInfo]) -> UsageInfo {
    let paused = |state: &str, takes: Use| Use {
        cpu: if state == "paused" {
            Some(0)
        } else {
            takes.cpu
        },
        ..takes
    };
    let alive = |state: &str| matches!(state, "running" | "paused");
    UsageInfo {
        containers: containers
            .iter()
            .filter(|c| alive(&c.state))
            .map(|c| {
                let takes = takes(&c.name, now, 90.0, 6e8);
                (c.id.clone(), paused(&c.state, takes))
            })
            .collect(),
        machines: machines
            .iter()
            .filter(|m| alive(&m.state))
            .map(|m| {
                let spec = &m.config.spec;
                let memory = spec.memory_mib as f64 * MIB * 0.8;
                let takes = takes(&spec.name, now, 60.0, memory);
                (spec.name.clone(), paused(&m.state, takes))
            })
            .collect(),
    }
}

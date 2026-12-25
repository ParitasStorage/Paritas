//! The demo's history: made up from the time, so that it goes on by itself and
//! what was stays the same.

use crate::demo_usage::wander;
use paritasd::history::{HistoryInfo, Measures, Range};

const SLOTS: u64 = 360;
const MEMORY: u64 = 16_458_772_480;
const MIB: f64 = 1_048_576.0;

/// 0 while `v` is below `from`, and 1 soon above it.
fn above(v: f64, from: f64) -> f64 {
    ((v - from) * 12.0).clamp(0.0, 1.0)
}

/// What the server does at `t`: somebody watches a film, and now and then
/// copies files to a share.
fn at(t: f64) -> [f64; 6] {
    let film = above(wander(t, 1500.0, 1), 0.45) * (1.5 + 2.5 * wander(t, 20.0, 2)) * MIB;
    let copy = above(wander(t, 700.0, 3), 0.66) * (70.0 + 35.0 * wander(t, 25.0, 4)) * MIB;
    let little = |seed| wander(t, 30.0, seed) * 0.2 * MIB;
    let busy = 25.0 + 70.0 * wander(t, 45.0, 5) + 60.0 * wander(t, 900.0, 6);
    let work = 200.0 * copy / (100.0 * MIB) + 60.0 * film / (4.0 * MIB);
    [
        busy + work,
        3.2e9 + 6e8 * wander(t, 4000.0, 7) + 5e7 * wander(t, 60.0, 8),
        copy + little(9),
        film + copy * 0.012 + little(10),
        film + copy * 0.9 + little(11),
        // To its disk, and both parity disks.
        copy * 3.0 + little(12),
    ]
}

fn measures(v: [f64; 6], disks: bool) -> Measures<Option<u64>> {
    let [cpu, memory, received, sent, read, written] = v.map(|v| Some(v as u64));
    Measures {
        cpu,
        memory,
        received,
        sent,
        read: read.filter(|_| disks),
        written: written.filter(|_| disks),
    }
}

/// The history at `now`, with the array started or not.
pub fn history(range: Range, now: u64, started: bool) -> HistoryInfo {
    let step = match range {
        Range::Hour => 10,
        Range::Day => 240,
    };
    let last = now - now % step;
    let mut values = Measures::<Vec<Option<u64>>>::default();
    for i in 0..SLOTS {
        let end = last - (SLOTS - 1 - i) * step;
        // The average of a few times in it.
        let mut sum = [0.0; 6];
        for part in 0..8 {
            let v = at((end - step) as f64 + (part * step) as f64 / 8.0);
            for (s, v) in sum.iter_mut().zip(v) {
                *s += v / 8.0;
            }
        }
        let m = measures(sum, started || i + 1 < SLOTS);
        values.cpu.push(m.cpu);
        values.memory.push(m.memory);
        values.received.push(m.received);
        values.sent.push(m.sent);
        values.read.push(m.read);
        values.written.push(m.written);
    }
    HistoryInfo {
        step,
        slots: SLOTS,
        age: now - last,
        memory_total: Some(MEMORY),
        now: measures(at(now as f64), started),
        values,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_demo_goes_on_and_keeps_what_was() {
        let a = history(Range::Hour, 1_800_000_003, true);
        let b = history(Range::Hour, 1_800_000_013, true);
        assert_eq!(a.age, 3);
        assert_eq!(a.values.cpu[1..], b.values.cpu[..359]);
        assert!(a.values.cpu.iter().all(|v| v.is_some_and(|v| v < 1000)));
        assert!(a.values.memory.iter().all(|v| *v < Some(MEMORY)));
        // Over a day something was copied, and something was not.
        let day = history(Range::Day, 1_800_000_003, false).values;
        let copied = day.received.iter().flatten();
        assert!(copied.clone().any(|v| *v > 20 << 20) && copied.clone().any(|v| *v < 1 << 20));
        assert_eq!((day.read[359], day.read[358].is_some()), (None, true));
    }
}

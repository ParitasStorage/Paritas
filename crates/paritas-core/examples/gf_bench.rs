//! Rough throughput benchmark for the GF(2⁸) backends and P/Q generation.
//!
//! Run with: `cargo run --release -p paritas-core --example gf_bench`

use paritas_core::recovery::{Member, RecoveryPlan};
use paritas_core::{coefficients, parity, region};
use std::hint::black_box;
use std::time::{Duration, Instant};

const BUF: usize = 4 << 20; // 4 MiB: large enough to be realistic, small enough to stay in cache-ish
const MIN_TIME: Duration = Duration::from_millis(400);

fn gbps(bytes: usize, f: &mut dyn FnMut()) -> f64 {
    f(); // warm up
    let start = Instant::now();
    let mut runs = 0usize;
    while start.elapsed() < MIN_TIME {
        f();
        runs += 1;
    }
    (bytes * runs) as f64 / start.elapsed().as_secs_f64() / 1e9
}

fn main() {
    let src: Vec<u8> = (0..BUF).map(|i| (i * 31 + 7) as u8).collect();
    let mut dst = vec![0u8; BUF];

    println!("Best backend: {:?}\n", region::Backend::best());
    println!("{:<12} {:>12}", "operation", "GB/s");

    let xor = gbps(BUF, &mut || {
        region::xor_into(black_box(&mut dst), black_box(&src))
    });
    println!("{:<12} {:>12.2}", "xor", xor);

    for backend in region::Backend::available() {
        let rate = gbps(BUF, &mut || {
            region::mul_add_into_with(backend, black_box(&mut dst), black_box(&src), 0x8E)
        });
        println!("{:<12} {:>12.2}", format!("{backend:?}"), rate);
    }

    // P + Q over 12 data disks: GB/s of data protected.
    let disks: Vec<Vec<u8>> = (0..12u8)
        .map(|d| src.iter().map(|b| b ^ d).collect())
        .collect();
    let data: Vec<&[u8]> = disks.iter().map(Vec::as_slice).collect();
    let mut p = vec![0u8; BUF];
    let mut q = vec![0u8; BUF];
    let pc: Vec<u8> = (0..12).map(|i| coefficients::coefficient(0, i)).collect();
    let qc: Vec<u8> = (0..12).map(|i| coefficients::coefficient(1, i)).collect();
    let rate = gbps(BUF * 12, &mut || {
        parity::compute_row(&pc, black_box(&data), &mut p);
        parity::compute_row(&qc, black_box(&data), &mut q);
    });
    println!("\nP+Q over 12 data disks: {rate:.2} GB/s of data");

    // Rebuild 2 lost data disks out of 12 data + 2 parity: GB/s of lost data rebuilt.
    let plan = RecoveryPlan::new(
        &(0..12).collect::<Vec<_>>(),
        &[0, 1],
        &[Member::Data(3), Member::Data(7)],
    )
    .expect("recoverable");
    let (mut a, mut b) = (vec![0u8; BUF], vec![0u8; BUF]);
    let rate = gbps(BUF * 2, &mut || {
        let read = |m: Member| match m {
            Member::Data(i) => disks[i].as_slice(),
            Member::Parity(0) => p.as_slice(),
            Member::Parity(_) => q.as_slice(),
        };
        plan.recover(read, &mut [&mut a, &mut b]);
    });
    println!("Rebuild 2 of 12 data disks: {rate:.2} GB/s of lost data");
}

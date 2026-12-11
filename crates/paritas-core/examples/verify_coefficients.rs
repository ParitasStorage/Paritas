//! Verifies that the parity coefficient table is MDS: every square submatrix
//! (any k parity rows × any k data slots, k ≤ 6) is invertible. If so, any
//! combination of up to 6 lost members can be recovered.
//!
//! Run with:
//! `cargo run --release -p paritas-core --example verify_coefficients -- [EXHAUSTIVE_K] [SAMPLES]`
//!
//! - Sizes k ≤ EXHAUSTIVE_K (default 3) are checked exhaustively over all 251 slots.
//! - Larger sizes are checked exhaustively over the first 40 slots, then by
//!   SAMPLES (default 100 million) random submatrices over all slots.
//!
//! Exhaustive counts over 251 slots: k=4 ≈ 2.4 × 10⁹, k=5 ≈ 4.8 × 10¹⁰,
//! k=6 ≈ 3.5 × 10¹¹ submatrices.

use paritas_core::coefficients::{MAX_DATA_SLOTS, MAX_PARITY, coefficient};
use paritas_core::matrix::is_invertible_6;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::Instant;

const PREFIX_SLOTS: usize = 40;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let exhaustive_k: usize = args.first().map_or(3, |a| a.parse().expect("EXHAUSTIVE_K"));
    let samples: u64 = args
        .get(1)
        .map_or(100_000_000, |a| a.parse().expect("SAMPLES"));
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());

    let table: Vec<Vec<u8>> = (0..MAX_PARITY)
        .map(|r| (0..MAX_DATA_SLOTS).map(|s| coefficient(r, s)).collect())
        .collect();
    let failures = Mutex::new(Vec::<String>::new());

    println!("{MAX_PARITY} parity rows × {MAX_DATA_SLOTS} data slots, {threads} threads\n");
    for k in 1..=MAX_PARITY {
        let slots = if k <= exhaustive_k {
            MAX_DATA_SLOTS
        } else {
            PREFIX_SLOTS
        };
        let start = Instant::now();
        let checked = exhaustive(&table, k, slots, threads, &failures);
        println!(
            "k={k}: exhaustive over {slots:>3} slots: {checked:>14} submatrices in {:.1?}",
            start.elapsed()
        );
    }

    if exhaustive_k < MAX_PARITY && samples > 0 {
        let start = Instant::now();
        let checked = sampled(&table, exhaustive_k + 1, samples, threads, &failures);
        println!(
            "k={}..={MAX_PARITY}: random over all slots: {checked:>14} submatrices in {:.1?}",
            exhaustive_k + 1,
            start.elapsed()
        );
    }

    let failures = failures.into_inner().unwrap();
    if failures.is_empty() {
        println!("\nPASS: no singular submatrices found.");
    } else {
        println!(
            "\nFAIL: {} singular submatrices, first few:",
            failures.len()
        );
        for f in failures.iter().take(20) {
            println!("  {f}");
        }
        std::process::exit(1);
    }
}

fn check(table: &[Vec<u8>], rows: &[usize], cols: &[usize]) -> bool {
    let k = rows.len();
    let mut m = [[0u8; 6]; 6];
    for (r, &row) in rows.iter().enumerate() {
        for (c, &col) in cols.iter().enumerate() {
            m[r][c] = table[row][col];
        }
    }
    is_invertible_6(&mut m, k)
}

/// All k-subsets of rows × all k-subsets of the first `slots` columns.
/// Work is split by the first column index.
fn exhaustive(
    table: &[Vec<u8>],
    k: usize,
    slots: usize,
    threads: usize,
    failures: &Mutex<Vec<String>>,
) -> u64 {
    let row_sets = subsets(MAX_PARITY, k);
    let next_first = AtomicUsize::new(0);
    let total = AtomicU64::new(0);
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| {
                let mut cols = vec![0usize; k];
                loop {
                    let first = next_first.fetch_add(1, Ordering::Relaxed);
                    if first + k > slots {
                        break;
                    }
                    let mut count = 0u64;
                    // Enumerate the remaining k-1 columns from first+1..slots.
                    cols[0] = first;
                    for_each_combination(first + 1, slots, &mut cols, 1, &mut |cols| {
                        for rows in &row_sets {
                            count += 1;
                            if !check(table, rows, cols) {
                                failures
                                    .lock()
                                    .unwrap()
                                    .push(format!("rows {rows:?}, slots {cols:?}"));
                            }
                        }
                    });
                    total.fetch_add(count, Ordering::Relaxed);
                }
            });
        }
    });
    total.into_inner()
}

fn for_each_combination(
    from: usize,
    to: usize,
    cols: &mut Vec<usize>,
    depth: usize,
    f: &mut dyn FnMut(&[usize]),
) {
    if depth == cols.len() {
        f(cols);
        return;
    }
    let remaining = cols.len() - depth;
    for c in from..=to.saturating_sub(remaining) {
        cols[depth] = c;
        for_each_combination(c + 1, to, cols, depth + 1, f);
    }
}

/// Random submatrices of size min_k..=MAX_PARITY over all slots.
fn sampled(
    table: &[Vec<u8>],
    min_k: usize,
    samples: u64,
    threads: usize,
    failures: &Mutex<Vec<String>>,
) -> u64 {
    let per_thread = samples / threads as u64;
    std::thread::scope(|s| {
        for t in 0..threads {
            s.spawn(move || {
                let mut rng =
                    0x9E37_79B9_7F4A_7C15u64 ^ (t as u64 + 1).wrapping_mul(0xA24B_AED4_963E_E407);
                let mut next = move |n: usize| {
                    // xorshift64*
                    rng ^= rng >> 12;
                    rng ^= rng << 25;
                    rng ^= rng >> 27;
                    (rng.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 32) as usize % n
                };
                for _ in 0..per_thread {
                    let k = min_k + next(MAX_PARITY - min_k + 1);
                    let rows = distinct(k, MAX_PARITY, &mut next);
                    let cols = distinct(k, MAX_DATA_SLOTS, &mut next);
                    if !check(table, &rows, &cols) {
                        failures
                            .lock()
                            .unwrap()
                            .push(format!("rows {rows:?}, slots {cols:?}"));
                    }
                }
            });
        }
    });
    per_thread * threads as u64
}

fn distinct(k: usize, n: usize, next: &mut impl FnMut(usize) -> usize) -> Vec<usize> {
    let mut out = Vec::with_capacity(k);
    while out.len() < k {
        let x = next(n);
        if !out.contains(&x) {
            out.push(x);
        }
    }
    out.sort_unstable();
    out
}

fn subsets(n: usize, k: usize) -> Vec<Vec<usize>> {
    let mut out = Vec::new();
    let mut cols = vec![0; k];
    for_each_combination(0, n, &mut cols, 0, &mut |c| out.push(c.to_vec()));
    out
}

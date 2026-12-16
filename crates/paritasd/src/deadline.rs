//! A deadline for device I/O.
//!
//! A read, write or flush on a disk that stops answering does not end
//! until the kernel gives up on it: 30 seconds per command for SATA and
//! SAS, retried several times, and some USB bridges hang for minutes, or
//! for good. Meanwhile the request that issued it, and everything waiting
//! behind it, waits too, and the shares stop answering.
//!
//! So each device I/O runs on a worker thread, and the caller waits for it
//! only up to a deadline ([`IO_DEADLINE`]). Past that, the caller gets an
//! error (see [`crate::Error::is_hung`]) and goes on: the array fails the
//! disk and serves its data from parity. The worker stays blocked in the
//! kernel until the I/O ends, if ever, owning its buffer and its copy of
//! the file, so nothing it touches is freed under it.
//!
//! Workers are shared by every device and started as needed, so a worker
//! held by a hung disk never delays I/O to another: a job is handed to an
//! idle worker only if one is free, else to a new one. Idle workers leave
//! after a while.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::time::Duration;

/// How long a device I/O may take before the disk is treated as hung.
///
/// Longer than the kernel's own handling of one command that times out (30
/// seconds, then a reset and a retry), so a disk that recovers from a
/// single stall is not failed for it; short enough that the shares come
/// back within a minute or so.
pub const IO_DEADLINE: Duration = Duration::from_secs(60);

/// How long an idle worker waits for a job before it leaves.
const IDLE_EXIT: Duration = Duration::from_secs(60);

type Job = Box<dyn FnOnce() + Send>;

struct Pool {
    tx: Mutex<mpsc::Sender<Job>>,
    rx: Arc<Mutex<mpsc::Receiver<Job>>>,
    /// Workers waiting for a job and not yet promised one. A job is sent
    /// on the channel only after taking one of these, so every job sent
    /// has a worker free to run it at once.
    idle: Arc<AtomicUsize>,
}

fn pool() -> &'static Pool {
    static POOL: OnceLock<Pool> = OnceLock::new();
    POOL.get_or_init(|| {
        let (tx, rx) = mpsc::channel();
        Pool {
            tx: Mutex::new(tx),
            rx: Arc::new(Mutex::new(rx)),
            idle: Arc::new(AtomicUsize::new(0)),
        }
    })
}

/// Takes one idle worker, if there is one.
fn take(idle: &AtomicUsize) -> bool {
    let mut n = idle.load(Ordering::SeqCst);
    while n > 0 {
        match idle.compare_exchange_weak(n, n - 1, Ordering::SeqCst, Ordering::SeqCst) {
            Ok(_) => return true,
            Err(now) => n = now,
        }
    }
    false
}

fn work(rx: Arc<Mutex<mpsc::Receiver<Job>>>, idle: Arc<AtomicUsize>) {
    loop {
        idle.fetch_add(1, Ordering::SeqCst);
        let job = {
            let rx = rx.lock().unwrap();
            match rx.recv_timeout(IDLE_EXIT) {
                Ok(job) => job,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if take(&idle) {
                        return; // Nobody was promised this worker: leave.
                    }
                    // A job was promised to an idle worker: take it.
                    match rx.recv() {
                        Ok(job) => job,
                        Err(_) => return,
                    }
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
            }
        };
        job();
    }
}

/// Runs `job` on a worker now.
fn submit(job: Job) {
    let pool = pool();
    if take(&pool.idle) {
        pool.tx
            .lock()
            .unwrap()
            .send(job)
            .expect("the pool's receiver lives as long as the pool");
        return;
    }
    let (rx, idle) = (pool.rx.clone(), pool.idle.clone());
    // The job travels into the thread through this slot, so that if the
    // thread cannot be started it can still be run here.
    let slot = Arc::new(Mutex::new(Some(job)));
    let theirs = slot.clone();
    let started = std::thread::Builder::new()
        .name("paritas-io".into())
        .spawn(move || {
            if let Some(job) = theirs.lock().unwrap().take() {
                job();
            }
            work(rx, idle);
        });
    if started.is_err() {
        if let Some(job) = slot.lock().unwrap().take() {
            job(); // No thread to spare: run it here, without a deadline.
        }
    }
}

/// Runs `f` on a worker thread and waits for it up to `deadline`. `None`
/// if it has not finished by then; it goes on running, and its result is
/// dropped when it ends. A zero `deadline` waits as long as it takes.
pub(crate) fn within<T: Send + 'static>(
    deadline: Duration,
    f: impl FnOnce() -> T + Send + 'static,
) -> Option<T> {
    if deadline.is_zero() {
        return Some(f());
    }
    let (tx, rx) = mpsc::sync_channel(1);
    submit(Box::new(move || {
        let _ = tx.send(f());
    }));
    match rx.recv_timeout(deadline) {
        Ok(v) => Some(v),
        Err(mpsc::RecvTimeoutError::Timeout) => None,
        Err(mpsc::RecvTimeoutError::Disconnected) => panic!("a device I/O thread panicked"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn returns_what_finishes_in_time() {
        assert_eq!(within(Duration::from_secs(10), || 7), Some(7));
        assert_eq!(within(Duration::ZERO, || 8), Some(8));
    }

    #[test]
    fn gives_up_on_what_hangs_and_others_go_on() {
        let started = Instant::now();
        // Several hung jobs hold workers...
        for _ in 0..4 {
            let r = within(Duration::from_millis(50), || {
                std::thread::sleep(Duration::from_secs(2));
            });
            assert_eq!(r, None);
        }
        // ...and new jobs still run at once, on other workers.
        for i in 0..20 {
            assert_eq!(within(Duration::from_secs(1), move || i), Some(i));
        }
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn many_at_once() {
        let handles: Vec<_> = (0..32)
            .map(|i| {
                std::thread::spawn(move || {
                    within(Duration::from_secs(10), move || {
                        std::thread::sleep(Duration::from_millis(20));
                        i * 2
                    })
                })
            })
            .collect();
        for (i, h) in handles.into_iter().enumerate() {
            assert_eq!(h.join().unwrap(), Some(i * 2));
        }
    }
}

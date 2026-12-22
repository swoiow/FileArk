//! Compare equal-concurrency scheduling policies with the same job operation.
use super::Outcome;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Thread,
    Pool,
}

type Completion = (usize, u64, Duration);

/// Job-identity-sensitive checksum contribution; sum with wrapping_add.
/// The same fold can be used by completion-driven schedulers such as IOCP.
pub fn combine(index: usize, value: u64) -> u64 {
    let mut mixed = value ^ (index as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    mixed ^ (mixed >> 31)
}

pub fn run<I>(
    mode: Mode,
    workers: usize,
    n: usize,
    init: impl Fn() -> I + Send + Sync,
    op: impl Fn(usize, &I) -> u64 + Send + Sync,
) -> Outcome {
    assert!(workers > 0);
    let concurrency = workers.min(n);
    let submitted = Instant::now();
    let completed = match mode {
        Mode::Thread => per_job(concurrency, n, &init, &op, submitted),
        Mode::Pool => pool(concurrency, n, &init, &op, submitted),
    };
    let elapsed = submitted.elapsed();
    let mut results = vec![None; n];
    for (i, value, latency) in completed {
        assert!(
            results[i].replace((value, latency)).is_none(),
            "duplicate job {i}"
        );
    }
    let mut checksum = 0_u64;
    let mut latencies = Vec::with_capacity(n);
    for (i, result) in results.into_iter().enumerate() {
        let (value, latency) = result.unwrap_or_else(|| panic!("missing job {i}"));
        // Order-independent arrival; identity-sensitive contribution.
        checksum = checksum.wrapping_add(combine(i, value));
        latencies.push(latency);
    }
    Outcome {
        elapsed,
        latencies,
        work: n as u64,
        checksum,
    }
}

/// One OS thread per job; dynamically refill the first slot that completes,
/// without synchronizing unrelated slots into waves.
fn per_job<I>(
    cap: usize,
    n: usize,
    init: &(impl Fn() -> I + Sync),
    op: &(impl Fn(usize, &I) -> u64 + Sync),
    submitted: Instant,
) -> Vec<Completion> {
    thread::scope(|scope| {
        let (tx, rx) = mpsc::channel();
        let mut slots = (0..cap).map(|_| None).collect::<Vec<_>>();
        let launch = |slot: usize, i: usize| {
            let tx = tx.clone();
            scope.spawn(move || {
                // Always wake the controller if init/op panics. Otherwise a
                // panicking last job would leave it waiting for a message.
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let state = init();
                    let value = op(i, &state);
                    (i, value, submitted.elapsed())
                }));
                let _ = tx.send((slot, result));
            })
        };
        for (slot, handle) in slots.iter_mut().enumerate() {
            *handle = Some(launch(slot, slot));
        }
        let mut next = cap;
        let mut completed = Vec::with_capacity(n);
        for _ in 0..n {
            let (slot, result) = rx.recv().expect("active job completion");
            slots[slot].take().expect("occupied slot").join().expect("job thread");
            // Join before refill, so even a worker unwinding or dropping
            // thread-local state does not exceed the concurrency ceiling.
            match result {
                Ok(completion) => completed.push(completion),
                Err(panic) => std::panic::resume_unwind(panic),
            }
            if next < n {
                slots[slot] = Some(launch(slot, next));
                next += 1;
            }
        }
        completed
    })
}

/// One OS thread per worker, each with a reusable worker-local state.
fn pool<I>(
    cap: usize,
    n: usize,
    init: &(impl Fn() -> I + Sync),
    op: &(impl Fn(usize, &I) -> u64 + Sync),
    submitted: Instant,
) -> Vec<Completion> {
    let next = AtomicUsize::new(0);
    thread::scope(|scope| {
        let (tx, rx) = mpsc::channel();
        for _ in 0..cap {
            let tx = tx.clone();
            let next = &next;
            scope.spawn(move || {
                let state = init();
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    if i >= n {
                        break;
                    }
                    let value = op(i, &state);
                    tx.send((i, value, submitted.elapsed())).expect("completion receiver");
                }
            });
        }
        drop(tx);
        rx.into_iter().collect()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_jobs_and_concurrency_cap() {
        let mut checksums = Vec::new();
        for mode in [Mode::Pool, Mode::Thread] {
            for workers in [1, 2, 4, 16] {
                let active = AtomicUsize::new(0);
                let peak = AtomicUsize::new(0);
                let starts = AtomicUsize::new(0);
                let result = run(
                    mode,
                    workers,
                    37,
                    || {
                        starts.fetch_add(1, Ordering::SeqCst);
                        42usize
                    },
                    |i, state| {
                        let running = active.fetch_add(1, Ordering::SeqCst) + 1;
                        peak.fetch_max(running, Ordering::SeqCst);
                        // Unequal jobs also exercise dynamic refill.
                        thread::sleep(Duration::from_micros((i % 7) as u64 * 50));
                        active.fetch_sub(1, Ordering::SeqCst);
                        (i + *state) as u64
                    },
                );
                assert_eq!(result.work, 37);
                assert_eq!(result.latencies.len(), 37);
                assert!(result.latencies.iter().all(|l| *l <= result.elapsed));
                assert!(peak.load(Ordering::SeqCst) <= workers);
                assert_eq!(active.load(Ordering::SeqCst), 0);
                assert_eq!(
                    starts.load(Ordering::SeqCst),
                    if mode == Mode::Pool { workers } else { 37 }
                );
                checksums.push(result.checksum);
            }
        }
        assert!(checksums.iter().all(|s| *s == checksums[0]));
    }

    #[test]
    fn empty_and_panic_complete() {
        for mode in [Mode::Pool, Mode::Thread] {
            let result = run(mode, 1, 0, || (), |_, _| 0);
            assert_eq!(result.work, 0);
            assert_eq!(result.checksum, 0);
            assert!(
                std::panic::catch_unwind(|| run(
                    mode,
                    2,
                    4,
                    || (),
                    |i, _| {
                        assert_ne!(i, 2, "test panic");
                        i as u64
                    }
                ))
                .is_err()
            );
        }
    }
}

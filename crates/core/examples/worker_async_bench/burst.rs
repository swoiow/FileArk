//! Controlled cancellation/queue-pressure scenario, not a Shell latency test.
//! Simulate a provider call which cannot be interrupted once started. Both
//! implementations publish only the final current generation. Compare the
//! old unbounded per-intent scheduling policy with latest-only bounded slots.
use crate::Outcome;
use std::sync::{
    Arc, Condvar, Mutex,
    atomic::{AtomicUsize, Ordering},
    mpsc,
};
use std::thread;
use std::time::{Duration, Instant};

const N: usize = 64;
const PERIOD: Duration = Duration::from_millis(2);
const BLOCK: Duration = Duration::from_millis(25);
type Request = (usize, Instant);
struct Queue {
    pending: Option<Request>,
    shut: bool,
}

pub fn run(method: &str, workers: usize) -> Outcome {
    let start = Instant::now();
    let latest = Arc::new(AtomicUsize::new(0));
    let (tx, rx) = mpsc::sync_channel(1);
    let mut handles = Vec::new();
    let queue = Arc::new((
        Mutex::new(Queue {
            pending: None,
            shut: false,
        }),
        Condvar::new(),
    ));
    if method == "coalesced" {
        for _ in 0..workers {
            let (q, l, tx) = (queue.clone(), latest.clone(), tx.clone());
            handles.push(thread::spawn(move || {
                loop {
                    let req = {
                        let mut s = q.0.lock().unwrap();
                        while s.pending.is_none() && !s.shut {
                            s = q.1.wait(s).unwrap();
                        }
                        match s.pending.take() {
                            Some(r) => r,
                            None => break,
                        }
                    };
                    // Cooperative cancel BEFORE another blocking call starts.
                    if l.load(Ordering::SeqCst) != req.0 {
                        continue;
                    }
                    thread::sleep(BLOCK);
                    if req.0 == N && l.load(Ordering::SeqCst) == N {
                        tx.send(req.1.elapsed()).unwrap();
                    }
                }
            }));
        }
    }
    for id in 1..=N {
        latest.store(id, Ordering::SeqCst);
        let submitted = Instant::now();
        if method == "unbounded" {
            let (l, tx) = (latest.clone(), tx.clone());
            handles.push(thread::spawn(move || {
                thread::sleep(BLOCK);
                if id == N && l.load(Ordering::SeqCst) == N {
                    tx.send(submitted.elapsed()).unwrap();
                }
            }));
        } else if method == "coalesced" {
            queue.0.lock().unwrap().pending = Some((id, submitted));
            queue.1.notify_one();
        } else {
            panic!("unknown burst mode");
        }
        if id != N {
            let due = start + PERIOD * id as u32;
            let now = Instant::now();
            if due > now {
                thread::sleep(due - now);
            }
        }
    }
    {
        let mut s = queue.0.lock().unwrap();
        s.shut = true;
    }
    queue.1.notify_all();
    let last = rx.recv_timeout(Duration::from_secs(4)).expect("latest generation completes");
    for h in handles {
        h.join().unwrap();
    }
    Outcome {
        elapsed: start.elapsed(),
        latencies: vec![last],
        work: 1,
        checksum: crate::sched::combine(N, 1),
    }
}

//! Process-lifetime ownership for user operations that must reach a safe terminal state.
//! Detached read-only navigation workers never keep the process alive; remote
//! fetches own temporary files, so they drain too.

use std::collections::VecDeque;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

#[derive(Clone, Copy, Debug)]
pub(crate) enum Kind {
    ArchiveOpen,
    ArchiveExtract,
    Sftp,
    Sync,
}

impl Kind {
    const ALL: [Self; 4] = [Self::ArchiveOpen, Self::ArchiveExtract, Self::Sftp, Self::Sync];

    fn index(self) -> usize {
        self as usize
    }
}

struct Active {
    id: u64,
    kind: Kind,
    started: Instant,
}

struct JobState {
    next: u64,
    active: Vec<Active>,
}

struct Ledger {
    closing: AtomicBool,
    state: Mutex<JobState>,
}

impl Ledger {
    const fn new() -> Self {
        Self {
            closing: AtomicBool::new(false),
            state: Mutex::new(JobState {
                next: 0,
                active: Vec::new(),
            }),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, JobState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn start(&self, kind: Kind) -> Option<Running<'_>> {
        let mut state = self.lock();
        if self.closing.load(Ordering::SeqCst) {
            return None;
        }
        state.next = state.next.wrapping_add(1);
        let id = state.next;
        state.active.push(Active {
            id,
            kind,
            started: Instant::now(),
        });
        Some(Running { ledger: self, id })
    }

    fn begin_close(&self) {
        // Registration and retirement share the same lock. Once closing is
        // observed, every accepted job is already visible in the drain.
        let _state = self.lock();
        self.closing.store(true, Ordering::SeqCst);
    }

    fn count(&self, kind: Kind) -> usize {
        self.lock().active.iter().filter(|job| job.kind.index() == kind.index()).count()
    }

    fn active(&self) -> bool {
        !self.lock().active.is_empty()
    }

    #[cfg(test)]
    fn counts(&self) -> [usize; Kind::ALL.len()] {
        let mut counts = [0; Kind::ALL.len()];
        for job in &self.lock().active {
            counts[job.kind.index()] += 1;
        }
        counts
    }

    // One snapshot, one owner. Age is not a claim of deadlock or inactivity;
    // it just distinguishes a long-running accepted job from a leaked Shell
    // reference. There is intentionally no timer which kills a write.
    fn diagnostics(&self) -> [(usize, u128); Kind::ALL.len()] {
        let mut summary = [(0, 0); Kind::ALL.len()];
        for job in &self.lock().active {
            let slot = &mut summary[job.kind.index()];
            slot.0 += 1;
            slot.1 = slot.1.max(job.started.elapsed().as_millis());
        }
        summary
    }
}

// Registration happens before spawn; a failed spawn drops the captured
// guard as well. Only operation completion releases an accepted job.
pub(crate) struct Running<'a> {
    ledger: &'a Ledger,
    id: u64,
}

impl Drop for Running<'_> {
    fn drop(&mut self) {
        let mut state = self.ledger.lock();
        if let Some(i) = state.active.iter().position(|job| job.id == self.id) {
            state.active.swap_remove(i);
        }
    }
}

static JOBS: Ledger = Ledger::new();

pub(crate) fn start(kind: Kind) -> Option<Running<'static>> {
    JOBS.start(kind)
}

pub(crate) fn begin_close() {
    JOBS.begin_close();
    for (_, lane) in READ_LANES {
        lane.retire();
    }
}

pub(crate) fn closing() -> bool {
    closing_flag().load(Ordering::SeqCst)
}

pub(crate) fn closing_flag() -> &'static AtomicBool {
    &JOBS.closing
}

pub(crate) fn count(kind: Kind) -> usize {
    JOBS.count(kind)
}

pub(crate) fn active() -> bool {
    JOBS.active()
}

// Diagnostics must not include paths, names, remote credentials or error strings.
pub(crate) fn summary() -> String {
    let [open, extract, sftp, sync] = JOBS.diagnostics();
    use std::fmt::Write as _;
    let mut summary = format!(
        "archive_open_count_age_ms={open:?} archive_extract_count_age_ms={extract:?} sftp_count_age_ms={sftp:?} sync_count_age_ms={sync:?}"
    );
    for (name, lane) in READ_LANES {
        let _ = write!(summary, " read_{name}={:?}", lane.counts());
    }
    summary
}

// Read-only tasks do not hold the process ledger. A blocked provider is
// isolated within its own lane; pending requests are bounded and stale work
// is discarded before a worker opens the provider. No permanent idle threads.
type Work = Box<dyn FnOnce() + Send>;
type Wanted = Box<dyn Fn() -> bool + Send>;

struct ReadTask {
    wanted: Wanted,
    work: Work,
}

#[derive(Default)]
struct ReadState {
    retired: bool,
    active: usize,
    pending: VecDeque<ReadTask>,
}

struct ReadLane {
    name: &'static str,
    limit: usize,
    capacity: usize,
    state: Mutex<ReadState>,
}

impl ReadLane {
    const fn new(name: &'static str, limit: usize, capacity: usize) -> Self {
        Self {
            name,
            limit,
            capacity,
            state: Mutex::new(ReadState {
                retired: false,
                active: 0,
                pending: VecDeque::new(),
            }),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, ReadState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn submit(&'static self, task: ReadTask) -> std::io::Result<()> {
        // Retired work may own large buffers or file handles. Its destructors
        // must run outside the lane lock, including on an early return.
        let mut discarded = Vec::new();
        let mut state = self.lock();
        if state.retired {
            return Err(std::io::ErrorKind::Interrupted.into());
        }
        // Predicates only read a generation or cancellation flag.
        for _ in 0..state.pending.len() {
            if let Some(t) = state.pending.pop_front() {
                if (t.wanted)() {
                    state.pending.push_back(t);
                } else {
                    discarded.push(t);
                }
            }
        }
        if !(task.wanted)() {
            return Err(std::io::ErrorKind::Interrupted.into());
        }
        if state.pending.len() >= self.capacity {
            return Err(std::io::ErrorKind::WouldBlock.into());
        }
        state.pending.push_back(task);
        if state.active < self.limit {
            state.active += 1;
            if let Err(err) =
                std::thread::Builder::new().name(self.name.into()).spawn(move || self.run())
            {
                state.active -= 1;
                // No other worker can have removed the task while the
                // state lock is held. Report this failure to its caller.
                discarded.extend(state.pending.pop_back());
                return Err(err);
            }
        }
        Ok(())
    }

    fn run(&self) {
        loop {
            let task = {
                let mut state = self.lock();
                match state.pending.pop_front() {
                    Some(task) => task,
                    None => {
                        state.active -= 1;
                        return;
                    }
                }
            };
            if (task.wanted)() {
                (task.work)();
            }
        }
    }

    fn retire(&self) {
        let pending = {
            let mut state = self.lock();
            state.retired = true;
            std::mem::take(&mut state.pending)
        };
        // As with stale admission, drop owned work outside the mutex.
        drop(pending);
    }

    fn counts(&self) -> (usize, usize) {
        let state = self.lock();
        (state.active, state.pending.len())
    }
}

// Conservative admission, not a throughput claim. Remote and opaque COM
// providers cannot exhaust the ordinary local-path lane. The search lane
// cannot delay navigation. Queue capacity matches the saved tab limit.
static LOCAL_NAVIGATION: ReadLane = ReadLane::new("navigation-local", 4, 256);
static REMOTE_NAVIGATION: ReadLane = ReadLane::new("navigation-provider", 2, 256);
static SEARCH: ReadLane = ReadLane::new("search", 2, 256);
static DUPLICATES: ReadLane = ReadLane::new("duplicates", 1, 256);

// Disk Usage scans metadata; Compare and Verify may read large sequential
// contents. Keep each at one on-demand worker so a blocked operation cannot
// consume another domain's admission. Compare has one current generation;
// Verify retains every accepted report rather than replacing it with a newer
// copy. Fixed conservative limits until representative Windows measurements.
static USAGE: ReadLane = ReadLane::new("disk-usage", 1, 16);
static COMPARE: ReadLane = ReadLane::new("compare", 1, 1);
static VERIFY: ReadLane = ReadLane::new("copy-verify", 1, 4);

// One registry for retirement and diagnostics: no added lane can be omitted
// from one without also being visibly absent from the other.
const READ_LANES: [(&str, &ReadLane); 7] = [
    ("local", &LOCAL_NAVIGATION),
    ("remote", &REMOTE_NAVIGATION),
    ("search", &SEARCH),
    ("duplicates", &DUPLICATES),
    ("usage", &USAGE),
    ("compare", &COMPARE),
    ("verify", &VERIFY),
];

fn submit_read(
    lane: &'static ReadLane,
    wanted: impl Fn() -> bool + Send + 'static,
    work: impl FnOnce() + Send + 'static,
) -> std::io::Result<()> {
    if closing() {
        return Err(std::io::ErrorKind::Interrupted.into());
    }
    lane.submit(ReadTask {
        // Global close wins even if it races a submit between the check
        // above and the lane's own retirement.
        wanted: Box::new(move || !closing() && wanted()),
        work: Box::new(work),
    })
}

pub(crate) fn submit_navigation(
    remote: bool,
    wanted: impl Fn() -> bool + Send + 'static,
    work: impl FnOnce() + Send + 'static,
) -> std::io::Result<()> {
    submit_read(
        if remote {
            &REMOTE_NAVIGATION
        } else {
            &LOCAL_NAVIGATION
        },
        wanted,
        work,
    )
}

pub(crate) fn submit_search(
    wanted: impl Fn() -> bool + Send + 'static,
    work: impl FnOnce() + Send + 'static,
) -> std::io::Result<()> {
    submit_read(&SEARCH, wanted, work)
}

pub(crate) fn submit_duplicates(
    wanted: impl Fn() -> bool + Send + 'static,
    work: impl FnOnce() + Send + 'static,
) -> std::io::Result<()> {
    submit_read(&DUPLICATES, wanted, work)
}

pub(crate) fn submit_usage(
    wanted: impl Fn() -> bool + Send + 'static,
    work: impl FnOnce() + Send + 'static,
) -> std::io::Result<()> {
    submit_read(&USAGE, wanted, work)
}

pub(crate) fn submit_compare(
    wanted: impl Fn() -> bool + Send + 'static,
    work: impl FnOnce() + Send + 'static,
) -> std::io::Result<()> {
    submit_read(&COMPARE, wanted, work)
}

pub(crate) fn submit_verify(
    wanted: impl Fn() -> bool + Send + 'static,
    work: impl FnOnce() + Send + 'static,
) -> std::io::Result<()> {
    submit_read(&VERIFY, wanted, work)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_lane_bounds_pending_and_retires_stale_tasks() {
        static LANE: ReadLane = ReadLane::new("test-read", 1, 1);
        let (started, started_rx) = std::sync::mpsc::channel();
        let (release, release_rx) = std::sync::mpsc::channel();
        LANE.submit(ReadTask {
            wanted: Box::new(|| true),
            work: Box::new(move || {
                started.send(()).unwrap();
                release_rx.recv().unwrap();
            }),
        })
        .unwrap();
        started_rx.recv().unwrap();
        let retired = std::sync::Arc::new(AtomicBool::new(false));
        let check = retired.clone();
        LANE.submit(ReadTask {
            wanted: Box::new(move || !check.load(Ordering::Relaxed)),
            work: Box::new(|| panic!("retired queued request ran")),
        })
        .unwrap();
        assert_eq!(LANE.counts(), (1, 1));
        let rejected = LANE.submit(ReadTask {
            wanted: Box::new(|| true),
            work: Box::new(|| panic!("rejected request ran")),
        });
        assert_eq!(rejected.unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
        retired.store(true, Ordering::Relaxed);
        let (done, done_rx) = std::sync::mpsc::channel();
        LANE.submit(ReadTask {
            wanted: Box::new(|| true),
            work: Box::new(move || done.send(()).unwrap()),
        })
        .unwrap();
        release.send(()).unwrap();
        done_rx.recv_timeout(std::time::Duration::from_secs(2)).unwrap();
        LANE.retire();
        assert!(
            LANE.submit(ReadTask {
                wanted: Box::new(|| true),
                work: Box::new(|| panic!("after retirement")),
            })
            .is_err()
        );
    }

    #[test]
    fn heavy_work_has_independent_bounded_lanes() {
        use std::sync::mpsc::channel;
        use std::time::Duration;
        let submit = |lane: &'static ReadLane, work: Work| {
            lane.submit(ReadTask {
                wanted: Box::new(|| true),
                work,
            })
            .unwrap();
        };
        static SCAN: ReadLane = ReadLane::new("test-scan", 1, 1);
        static HASH: ReadLane = ReadLane::new("test-hash", 1, 1);
        let (started, started_rx) = channel();
        let (release, release_rx) = channel();
        submit(
            &SCAN,
            Box::new(move || {
                started.send(()).unwrap();
                release_rx.recv().unwrap();
            }),
        );
        started_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let (done, done_rx) = channel();
        submit(&HASH, Box::new(move || done.send(()).unwrap()));
        done_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(SCAN.counts(), (1, 0));
        release.send(()).unwrap();
        for (_, lane) in READ_LANES {
            assert!(lane.limit > 0 && lane.capacity > 0);
        }
        assert_eq!((USAGE.limit, USAGE.capacity), (1, 16));
        assert_eq!((COMPARE.limit, COMPARE.capacity), (1, 1));
        assert_eq!((VERIFY.limit, VERIFY.capacity), (1, 4));
    }

    #[test]
    fn stale_and_retired_payloads_release_outside_lane_lock() {
        use std::sync::Arc;
        use std::sync::mpsc::channel;
        use std::time::Duration;
        static LANE: ReadLane = ReadLane::new("test-drop", 1, 2);
        struct Probe(std::sync::mpsc::Sender<()>);
        impl Drop for Probe {
            fn drop(&mut self) {
                assert!(LANE.state.try_lock().is_ok(), "drop held the lane mutex");
                self.0.send(()).unwrap();
            }
        }
        let (started, started_rx) = channel();
        let (release, release_rx) = channel();
        LANE.submit(ReadTask {
            wanted: Box::new(|| true),
            work: Box::new(move || {
                started.send(()).unwrap();
                release_rx.recv().unwrap();
            }),
        })
        .unwrap();
        started_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let current = Arc::new(AtomicBool::new(true));
        let flag = current.clone();
        let (dropped, dropped_rx) = channel();
        let probe = Probe(dropped);
        LANE.submit(ReadTask {
            wanted: Box::new(move || flag.load(Ordering::Relaxed)),
            work: Box::new(move || drop(probe)),
        })
        .unwrap();
        current.store(false, Ordering::Relaxed);
        let (dropped2, dropped2_rx) = channel();
        let probe2 = Probe(dropped2);
        LANE.submit(ReadTask {
            wanted: Box::new(|| true),
            work: Box::new(move || drop(probe2)),
        })
        .unwrap();
        dropped_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        LANE.retire();
        dropped2_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        release.send(()).unwrap();
    }

    #[test]
    fn retirement_rejects_new_jobs_and_counts_only_live_operations() {
        let ledger = Ledger::new();
        let archive = ledger.start(Kind::ArchiveExtract).unwrap();
        let remote = ledger.start(Kind::Sftp).unwrap();
        let dual = ledger.start(Kind::Sync).unwrap();
        ledger.begin_close();
        assert!(ledger.start(Kind::ArchiveOpen).is_none());
        assert_eq!(ledger.counts(), [0, 1, 1, 1]);
        assert_eq!(ledger.diagnostics().map(|x| x.0), [0, 1, 1, 1]);
        drop(archive);
        drop(dual);
        assert!(ledger.active());
        assert_eq!(ledger.count(Kind::Sftp), 1);
        drop(remote);
        assert!(!ledger.active());
    }

    #[test]
    fn guard_transfers_to_worker_and_releases_at_terminal_state() {
        let ledger = Ledger::new();
        let guard = ledger.start(Kind::Sync).unwrap();
        std::thread::scope(|scope| {
            scope
                .spawn(move || {
                    assert_eq!(guard.ledger.count(Kind::Sync), 1);
                    drop(guard);
                })
                .join()
                .unwrap();
        });
        assert!(!ledger.active());
    }
}

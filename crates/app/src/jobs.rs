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
    for lane in [&LOCAL_NAVIGATION, &REMOTE_NAVIGATION, &SEARCH, &DUPLICATES] {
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
    format!(
        "archive_open_count_age_ms={open:?} archive_extract_count_age_ms={extract:?} sftp_count_age_ms={sftp:?} sync_count_age_ms={sync:?} read_local={:?} read_remote={:?} read_search={:?} read_duplicates={:?}",
        LOCAL_NAVIGATION.counts(),
        REMOTE_NAVIGATION.counts(),
        SEARCH.counts(),
        DUPLICATES.counts()
    )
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
        let mut state = self.lock();
        if state.retired {
            return Err(std::io::ErrorKind::Interrupted.into());
        }
        // Predicates only read a generation or cancellation flag. Dropping
        // pending stale requests releases their owned payloads immediately.
        state.pending.retain(|t| (t.wanted)());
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
                state.pending.pop_back();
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
        let mut state = self.lock();
        state.retired = true;
        state.pending.clear();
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

fn submit_read(
    lane: &'static ReadLane,
    wanted: impl Fn() -> bool + Send + 'static,
    work: impl FnOnce() + Send + 'static,
) -> std::io::Result<()> {
    if closing() {
        return Err(std::io::ErrorKind::Interrupted.into());
    }
    lane.submit(ReadTask {
        wanted: Box::new(wanted),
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

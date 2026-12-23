//! Process-lifetime ownership for user operations that must reach a safe terminal state.
//! Detached read-only navigation workers never keep the process alive; remote
//! fetches own temporary files, so they drain too.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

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

struct Ledger {
    closing: AtomicBool,
    counts: [AtomicUsize; Kind::ALL.len()],
}

impl Ledger {
    const fn new() -> Self {
        Self {
            closing: AtomicBool::new(false),
            counts: [const { AtomicUsize::new(0) }; Kind::ALL.len()],
        }
    }

    fn start(&self, kind: Kind) -> Option<Running<'_>> {
        if self.closing.load(Ordering::SeqCst) {
            return None;
        }
        self.counts[kind.index()].fetch_add(1, Ordering::SeqCst);
        let running = Running { ledger: self, kind };
        // If retirement races the registration, reject it and release
        // the guard. A previously registered job is part of the drain.
        if self.closing.load(Ordering::SeqCst) {
            return None;
        }
        Some(running)
    }

    fn begin_close(&self) {
        self.closing.store(true, Ordering::SeqCst);
    }

    fn count(&self, kind: Kind) -> usize {
        self.counts[kind.index()].load(Ordering::SeqCst)
    }

    fn active(&self) -> bool {
        Kind::ALL.into_iter().any(|kind| self.count(kind) != 0)
    }

    fn counts(&self) -> [usize; Kind::ALL.len()] {
        Kind::ALL.map(|kind| self.count(kind))
    }
}

// Registration happens before spawn; a failed spawn drops the captured
// guard as well. Only operation completion releases an accepted job.
pub(crate) struct Running<'a> {
    ledger: &'a Ledger,
    kind: Kind,
}

impl Drop for Running<'_> {
    fn drop(&mut self) {
        self.ledger.counts[self.kind.index()].fetch_sub(1, Ordering::SeqCst);
    }
}

static JOBS: Ledger = Ledger::new();

pub(crate) fn start(kind: Kind) -> Option<Running<'static>> {
    JOBS.start(kind)
}

pub(crate) fn begin_close() {
    JOBS.begin_close();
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
    let [open, extract, sftp, sync] = JOBS.counts();
    format!("archive_open={open} archive_extract={extract} sftp={sftp} sync={sync}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retirement_rejects_new_jobs_and_counts_only_live_operations() {
        let ledger = Ledger::new();
        let archive = ledger.start(Kind::ArchiveExtract).unwrap();
        let remote = ledger.start(Kind::Sftp).unwrap();
        let dual = ledger.start(Kind::Sync).unwrap();
        ledger.begin_close();
        assert!(ledger.start(Kind::ArchiveOpen).is_none());
        assert_eq!(ledger.counts(), [0, 1, 1, 1]);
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

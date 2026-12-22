//! Lightweight boundary diagnostics: an in-process ring buffer of structured events, dumped
//! with crash/hang reports and optionally streamed to a file. Win32/COM boundary failures are
//! transient and rarely reproducible; the event sequence before one is the evidence. This is
//! deliberately not `tracing`: the message pump is a hot path, desktop failures are event
//! sequences rather than request spans, and paths must never reach a log unredacted.
//!
//! Events are recorded only at boundaries (navigation, tab reuse, mailbox drops, COM resolve,
//! archive refusal), never per message. Details must not carry full paths: pass places through
//! [`place`] and credentials never appear at all.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

/// Events kept in memory; older ones are evicted. 512 covers minutes of boundary activity.
const CAPACITY: usize = 512;

/// One recorded boundary event.
#[derive(Clone, Debug, PartialEq)]
pub struct Event {
    /// Milliseconds since the first event (monotonic; wall time is the log line's prefix).
    pub at_ms: u64,
    pub category: &'static str,
    pub detail: String,
}

impl Event {
    fn line(&self) -> String {
        format!("+{}ms {} {}", self.at_ms, self.category, self.detail)
    }
}

/// The pure ring: capacity eviction and tail order, testable without the process state.
#[derive(Debug)]
struct Ring {
    events: VecDeque<Event>,
    capacity: usize,
}

impl Ring {
    fn new(capacity: usize) -> Ring {
        Ring {
            events: VecDeque::new(),
            capacity,
        }
    }

    fn push(&mut self, event: Event) {
        if self.events.len() == self.capacity {
            self.events.pop_front();
        }
        self.events.push_back(event);
    }

    fn tail(&self, n: usize) -> Vec<String> {
        self.events
            .iter()
            .skip(self.events.len().saturating_sub(n))
            .map(Event::line)
            .collect()
    }
}

static RING: Mutex<Option<Ring>> = Mutex::new(None);
static ENABLED: AtomicBool = AtomicBool::new(false);
static START: OnceLock<Instant> = OnceLock::new();

fn lock() -> std::sync::MutexGuard<'static, Option<Ring>> {
    RING.lock().unwrap_or_else(|e| e.into_inner())
}

/// Whether events also stream to `rexplorer-diag.log` beside `rexplorer.log` (the profile's
/// `diag_log`). `REXPLORER_DIAG=1` forces streaming on regardless, for capturing a live
/// reproduction without editing the profile; the ring records either way.
pub fn set_enabled(on: bool) {
    ENABLED.store(on, Ordering::Relaxed);
}

fn streaming() -> bool {
    static ENV: OnceLock<bool> = OnceLock::new();
    ENABLED.load(Ordering::Relaxed)
        || *ENV.get_or_init(|| std::env::var_os("REXPLORER_DIAG").is_some_and(|v| v == "1"))
}

/// Records one boundary event. Cheap enough for navigation-scale call sites; never call this
/// from the message pump or a paint path.
pub fn event(category: &'static str, detail: String) {
    let at_ms = START.get_or_init(Instant::now).elapsed().as_millis() as u64;
    let event = Event {
        at_ms,
        category,
        detail,
    };
    if streaming() {
        // Same rotation as rexplorer.log (64 KB, then restart): a diagnostic stream must
        // never grow without bound on a user's disk.
        crate::crash::log_to(
            &crate::crash::state_path().with_file_name("rexplorer-diag.log"),
            &event.line(),
        );
    }
    lock().get_or_insert_with(|| Ring::new(CAPACITY)).push(event);
}

/// The newest `n` events as log lines, oldest first: the tail a crash/hang report carries.
pub fn tail(n: usize) -> Vec<String> {
    lock().as_ref().map_or_else(Vec::new, |r| r.tail(n))
}

/// A parsing name redacted for diagnostics: its kind and last segment only, never the full
/// path (a log the user sends for help must not map their disk). Shell names and CLSIDs are
/// not personal and pass through; a UNC place keeps only the share; a URL keeps scheme and
/// host, with any credentials dropped.
pub fn place(parsing_name: &str) -> String {
    let name = parsing_name.trim();
    if name.is_empty() {
        return "empty".into();
    }
    if let Some(rest) = name.strip_prefix("shell:") {
        return format!("shell:{rest}");
    }
    if name.starts_with("::{") {
        return format!("shell:{name}");
    }
    if let Some(rest) = name.strip_prefix(r"\\") {
        let share = rest.split('\\').nth(1).unwrap_or("");
        return if share.is_empty() {
            "unc:…".into()
        } else {
            format!(r"unc:…\{share}")
        };
    }
    if let Some((scheme, rest)) = name.split_once("://") {
        let host = rest.split('/').next().unwrap_or("");
        let host = host.rsplit('@').next().unwrap_or("");
        return format!("{scheme}://{host}/…");
    }
    let trimmed = name.trim_end_matches('\\');
    match trimmed.rsplit('\\').next() {
        Some(last) if !last.is_empty() && last.len() < trimmed.len() => format!(r"fs:…\{last}"),
        _ => format!("fs:{trimmed}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(at_ms: u64, detail: &str) -> Event {
        Event {
            at_ms,
            category: "test",
            detail: detail.into(),
        }
    }

    #[test]
    fn ring_evicts_oldest_and_tail_keeps_order() {
        let mut ring = Ring::new(3);
        for i in 0..5 {
            ring.push(ev(i, &format!("e{i}")));
        }
        assert_eq!(
            ring.tail(10),
            ["+2ms test e2", "+3ms test e3", "+4ms test e4"]
        );
        assert_eq!(ring.tail(2), ["+3ms test e3", "+4ms test e4"]);
        assert_eq!(ring.tail(0), Vec::<String>::new());
    }

    #[test]
    fn place_redacts_paths_and_credentials() {
        assert_eq!(place(r"C:\Users\someone\Downloads"), r"fs:…\Downloads");
        assert_eq!(place(r"C:\"), r"fs:C:");
        assert_eq!(place(r"\\server\share\folder\file"), r"unc:…\share");
        assert_eq!(place("shell:MyComputerFolder"), "shell:MyComputerFolder");
        assert_eq!(
            place("::{20D04FE0-3AEA-1069-A2D8-08002B30309D}"),
            "shell:::{20D04FE0-3AEA-1069-A2D8-08002B30309D}"
        );
        assert_eq!(
            place("ftp://user:secret@host.example/pub"),
            "ftp://host.example/…"
        );
        assert_eq!(place(""), "empty");
    }
}

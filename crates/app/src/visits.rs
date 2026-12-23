//! Local user-intent journal: no scanning, thumbnails or OS access times
//! are visit signals. Persist only a bounded event batch at session save.
#[path = "visit_rank.rs"]
mod rank;

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use rank::History;
pub(crate) use rank::{Kind, Visit, key};
use rexplorer_core::settings;

#[derive(Default)]
struct Store {
    path: Option<PathBuf>,
    pending: Vec<(Kind, String, u64)>,
    clear: Option<u64>,
}

const MAX_PENDING: usize = 512;
static STORE: Mutex<Option<Store>> = Mutex::new(None);
// Startup restores/dual-pane construction must not become real visits.
static STARTED: AtomicBool = AtomicBool::new(false);

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(1, |d| d.as_millis().min(u128::from(u64::MAX)) as u64)
}

pub(crate) fn start_tracking() {
    STARTED.store(true, Ordering::Release);
}

thread_local! { static SUPPRESSED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }
pub(crate) struct Suppress(bool);
impl Drop for Suppress {
    fn drop(&mut self) {
        SUPPRESSED.set(self.0);
    }
}
pub(crate) fn suppress() -> Suppress {
    Suppress(SUPPRESSED.replace(true))
}

pub(crate) fn tracking() -> bool {
    STARTED.load(Ordering::Acquire) && !SUPPRESSED.get()
}

pub(crate) fn configure(profile: &str) {
    // The profile string is untrusted. Encode, not concatenate a path.
    let path = (!profile.is_empty() && profile.len() <= 100).then(|| {
        let encoded: String = profile.bytes().map(|byte| format!("{byte:02x}")).collect();
        settings::dir().join(format!("visits-{encoded}.txt"))
    });
    let mut guard = STORE.lock().unwrap_or_else(|p| p.into_inner());
    if guard.as_ref().is_some_and(|s| s.path == path) {
        return;
    }
    if let Some(old) = guard.as_mut() {
        save(old);
    }
    *guard = Some(Store {
        path,
        ..Default::default()
    });
}

fn enabled(kind: Kind) -> bool {
    match kind {
        Kind::Folder => crate::home::SHOW_FREQUENT.load(Ordering::Relaxed),
        Kind::File => crate::home::SHOW_RECENT.load(Ordering::Relaxed),
    }
}

pub(crate) fn record(kind: Kind, path: &str) -> bool {
    if !tracking() || !enabled(kind) || key(path).is_none() || !crate::ui::is_fixed_drive(path) {
        return false;
    }
    let mut guard = STORE.lock().unwrap_or_else(|p| p.into_inner());
    let Some(s) = guard.as_mut().filter(|s| s.path.is_some()) else {
        return false;
    };
    let at = now();
    if s.pending.len() >= MAX_PENDING {
        // Preserve bounded memory even on persist failure. The oldest
        // unpublished suggestion, not a filesystem operation, is forgotten.
        s.pending.remove(0);
    }
    s.pending.push((kind, path.into(), at));
    true
}

fn read(path: &Path) -> Option<History> {
    match settings::read_limited(path, rank::MAX_BYTES) {
        Ok(text) => History::decode(&text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(History::default()),
        Err(_) => None,
    }
}

fn replay(history: &mut History, clear: Option<u64>, events: &[(Kind, String, u64)]) {
    if let Some(at) = clear {
        history.clear(at);
    }
    for (kind, path, at) in events {
        history.record(*kind, path, *at);
    }
}

fn save(s: &mut Store) {
    if s.pending.is_empty() && s.clear.is_none() {
        return;
    }
    let Some(path) = &s.path else { return };
    let Some(parent) = path.parent() else { return };
    let Ok(_tx) = settings::transaction(parent) else {
        return;
    };
    let mut history = match read(path) {
        Some(h) => h,
        None if s.clear.is_some() => History::default(),
        None => return,
    };
    replay(&mut history, s.clear, &s.pending);
    if settings::write_atomic(path, history.encode()).is_ok() {
        s.pending.clear();
        s.clear = None;
    }
}

pub(crate) fn flush() {
    if let Some(s) = STORE.lock().unwrap_or_else(|p| p.into_inner()).as_mut() {
        save(s);
    }
}

/// Return whether the clear was committed, not just applied to memory.
pub(crate) fn clear() -> bool {
    let mut guard = STORE.lock().unwrap_or_else(|p| p.into_inner());
    let Some(s) = guard.as_mut().filter(|s| s.path.is_some()) else {
        return true;
    };
    s.clear = Some(now());
    s.pending.clear();
    save(s);
    s.clear.is_none()
}

/// On the existing Home load worker. Never hold the journal lock while
/// binding Shell items or reading file properties. Atomic snapshots are
/// coherent without taking the interprocess writer lock.
pub(crate) fn snapshot() -> (Vec<Visit>, Vec<Visit>) {
    if !enabled(Kind::Folder) && !enabled(Kind::File) {
        return Default::default();
    }
    let (path, clear, pending) = {
        let guard = STORE.lock().unwrap_or_else(|p| p.into_inner());
        let Some(s) = guard.as_ref() else {
            return Default::default();
        };
        (s.path.clone(), s.clear, s.pending.clone())
    };
    let Some(path) = path else {
        return Default::default();
    };
    let Some(mut history) = read(&path) else {
        return Default::default();
    };
    replay(&mut history, clear, &pending);
    let at = now();
    (
        if enabled(Kind::Folder) {
            history.ranked(Kind::Folder, at, 12)
        } else {
            Vec::new()
        },
        if enabled(Kind::File) {
            history.ranked(Kind::File, at, 40)
        } else {
            Vec::new()
        },
    )
}

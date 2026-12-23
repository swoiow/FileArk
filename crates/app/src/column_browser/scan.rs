//! Bounded passive column listings. The worker owns all COM objects and publishes
//! only plain data. At most one shell call is in flight per lane (two per window); cancellation
//! is cooperative between calls, so a blocked provider never blocks the UI on Drop.

use std::sync::{Arc, Condvar, Mutex};

use rexplorer_core::com::ComInit;
use rexplorer_core::folder::ShellFolder;
use rexplorer_core::item::never_shows_ext;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

const RAW_LIMIT: usize = 1024;
const ROW_LIMIT: usize = 256;
const BYTE_LIMIT: usize = 256 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Row {
    pub name: String,
    pub path: String,
    pub folder: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Preview {
    pub rows: Vec<Row>,
    pub truncated: bool,
    pub error: bool,
}

impl Preview {
    /// The active path can be outside a partial enumeration. Reserve room
    /// for its marker without exceeding either snapshot resource budget.
    pub(super) fn insert_marker(&mut self, row: Row) {
        let cost = |r: &Row| r.name.len().saturating_add(r.path.len());
        let added = cost(&row);
        if added > BYTE_LIMIT {
            self.truncated = true;
            return;
        }
        let mut bytes = self.rows.iter().map(cost).sum::<usize>();
        while self.rows.len() >= ROW_LIMIT || bytes.saturating_add(added) > BYTE_LIMIT {
            let Some(removed) = self.rows.pop() else {
                break;
            };
            bytes -= cost(&removed);
            self.truncated = true;
        }
        self.rows.insert(0, row);
    }
}

#[derive(Clone, Debug)]
pub(super) struct Request {
    pub token: u64,
    pub path: String,
    pub show_hidden: bool,
    pub show_protected: bool,
    pub show_extensions: bool,
}

#[derive(Clone, Debug)]
pub(super) struct ResultRow {
    pub token: u64,
    pub path: String,
    pub preview: Preview,
}

#[derive(Default)]
struct State {
    latest: u64,
    pending: Option<(u64, Request)>,
    /// The request the worker has taken and not yet completed. Tracked so a
    /// dying worker can still complete it with an error instead of leaving
    /// the lane's inflight token set forever.
    active: Option<(u64, Request)>,
    done: Option<ResultRow>,
    closed: bool,
    failed: bool,
}

impl State {
    fn request(&mut self, req: Request) {
        self.cancel();
        if self.failed {
            self.done = Some(result(
                req,
                Preview {
                    error: true,
                    ..Default::default()
                },
            ));
        } else {
            self.pending = Some((self.latest, req));
        }
    }

    fn cancel(&mut self) {
        self.latest = self.latest.wrapping_add(1);
        self.pending = None;
        self.done = None;
    }

    fn current(&self, sequence: u64) -> bool {
        !self.closed && sequence == self.latest
    }

    fn take_pending(&mut self) -> Option<(u64, Request)> {
        let taken = self.pending.take()?;
        self.active = Some(taken.clone());
        Some(taken)
    }

    fn complete(&mut self, sequence: u64, req: Request, preview: Preview) -> bool {
        if self.active.as_ref().is_some_and(|(s, _)| *s == sequence) {
            self.active = None;
        }
        if !self.current(sequence) {
            return false;
        }
        self.done = Some(result(req, preview));
        true
    }

    /// The worker is gone (COM initialization failed, or it panicked): the
    /// lane is failed for good and every later request completes at once
    /// with an error preview (see `request`). The request in hand, if it is
    /// still the current one, completes with an error now so the UI clears
    /// its inflight token instead of re-arming the poll timer forever.
    /// Returns whether a completion was posted for the caller to notify.
    fn fail(&mut self) -> bool {
        if self.closed {
            return false;
        }
        self.failed = true;
        // In hand or merely queued (COM failed before the first take): the
        // current request completes either way, nothing stays pending.
        let candidate = self.active.take().or_else(|| self.pending.take());
        self.pending = None;
        let Some((sequence, req)) = candidate else {
            return false;
        };
        if sequence != self.latest {
            return false;
        }
        self.done = Some(result(
            req,
            Preview {
                error: true,
                ..Default::default()
            },
        ));
        true
    }
}

fn result(req: Request, preview: Preview) -> ResultRow {
    ResultRow {
        token: req.token,
        path: req.path,
        preview,
    }
}

type Shared = Arc<(Mutex<State>, Condvar)>;

fn lock(shared: &Shared) -> std::sync::MutexGuard<'_, State> {
    shared.0.lock().unwrap_or_else(|e| e.into_inner())
}

pub(super) struct Worker {
    shared: Shared,
    hwnd: usize,
}

impl Worker {
    pub(super) fn new(hwnd: HWND, name: &str) -> Self {
        let hwnd = hwnd.0 as usize;
        let shared = Arc::new((Mutex::new(State::default()), Condvar::new()));
        let worker = shared.clone();
        if std::thread::Builder::new()
            .name(name.into())
            .spawn(move || run(&worker, hwnd))
            .is_err()
        {
            lock(&shared).failed = true;
        }
        Self { shared, hwnd }
    }

    pub(super) fn request(&self, request: Request) {
        let completed = {
            let mut state = lock(&self.shared);
            state.request(request);
            state.done.is_some()
        };
        self.shared.1.notify_one();
        if completed {
            notify(self.hwnd);
        }
    }

    pub(super) fn cancel(&self) {
        lock(&self.shared).cancel();
    }

    pub(super) fn take(&self) -> Option<ResultRow> {
        lock(&self.shared).done.take()
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        {
            let mut s = lock(&self.shared);
            s.closed = true;
            s.cancel();
        }
        self.shared.1.notify_one();
        // Deliberately detached: COM may be blocked inside a shell provider.
    }
}

fn notify(hwnd: usize) {
    // The HWND is an opaque value, never a dereferenced pointer. A stale notification
    // carries no payload and the receiving window merely checks its own result slot.
    let _ = unsafe {
        PostMessageW(
            Some(HWND(hwnd as *mut std::ffi::c_void)),
            crate::column_browser::WM_SCAN_DONE,
            WPARAM(0),
            LPARAM(0),
        )
    };
}

/// Run one scan, turning a panic into `None`. The worker does not continue
/// after a panic — COM state is unknown — it fails the lane and exits; this
/// only keeps the panic from killing the thread with the lane wedged.
fn guarded<T>(work: impl FnOnce() -> T) -> Option<T> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)).ok()
}

/// Fails the lane on any worker exit that is not a clean close, including a
/// panic outside the guarded scan. A clean close sets `closed` first, and
/// `State::fail` then posts nothing.
struct ExitGuard<'a> {
    shared: &'a Shared,
    hwnd: usize,
}

impl Drop for ExitGuard<'_> {
    fn drop(&mut self) {
        // Notify under the lock, as in `run`: teardown sets `closed` under
        // the same lock before the HWND can be destroyed and reused.
        let mut state = lock(self.shared);
        if state.fail() {
            notify(self.hwnd);
        }
    }
}

fn run(shared: &Shared, hwnd: usize) {
    let _exit = ExitGuard { shared, hwnd };
    let com = ComInit::mta();
    if !com.ok() {
        // No apartment, no shell calls: fail the lane explicitly instead of
        // letting every scan degrade into an unexplained provider error.
        let mut state = lock(shared);
        if state.fail() {
            notify(hwnd);
        }
        return;
    }
    loop {
        let (sequence, req) = {
            let mut state = lock(shared);
            loop {
                if state.closed {
                    return;
                }
                if let Some(taken) = state.take_pending() {
                    break taken;
                }
                state = shared.1.wait(state).unwrap_or_else(|e| e.into_inner());
            }
        };
        let current = || lock(shared).current(sequence);
        let Some(preview) = guarded(|| scan(&req, current)) else {
            let mut state = lock(shared);
            if state.fail() {
                notify(hwnd);
            }
            return;
        };
        // Notify under the lock: window teardown drops the worker (taking
        // this lock to set `closed`) before the HWND can be destroyed and
        // reused, so the post can never land on a recycled window. The
        // post itself is non-blocking and runs no receiver code.
        let mut state = lock(shared);
        if state.complete(sequence, req, preview) {
            notify(hwnd);
        }
    }
}

fn row_name(shown: String, file: &str, show: bool, folder: bool) -> String {
    if folder {
        return shown;
    }
    let ext = file.rfind('.').filter(|&n| n > 0).map_or("", |n| &file[n..]);
    if !show && !ext.is_empty() && shown.ends_with(ext) {
        shown[..shown.len() - ext.len()].to_string()
    } else if show
        && !ext.is_empty()
        && file.strip_suffix(ext) == Some(shown.as_str())
        && !never_shows_ext(ext)
    {
        file.to_string()
    } else {
        shown
    }
}

fn append(preview: &mut Preview, bytes: &mut usize, row: Row) -> bool {
    let cost = row.name.len().saturating_add(row.path.len());
    if preview.rows.len() >= ROW_LIMIT || bytes.saturating_add(cost) > BYTE_LIMIT {
        preview.truncated = true;
        return false;
    }
    *bytes += cost;
    preview.rows.push(row);
    true
}

fn scan(req: &Request, current: impl Fn() -> bool) -> Preview {
    let mut preview = Preview::default();
    if !current() {
        return preview;
    }
    // Scope is one directory only. No recursion, thumbnails, metadata columns, or file content.
    if req.path.len() > BYTE_LIMIT {
        preview.error = true;
        return preview;
    }
    // Eligibility classified the target on the UI thread, but a folder can
    // be replaced by a junction or an archive between then and now. Recheck
    // the whole chain here, root-first, before the shell parses anything:
    // the worker never enumerates through a link or into a stream folder.
    if !crate::ui::is_fixed_drive(&req.path)
        || !super::model::chain_plain(&req.path, rexplorer_core::tree::is_plain_directory)
    {
        preview.error = true;
        return preview;
    }
    let Ok(folder) = ShellFolder::parse(&req.path) else {
        preview.error = true;
        return preview;
    };
    if !current() {
        return preview;
    }
    let mut bytes = 0usize;
    let result = folder.enumerate_preview(RAW_LIMIT, |item| {
        if !current() {
            return false;
        }
        if !item.is_shown(req.show_hidden, req.show_protected) {
            return true;
        }
        let folder = crate::source::named_folder(&item);
        let path = item.parsing_name();
        let shown = item.in_folder_name();
        if path.is_empty() || shown.is_empty() {
            // A provider refusing names is not silently reported as a wholly successful empty list.
            preview.error = true;
            return true;
        }
        let file = if folder {
            String::new()
        } else {
            item.file_name()
        };
        let name = row_name(shown, &file, req.show_extensions, folder);
        append(&mut preview, &mut bytes, Row { name, path, folder })
    });
    match result {
        Ok(truncated) => preview.truncated |= truncated,
        Err(_) => preview.error = true,
    }
    if !current() {
        return Preview::default();
    }
    // Cached keys: one lowercase per row, not one per comparison.
    preview
        .rows
        .sort_by_cached_key(|r| (!r.folder, r.name.to_lowercase(), r.path.clone()));
    preview
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(token: u64) -> Request {
        Request {
            token,
            path: format!("C:\\test{token}"),
            show_hidden: false,
            show_protected: false,
            show_extensions: true,
        }
    }

    #[test]
    fn latest_request_coalesces_and_stale_completion_is_discarded() {
        let mut state = State::default();
        state.request(req(1));
        let (old, old_request) = state.pending.take().unwrap();
        state.request(req(2));
        state.request(req(3));
        state.complete(old, old_request, Preview::default());
        assert!(state.done.is_none());
        let (new, request) = state.pending.take().unwrap();
        assert_eq!(request.token, 3);
        state.complete(new, request, Preview::default());
        assert_eq!(state.done.take().unwrap().token, 3);
    }

    #[test]
    fn cancellation_and_close_discard_completion() {
        let mut state = State::default();
        state.request(req(1));
        let (seq, request) = state.pending.take().unwrap();
        state.cancel();
        state.complete(seq, request, Preview::default());
        assert!(state.done.is_none());
        state.request(req(2));
        let (seq, request) = state.pending.take().unwrap();
        state.closed = true;
        state.complete(seq, request, Preview::default());
        assert!(state.done.is_none());
    }

    #[test]
    fn worker_failure_completes_the_current_request_and_sticks() {
        // In hand: the error completion clears the lane's inflight token.
        let mut state = State::default();
        state.request(req(1));
        let _taken = state.take_pending().unwrap();
        assert!(state.fail());
        let done = state.done.take().unwrap();
        assert_eq!(done.token, 1);
        assert!(done.preview.error);
        // The lane stays failed: later requests error-complete at once
        // instead of queueing for a worker that no longer exists.
        state.request(req(2));
        assert!(state.pending.is_none());
        let done = state.done.take().unwrap();
        assert_eq!(done.token, 2);
        assert!(done.preview.error);

        // Merely queued (COM initialization failed before the first take).
        let mut state = State::default();
        state.request(req(3));
        assert!(state.fail());
        assert!(state.pending.is_none());
        assert_eq!(state.done.take().unwrap().token, 3);

        // Nothing in hand: no completion, but the failure still sticks.
        let mut state = State::default();
        assert!(!state.fail());
        state.request(req(4));
        assert!(state.done.take().unwrap().preview.error);
    }

    #[test]
    fn worker_failure_never_resurrects_a_stale_or_closed_request() {
        // Cancelled before the failure: no completion for the stale token,
        // and the next request still error-completes on the failed lane.
        let mut state = State::default();
        state.request(req(1));
        let _taken = state.take_pending().unwrap();
        state.cancel();
        assert!(!state.fail());
        assert!(state.done.is_none());
        state.request(req(2));
        assert_eq!(state.done.take().unwrap().token, 2);

        // Completed before the failure: the real result is not overwritten.
        let mut state = State::default();
        state.request(req(1));
        let (seq, request) = state.take_pending().unwrap();
        assert!(state.complete(seq, request, Preview::default()));
        assert!(!state.fail());
        assert!(!state.done.take().unwrap().preview.error);

        // Closed (window teardown): failure posts nothing.
        let mut state = State::default();
        state.request(req(1));
        let _taken = state.take_pending().unwrap();
        state.closed = true;
        assert!(!state.fail());
        assert!(state.done.is_none());
    }

    #[test]
    fn guarded_scan_turns_a_panic_into_a_failure() {
        assert_eq!(guarded(|| 7), Some(7));
        assert_eq!(guarded(|| -> i32 { panic!("provider") }), None);
    }

    #[test]
    fn row_and_byte_limits_are_independent() {
        let mut preview = Preview::default();
        let mut bytes = 0;
        let row = Row {
            name: "a".into(),
            path: "C:\\a".into(),
            folder: true,
        };
        for _ in 0..ROW_LIMIT {
            assert!(append(&mut preview, &mut bytes, row.clone()));
        }
        assert!(!append(&mut preview, &mut bytes, row));
        assert!(preview.truncated);
        assert_eq!(preview.rows.len(), ROW_LIMIT);
        let mut preview = Preview::default();
        let mut bytes = 0;
        assert!(!append(
            &mut preview,
            &mut bytes,
            Row {
                name: "x".repeat(BYTE_LIMIT),
                path: "C:\\x".into(),
                folder: false
            }
        ));
        assert!(preview.rows.is_empty());
        assert!(preview.truncated);
    }

    #[test]
    fn inserting_authoritative_marker_obeys_both_snapshot_budgets() {
        let row = Row {
            name: "a".into(),
            path: "C:\\a".into(),
            folder: true,
        };
        let mut p = Preview {
            rows: vec![row; ROW_LIMIT],
            ..Default::default()
        };
        let marker = Row {
            name: "branch".into(),
            path: "C:\\branch".into(),
            folder: true,
        };
        p.insert_marker(marker.clone());
        assert_eq!(p.rows.len(), ROW_LIMIT);
        assert_eq!(p.rows[0], marker);
        assert!(p.truncated);

        let large = Row {
            name: "x".repeat(BYTE_LIMIT - 4),
            path: "x".repeat(4),
            folder: true,
        };
        let mut p = Preview {
            rows: vec![large],
            ..Default::default()
        };
        p.insert_marker(marker.clone());
        assert_eq!(p.rows, vec![marker]);
        assert!(p.truncated);
    }
}

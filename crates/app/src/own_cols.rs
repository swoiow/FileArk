//! Columns filebox works out itself, shown in Details beside the shell's (see docs\ARCHITECTURE.md, "Own columns").
//! An own column is an `Own` with a key in `BASE..=LAST`: a shell column index no folder uses, so folders.txt keeps it
//! like any column (`session::FolderView::cols`) and an older build, which asks the folder for that index and gets
//! nothing, leaves it out of the header and keeps the folder's line. Own columns are chosen like the shell's (header
//! menu, More...), sortable/filterable only for Color, never grouped, and offered only in file system folders.
//!
//! The list never waits for a value: `text` reads what is known and asks a worker for the rest, only for rows on screen
//! or a screen away (never the whole folder), and the row is redrawn when the value arrives (`on_value`).
//!
//! SHA-256 (`Own::Sha256`): the file's digest as 64 hex digits, worked out by `fm_core::hash` on one worker
//! thread, newest request first. A value is kept per path with the row's PIDL bytes (the shell stores a file's size
//! and time in them) and the size and last write the worker read: a row with the same PIDL shows it at once; another
//! (a reload after a change) stays pending while the worker reads size/time/identity again, and keeps it when they match,
//! else reads the file again. A shell change notification for the file drops it.
//!
//! Tags and Note (`Own::Tags`, `Own::Note`): what tags.rs keeps in memory for the path, the note's first line. No worker.

use std::collections::HashMap;
use std::io;
use std::os::windows::fs::MetadataExt;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};

use fm_core::folder::Column;
use fm_core::hash;
use fm_core::i18n::{tr, trf};
use fm_core::item::ShellItem;
use windows::Win32::System::DataExchange::GetClipboardSequenceNumber;
use windows::Win32::UI::Shell::Common::SHCOLSTATE_TYPE_STR;

use super::*;
use crate::mailbox::Mailbox;
use crate::nav::listing;
use crate::views::View;

/// The own columns' keys: shell column indices past any folder's (core's `all_columns` asks up to 1000), within 16
/// bits (the header menu's ids are 1 + index below 0x10001, and a sort column goes in CompareIDs' low word).
pub(crate) const BASE: u32 = 0xF000;
const LAST: u32 = 0xFFFE;

/// A value an own column's worker found is in `DONE`.
pub(crate) const WM_OWN_VALUE: u32 = WM_APP + 28;
pub(crate) static DONE: Mailbox<Done> = Mailbox::new();

/// Files read for the SHA-256 column since the start (the smoke checks read it as the `filebox.hashed` property).
pub(crate) static HASHED: AtomicUsize = AtomicUsize::new(0);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Own {
    Sha256 = 0,
    Tags = 1,
    Note = 2,
    /// A folder compare's mark (compare_view.rs): added to both panes while a compare is shown, never offered.
    Compare = 3,
    /// Filebox-owned semantic color, always an in-memory label.
    Color = 4,
}

impl Own {
    const ALL: [Own; 5] = [Own::Sha256, Own::Tags, Own::Note, Own::Compare, Own::Color];
    /// The columns a person can choose (header menu, More...).
    const OFFERED: [Own; 4] = [Own::Sha256, Own::Tags, Own::Note, Own::Color];

    pub(crate) fn index(self) -> u32 {
        BASE + self as u32
    }

    pub(crate) fn of(index: u32) -> Option<Own> {
        Own::ALL.into_iter().find(|o| o.index() == index)
    }

    pub(crate) fn column(self) -> Column {
        let (title, width_chars) = match self {
            Own::Sha256 => (tr("col.sha256"), 66),
            Own::Tags => (tr("col.tags"), 24),
            Own::Note => (tr("col.note"), 32),
            Own::Compare => (tr("col.compare"), 14),
            Own::Color => (tr("col.color"), 8),
        };
        Column {
            index: self.index(),
            title: title.to_string(),
            width_chars,
            right_align: false,
            kind: SHCOLSTATE_TYPE_STR,
        }
    }
}

/// Whether shell column `index` is an own column's key (a newer build's too).
pub(crate) fn is_own(index: u32) -> bool {
    (BASE..=LAST).contains(&index)
}

/// Only the in-memory Color label may participate in sorting and filtering.
pub(crate) fn sortable(index: u32) -> bool {
    !is_own(index) || index == Own::Color.index()
}

/// The own columns a listing of `folder` (its parsing name) offers: file system folders only. Any thread.
pub(crate) fn offered(folder: &str) -> Vec<Column> {
    if crate::ui::is_fs_path(folder) {
        Own::OFFERED.map(Own::column).to_vec()
    } else {
        Vec::new()
    }
}

/// Row `i`'s text in column `own` of pane `p`'s listing, `item` a copy of the row's item. Never reads the disk or
/// waits: a value not known yet is asked of the pane's worker (only for a row on screen or a screen away) and shows as
/// pending.
pub(crate) unsafe fn text(
    app: *mut App,
    p: &mut crate::dual::PaneRef,
    own: Own,
    i: usize,
    item: &ShellItem,
) -> String {
    match own {
        Own::Sha256 => {
            if p.views.view != View::Details || crate::source::named_folder(item) {
                return String::new();
            }
            let path = item.parsing_name();
            let pidl = crate::source::pidl_bytes(&item.pidl).to_vec();
            // A hidden pane asks for nothing: its queued work is retired
            // when it hides (`State::pause`), and no paint of it re-queues.
            let near = IsWindowVisible(p.list).as_bool() && near_screen(p.list, i);
            let hwnd = (*app).hwnd.0 as isize;
            match p.views.own.sha(hwnd).show(&path, &pidl, near) {
                Some(v) => v.text(),
                None => tr("col.sha256.pending").to_string(),
            }
        }
        Own::Tags | Own::Note => (*app).tags.cell(own, &item.parsing_name()),
        Own::Compare => crate::compare_view::text(app, p, item),
        // Expose the localized label to keyboard/accessibility/native fallback.
        Own::Color => {
            crate::tags::row_color(app, p, i).ok().flatten().map_or_else(String::new, |c| {
                crate::tags::color_name(Some(c)).to_string()
            })
        }
    }
}

/// Row `i` is on screen or within a screen of it (Details). With groups shown the top index says nothing: then the
/// list's own answer for the row.
unsafe fn near_screen(list: HWND, i: usize) -> bool {
    if SendMessageW(list, LVM_ISITEMVISIBLE, Some(WPARAM(i)), None).0 != 0 {
        return true;
    }
    let top = SendMessageW(list, LVM_GETTOPINDEX, None, None).0 as i32;
    let per = SendMessageW(list, LVM_GETCOUNTPERPAGE, None, None).0 as i32 + 1;
    crate::thumbs::visible_range(top, per, usize::MAX, per).contains(&i)
}

/// The active tab is shown again, or its columns changed: work asked for another folder, or for a column no longer
/// shown, stops. A reload of the same folder keeps it.
pub(crate) unsafe fn shown(app: *mut App) {
    crate::tags::fresh(app);
    let want = listing(app)
        .filter(|l| l.columns.iter().any(|c| c.index == Own::Sha256.index()))
        .map(|l| l.folder.parsing_name.clone());
    (*app).views.own.showing(want.unwrap_or_default());
}

/// WM_SHELL_CHANGE: values of the changed items (lowercase parsing names) are read again when next shown.
pub(crate) fn forget(views: &mut crate::views::Views, names: &[String]) {
    if let Some(h) = &mut views.own.sha {
        // A result that was already reading a changed item may arrive after the notification.
        // Invalidate its generation too, so it cannot repopulate the cache.
        if h.asked.keys().any(|path| names.iter().any(|n| n == &path.to_lowercase())) {
            h.cancel_all();
        }
        h.known.retain(|k, _| !names.iter().any(|n| n == &k.to_lowercase()));
        h.known_bytes = h.known.iter().map(|(k, v)| key_bytes(k, &v.pidl)).sum();
    }
}

/// WM_OWN_VALUE: keeps the value and repaints the list, whose rows on screen read their cells again (from what is known).
pub(crate) unsafe fn on_value(app: *mut App) {
    let hwnd = (*app).hwnd;
    if let Some(done) = DONE.take(hwnd) {
        crate::instance::signal_hashed(hwnd, HASHED.load(Ordering::Relaxed));
        match done {
            Done::Value(from, v) => {
                // To the pane whose worker read it, focused or not (dual pane: each pane's views has its own worker).
                for (list, views) in crate::dual::all_views(app) {
                    if let Some(h) = views.own.sha.as_mut().filter(|h| h.id == from) {
                        h.answered(v);
                        // Not erased first: the rows keep their pixels until the new text is drawn, so nothing flickers.
                        let _ = InvalidateRect(Some(list), None, false);
                        break;
                    }
                }
            }
        }
    }
    if let Some(result) = take_copy_result(hwnd) {
        // copied() may pump messages. Do not access App after the notice.
        copied(hwnd, result);
    }
}

/// Whether "Copy SHA-256" has something to copy: a selected file (no folder) in a file system folder.
pub(crate) unsafe fn can_copy(app: *mut App) -> bool {
    if SendMessageW((*app).list, LVM_GETSELECTEDCOUNT, None, None).0 as usize > MAX_COPY_FILES {
        return false;
    }
    let Some(l) = listing(app).filter(|l| crate::ui::is_fs_path(&l.folder.parsing_name)) else {
        return false;
    };
    crate::list::selected_indices((*app).list)
        .iter()
        .filter_map(|&i| l.items.get(i))
        .any(|it| !crate::source::named_folder(it))
}

/// "Copy SHA-256": the selected files' digests on the clipboard, one line per file (a single file: the digest alone;
/// several: `digest  name`, as sha256sum writes them). Files are read on a worker; a known value is not read again.
pub(crate) unsafe fn copy(app: *mut App) {
    let hwnd = (*app).hwnd;
    let list = (*app).list;
    // Capture before resolving Shell names, which may pump messages.
    let sequence = GetClipboardSequenceNumber();
    // Reject oversized selection before materializing its paths and native row identities.
    if SendMessageW(list, LVM_GETSELECTEDCOUNT, None, None).0 as usize > MAX_COPY_FILES {
        message(hwnd, tr("err.hash_copy_limit"));
        return;
    }
    let rows = crate::list::selected_indices(list);
    if (*app).list != list {
        return;
    }
    let Some(l) = listing(app).filter(|l| crate::ui::is_fs_path(&l.folder.parsing_name)) else {
        let _ = MessageBeep(MB_OK);
        return;
    };
    // Own a bounded snapshot before Shell calls. No borrowed listing or row survives a pump.
    let mut items = Vec::new();
    let mut snapshot_bytes = 0usize;
    for i in rows {
        if let Some(it) = l.items.get(i) {
            snapshot_bytes =
                snapshot_bytes.saturating_add(crate::source::pidl_bytes(&it.pidl).len() + 256);
            if items.len() == MAX_COPY_FILES || snapshot_bytes > MAX_COPY_BYTES {
                message(hwnd, tr("err.hash_copy_limit"));
                return;
            }
            items.push(it.clone());
        }
    }
    let ticket = begin_copy(hwnd, sequence);
    let mut files = Vec::new();
    let mut bytes = 0usize;
    for it in items.iter().filter(|it| !crate::source::named_folder(it)) {
        if ticket.load(Ordering::SeqCst) {
            return;
        }
        let path = it.parsing_name();
        let name = it.file_name();
        bytes = bytes.saturating_add(path.len() + name.len() + 256);
        if files.len() == MAX_COPY_FILES || bytes > MAX_COPY_BYTES {
            abandon_copy(hwnd, &ticket);
            message(hwnd, tr("err.hash_copy_limit"));
            return;
        }
        let prev = (*app).views.own.sha.as_ref().and_then(|h| h.cached_digest(&path));
        files.push(CopyFile { name, path, prev });
    }
    if files.is_empty() {
        abandon_copy(hwnd, &ticket);
        let _ = MessageBeep(MB_OK);
        return;
    }
    // A newer copy may have started while Shell names were being resolved.
    if !ticket.load(Ordering::SeqCst) {
        (*app).views.own.sha(hwnd.0 as isize).submit_copy(CopyJob { ticket, files });
    }
}

const MAX_COPY_FILES: usize = 4096;
const MAX_COPY_BYTES: usize = 2 << 20;

struct CopyFile {
    name: String,
    path: String,
    prev: Option<(Stamp, Value)>,
}

struct CopyJob {
    ticket: Arc<AtomicBool>,
    files: Vec<CopyFile>,
}

struct CopyResult {
    sequence: u32,
    total: usize,
    digests: Vec<(String, hash::Digest)>,
}

struct CopyOwner {
    hwnd: isize,
    ticket: Arc<AtomicBool>,
    sequence: u32,
    result: Option<CopyResult>,
}

#[derive(Default)]
struct CopyState {
    owner: Option<CopyOwner>,
}

impl CopyState {
    fn begin(&mut self, hwnd: isize, sequence: u32) -> Arc<AtomicBool> {
        if let Some(old) = self.owner.take() {
            old.ticket.store(true, Ordering::SeqCst);
        }
        let ticket = Arc::new(AtomicBool::new(false));
        self.owner = Some(CopyOwner {
            hwnd,
            ticket: ticket.clone(),
            sequence,
            result: None,
        });
        ticket
    }

    fn cancel(&mut self, hwnd: isize) -> bool {
        if self.owner.as_ref().is_some_and(|o| o.hwnd == hwnd) {
            if let Some(old) = self.owner.take() {
                old.ticket.store(true, Ordering::SeqCst);
            }
            true
        } else {
            false
        }
    }

    fn publish(
        &mut self,
        ticket: &Arc<AtomicBool>,
        total: usize,
        digests: Vec<(String, hash::Digest)>,
    ) -> Option<isize> {
        let owner = self.owner.as_mut().filter(|o| Arc::ptr_eq(&o.ticket, ticket))?;
        owner.result = Some(CopyResult {
            sequence: owner.sequence,
            total,
            digests,
        });
        Some(owner.hwnd)
    }

    fn take(&mut self, hwnd: isize) -> Option<CopyResult> {
        let result = self.owner.as_mut().filter(|o| o.hwnd == hwnd)?.result.take()?;
        self.owner = None;
        Some(result)
    }
}

// The clipboard has one current owner request per process, even across panes/windows.
// Only the latest result is stored, not a mailbox of arbitrarily many result strings.
static COPY: Mutex<CopyState> = Mutex::new(CopyState { owner: None });

fn lock_copy() -> std::sync::MutexGuard<'static, CopyState> {
    COPY.lock().unwrap_or_else(|e| e.into_inner())
}

fn begin_copy(hwnd: HWND, sequence: u32) -> Arc<AtomicBool> {
    lock_copy().begin(hwnd.0 as isize, sequence)
}

/// Cancel an explicit hash copy from this window (Esc and WM_DESTROY).
pub(crate) fn cancel_copy(hwnd: HWND) -> bool {
    lock_copy().cancel(hwnd.0 as isize)
}

fn abandon_copy(hwnd: HWND, ticket: &Arc<AtomicBool>) {
    let mut state = lock_copy();
    if state.owner.as_ref().is_some_and(|o| Arc::ptr_eq(&o.ticket, ticket)) {
        state.cancel(hwnd.0 as isize);
    }
}

fn take_copy_result(hwnd: HWND) -> Option<CopyResult> {
    lock_copy().take(hwnd.0 as isize)
}

fn run_copy(job: CopyJob, stop: &AtomicBool) {
    let total = job.files.len();
    let mut digests = Vec::new();
    for file in job.files {
        if stop.load(Ordering::SeqCst) || job.ticket.load(Ordering::SeqCst) {
            return;
        }
        // The cached stamp is verified on this worker, not assumed from the PIDL.
        let Some((value, _, _)) = compute_value(&file.path, &file.prev, &job.ticket) else {
            return;
        };
        if let Value::Digest(digest) = value {
            digests.push((file.name, digest));
        }
    }
    if stop.load(Ordering::SeqCst) || job.ticket.load(Ordering::SeqCst) {
        return;
    }
    let hwnd = lock_copy().publish(&job.ticket, total, digests);
    if let Some(hwnd) = hwnd {
        // No result is lost on a transient full message queue; the one process-wide
        // result slot stays bounded, and a new job or closed window retires it.
        loop {
            let wanted =
                lock_copy().owner.as_ref().is_some_and(|o| Arc::ptr_eq(&o.ticket, &job.ticket));
            if !wanted || stop.load(Ordering::SeqCst) {
                return;
            }
            if unsafe {
                PostMessageW(
                    Some(HWND(hwnd as *mut _)),
                    WM_OWN_VALUE,
                    WPARAM(0),
                    LPARAM(0),
                )
            }
            .is_ok()
            {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }
}

/// Clipboard text preserves the batch semantics even if all but one selected file failed.
fn batch_text(digests: &[(String, hash::Digest)], total: usize) -> String {
    match digests {
        [(_, d)] if total == 1 => hash::hex(d),
        _ => digests.iter().map(|(n, d)| format!("{}  {n}\r\n", hash::hex(d))).collect(),
    }
}

#[cfg(test)]
fn copy_text(digests: &[(String, hash::Digest)]) -> String {
    batch_text(digests, digests.len())
}

unsafe fn copied(hwnd: HWND, result: CopyResult) {
    let count = result.digests.len();
    let skipped = result.total - count;
    if count == 0 {
        message(
            hwnd,
            &trf(
                "err.hash_copy_skipped",
                &[("copied", &0), ("skipped", &skipped)],
            ),
        );
        return;
    }
    let text = batch_text(&result.digests, result.total);
    match fm_core::dragdrop::set_clipboard_text_if_unchanged(hwnd, &text, result.sequence) {
        Ok(true) if skipped != 0 => message(
            hwnd,
            &trf(
                "err.hash_copy_skipped",
                &[("copied", &count), ("skipped", &skipped)],
            ),
        ),
        Ok(true) => {}
        Ok(false) => message(hwnd, tr("err.hash_copy_clipboard_changed")),
        Err(e) => message(
            hwnd,
            &trf("err.hash_copy_failed", &[("error", &e.to_string())]),
        ),
    }
}

/// The own columns' state, per window (`views.own`).
#[derive(Default)]
pub(crate) struct State {
    sha: Option<Hashes>,
    /// The folder whose own columns may ask for work ("" for none).
    folder: String,
}

impl State {
    /// The SHA-256 worker, started on first use.
    fn sha(&mut self, hwnd: isize) -> &mut Hashes {
        self.sha.get_or_insert_with(|| Hashes::start(hwnd))
    }

    /// Called before the window drains worker mailboxes on destruction.
    pub(crate) fn stop(&mut self) {
        self.sha = None;
    }

    /// The pane hid: retire its automatic column work (queued and in
    /// flight). Known values stay for the resume; an explicit Copy SHA job
    /// is not column work and finishes independently.
    pub(crate) fn pause(&mut self) {
        if let Some(h) = &mut self.sha {
            h.cancel_all();
        }
        self.folder.clear();
    }

    fn showing(&mut self, folder: String) {
        if !folder.eq_ignore_ascii_case(&self.folder)
            && let Some(h) = &mut self.sha
        {
            h.cancel_all();
        }
        self.folder = folder;
    }
}

/// Size, last write as FILETIME ticks, and volume/file identity (when the filesystem exposes it).
/// A missing identity can still detect a changed size/time during a read, but cannot safely reuse a prior digest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Stamp {
    bytes: u64,
    modified: u64,
    identity: Option<(u64, u128)>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Value {
    Digest(hash::Digest),
    /// Why the file could not be read.
    Unreadable(io::ErrorKind),
}

impl Value {
    fn text(&self) -> String {
        match self {
            Value::Digest(d) => hash::hex(d),
            // A cloud file that is not on this device is not downloaded for its digest.
            Value::Unreadable(io::ErrorKind::Unsupported) => tr("col.sha256.online").to_string(),
            Value::Unreadable(_) => tr("col.sha256.unreadable").to_string(),
        }
    }
}

struct Known {
    pidl: Vec<u8>,
    stamp: Option<Stamp>,
    value: Value,
}

struct Ask {
    path: String,
    pidl: Vec<u8>,
    /// The size and time of the value known, if any: the same now means no read.
    prev: Option<(Stamp, Value)>,
    cancel: Arc<AtomicBool>,
}

pub(crate) enum Done {
    /// The value and the id of the `Hashes` whose worker read it.
    Value(usize, Found),
}

pub(crate) struct Found {
    /// Exact parsing name (case-sensitive folders can contain both spellings).
    path: String,
    pidl: Vec<u8>,
    stamp: Option<Stamp>,
    value: Value,
    generation: Arc<AtomicBool>,
}

#[derive(Default)]
struct WorkQueue {
    columns: Vec<Ask>,
    copy: Option<CopyJob>,
}

enum Work {
    Column(Ask),
    Copy(CopyJob),
}

type Queue = Arc<(Mutex<WorkQueue>, Condvar)>;

pub(crate) struct Hashes {
    /// Tells its worker's answers from another pane's.
    id: usize,
    /// By exact path, also used to open the file on the worker.
    known: HashMap<String, Known>,
    /// Paths asked for and not answered yet.
    asked: HashMap<String, usize>,
    asked_bytes: usize,
    known_bytes: usize,
    queue: Queue,
    /// Set (and replaced) when the work asked for so far is no longer wanted.
    cancel: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
}

/// Values kept at most; past it they all go, as any are as likely to be asked again.
const MAX_KNOWN: usize = 50_000;
const MAX_KNOWN_BYTES: usize = 16 << 20;
const MAX_ASKED: usize = 256;
const MAX_ASKED_BYTES: usize = 2 << 20;

// Account paths/PIDLs and a conservative fixed overhead for cache or outstanding entries.
// Count guards supplement these byte guards; they are not estimates of actual working set.
fn key_bytes(path: &str, pidl: &[u8]) -> usize {
    path.len().saturating_mul(2).saturating_add(pidl.len()).saturating_add(256)
}

impl Hashes {
    fn start(hwnd: isize) -> Hashes {
        let queue: Queue = Arc::default();
        let stop = Arc::new(AtomicBool::new(false));
        let (q, stopped) = (queue.clone(), stop.clone());
        static IDS: AtomicUsize = AtomicUsize::new(0);
        let id = IDS.fetch_add(1, Ordering::Relaxed);
        std::thread::spawn(move || {
            crate::ui::background_priority();
            while let Some(work) = next(&q, &stopped) {
                match work {
                    Work::Copy(job) => run_copy(job, &stopped),
                    Work::Column(ask) => {
                        let Some((found, read)) = compute(&ask) else {
                            continue;
                        };
                        if read {
                            HASHED.fetch_add(1, Ordering::Relaxed);
                        }
                        let wanted = || {
                            !stopped.load(Ordering::SeqCst) && !ask.cancel.load(Ordering::SeqCst)
                        };
                        let mut done = Done::Value(id, found);
                        // A full Win32 message queue is transient. Keep one bounded result
                        // instead of silently orphaning the row's outstanding reservation.
                        while wanted() {
                            match DONE.post_while(hwnd, WM_OWN_VALUE, done, wanted) {
                                Ok(()) => break,
                                Err(returned) => done = returned,
                            }
                            std::thread::sleep(std::time::Duration::from_millis(20));
                        }
                    }
                }
            }
        });
        Hashes::idle(id, queue, stop)
    }

    fn idle(id: usize, queue: Queue, stop: Arc<AtomicBool>) -> Hashes {
        Hashes {
            id,
            known: HashMap::new(),
            asked: HashMap::new(),
            asked_bytes: 0,
            known_bytes: 0,
            queue,
            cancel: Arc::default(),
            stop,
        }
    }

    /// The value to show for `path` with these PIDL bytes now (None: pending). One not known for this PIDL is asked
    /// of the worker when `near` (once until answered); a value from an older PIDL is not shown as current.
    fn show(&mut self, path: &str, pidl: &[u8], near: bool) -> Option<Value> {
        let key = path.to_string();
        let known = self.known.get(&key);
        if let Some(k) = known.filter(|k| k.pidl == pidl) {
            return Some(k.value.clone());
        }
        let bytes = key_bytes(path, pidl);
        if near
            && !self.asked.contains_key(&key)
            && self.asked.len() < MAX_ASKED
            && bytes <= MAX_ASKED_BYTES.saturating_sub(self.asked_bytes)
        {
            self.asked.insert(key.clone(), bytes);
            self.asked_bytes += bytes;
            let prev = known.and_then(|k| k.stamp.map(|s| (s, k.value.clone())));
            let ask = Ask {
                path: key,
                pidl: pidl.to_vec(),
                prev,
                cancel: self.cancel.clone(),
            };
            let (m, cv) = &*self.queue;
            m.lock().unwrap_or_else(|e| e.into_inner()).columns.push(ask);
            cv.notify_one();
        }
        None
    }

    /// Only a successful digest with a stable stamp is eligible for reuse by explicit copy.
    fn cached_digest(&self, path: &str) -> Option<(Stamp, Value)> {
        let known = self.known.get(path)?;
        if matches!(known.value, Value::Digest(_)) {
            Some((known.stamp?, known.value.clone()))
        } else {
            None
        }
    }

    #[cfg(test)]
    fn fresh(&self, path: &str, pidl: &[u8]) -> Option<Value> {
        self.known.get(path).filter(|k| k.pidl == pidl).map(|k| k.value.clone())
    }

    fn submit_copy(&mut self, job: CopyJob) {
        // Explicit work takes priority; cancel queued and currently hashing column rows.
        self.cancel_all();
        let (m, cv) = &*self.queue;
        m.lock().unwrap_or_else(|e| e.into_inner()).copy = Some(job);
        cv.notify_one();
    }

    fn answered(&mut self, f: Found) {
        // Navigation and change notifications may retire a request before its completion arrives.
        if !Arc::ptr_eq(&self.cancel, &f.generation) {
            return;
        }
        let Some(asked) = self.asked.remove(&f.path) else {
            return;
        };
        self.asked_bytes = self.asked_bytes.saturating_sub(asked);
        let bytes = key_bytes(&f.path, &f.pidl);
        if let Some(old) = self.known.remove(&f.path) {
            self.known_bytes = self.known_bytes.saturating_sub(key_bytes(&f.path, &old.pidl));
        }
        if self.known.len() >= MAX_KNOWN || bytes > MAX_KNOWN_BYTES.saturating_sub(self.known_bytes)
        {
            self.known.clear();
            self.known_bytes = 0;
        }
        if bytes <= MAX_KNOWN_BYTES {
            self.known_bytes += bytes;
            self.known.insert(
                f.path,
                Known {
                    pidl: f.pidl,
                    stamp: f.stamp,
                    value: f.value,
                },
            );
        }
    }

    /// Nothing asked so far is read: what is queued goes, the file being read stops.
    fn cancel_all(&mut self) {
        self.cancel.store(true, Ordering::SeqCst);
        DONE.forget_where(|done| matches!(done, Done::Value(id, _) if *id == self.id));
        self.cancel = Arc::default();
        self.asked.clear();
        self.asked_bytes = 0;
        self.queue.0.lock().unwrap_or_else(|e| e.into_inner()).columns.clear();
    }
}

impl Drop for Hashes {
    fn drop(&mut self) {
        // Not joined: the worker may be reading a big file.
        self.stop.store(true, Ordering::SeqCst);
        self.cancel.store(true, Ordering::SeqCst);
        DONE.forget_where(|done| matches!(done, Done::Value(id, _) if *id == self.id));
        self.queue.1.notify_all();
    }
}

/// The newest request, waiting for one; None once stopped.
fn next(q: &Queue, stop: &AtomicBool) -> Option<Work> {
    let (m, cv) = &**q;
    let mut g = m.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        if stop.load(Ordering::SeqCst) {
            return None;
        }
        if let Some(job) = g.copy.take() {
            return Some(Work::Copy(job));
        }
        if let Some(a) = g.columns.pop() {
            return Some(Work::Column(a));
        }
        g = cv.wait(g).unwrap_or_else(|e| e.into_inner());
    }
}

/// No recall: inspect only file metadata and the existing file-id query (attribute handle).
fn stamp(path: &str) -> Option<Stamp> {
    let path = Path::new(path);
    let m = std::fs::symlink_metadata(path).ok()?;
    if !m.is_file() || m.file_attributes() & hash::NOT_ON_DEVICE != 0 {
        return None;
    }
    Some(Stamp {
        bytes: m.len(),
        modified: m.last_write_time(),
        identity: fm_core::dups::file_id(path),
    })
}

/// Works out `ask` using the same checked read as an explicit copy.
fn compute(ask: &Ask) -> Option<(Found, bool)> {
    let (value, stamp, read) = compute_value(&ask.path, &ask.prev, &ask.cancel)?;
    Some((
        Found {
            path: ask.path.clone(),
            pidl: ask.pidl.clone(),
            stamp,
            value,
            generation: ask.cancel.clone(),
        },
        read,
    ))
}

/// Keep a successful result only when size and write time are unchanged through the read.
/// This is a metadata consistency check, not a filesystem snapshot against concurrent writers.
fn compute_value(
    path: &str,
    prev: &Option<(Stamp, Value)>,
    cancel: &AtomicBool,
) -> Option<(Value, Option<Stamp>, bool)> {
    if cancel.load(Ordering::SeqCst) {
        return None;
    }
    let now = stamp(path);
    if let (Some(now), Some((was, value))) = (now, prev)
        && now == *was
        && now.identity.is_some()
        && matches!(value, Value::Digest(_))
    {
        return Some((value.clone(), Some(now), false));
    }
    let value = match hash::file(Path::new(path), u64::MAX, cancel) {
        Err(e) if e.kind() == io::ErrorKind::Interrupted && cancel.load(Ordering::SeqCst) => {
            return None;
        }
        Ok(d) => Value::Digest(d),
        Err(e) => Value::Unreadable(e.kind()),
    };
    let after = stamp(path);
    if cancel.load(Ordering::SeqCst) {
        return None;
    }
    let (value, stable) = checked_value(value, now, after);
    Some((value, stable, true))
}

fn checked_value(
    value: Value,
    before: Option<Stamp>,
    after: Option<Stamp>,
) -> (Value, Option<Stamp>) {
    let stable = before.filter(|s| Some(*s) == after);
    if matches!(value, Value::Digest(_)) && stable.is_none() {
        (Value::Unreadable(io::ErrorKind::InvalidData), None)
    } else {
        (value, stable)
    }
}

#[cfg(test)]
#[path = "own_cols_tests.rs"]
mod tests;

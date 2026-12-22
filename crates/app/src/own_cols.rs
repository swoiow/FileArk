//! Columns rexplorer works out itself, shown in Details beside the shell's (see docs\ARCHITECTURE.md, "Own columns").
//! An own column is an `Own` with a key in `BASE..=LAST`: a shell column index no folder uses, so folders.txt keeps it
//! like any column (`session::FolderView::cols`) and an older build, which asks the folder for that index and gets
//! nothing, leaves it out of the header and keeps the folder's line. Own columns are chosen like the shell's (header
//! menu, More...), never sorted, grouped or filtered by, and offered only in file system folders.
//!
//! The list never waits for a value: `text` reads what is known and asks a worker for the rest, only for rows on screen
//! or a screen away (never the whole folder), and the row is redrawn when the value arrives (`on_value`).
//!
//! SHA-256 (`Own::Sha256`): the file's digest as 64 hex digits, worked out by `rexplorer_core::hash` on one worker
//! thread, newest request first. A value is kept per path with the row's PIDL bytes (the shell stores a file's size
//! and time in them) and the size and last write the worker read: a row with the same PIDL shows it at once; another
//! (a reload after a change) shows it while the worker reads the size and time again, and keeps it when they match,
//! else reads the file again. A shell change notification for the file drops it.
//!
//! Tags and Note (`Own::Tags`, `Own::Note`): what tags.rs keeps in memory for the path, the note's first line. No worker.

use std::collections::{HashMap, HashSet};
use std::io;
use std::os::windows::fs::MetadataExt;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};

use rexplorer_core::folder::Column;
use rexplorer_core::hash;
use rexplorer_core::i18n::tr;
use rexplorer_core::item::ShellItem;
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

/// Files read for the SHA-256 column since the start (the smoke checks read it as the `rexplorer.hashed` property).
pub(crate) static HASHED: AtomicUsize = AtomicUsize::new(0);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Own {
    Sha256 = 0,
    Tags = 1,
    Note = 2,
    /// A folder compare's mark (compare_view.rs): added to both panes while a compare is shown, never offered.
    Compare = 3,
}

impl Own {
    const ALL: [Own; 4] = [Own::Sha256, Own::Tags, Own::Note, Own::Compare];
    /// The columns a person can choose (header menu, More...).
    const OFFERED: [Own; 3] = [Own::Sha256, Own::Tags, Own::Note];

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

/// Whether shell column `index` is an own column's key (a newer build's too): never sorted, grouped or filtered by.
pub(crate) fn is_own(index: u32) -> bool {
    (BASE..=LAST).contains(&index)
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
            let near = near_screen(p.list, i);
            let hwnd = (*app).hwnd.0 as isize;
            match p.views.own.sha(hwnd).show(&path, &pidl, near) {
                Some(v) => v.text(),
                None => tr("col.sha256.pending").to_string(),
            }
        }
        Own::Tags | Own::Note => (*app).tags.cell(own, &item.parsing_name()),
        Own::Compare => crate::compare_view::text(app, p, item),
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
        h.known.retain(|k, _| !names.iter().any(|n| n == &k.to_lowercase()));
    }
}

/// WM_OWN_VALUE: keeps the value and repaints the list, whose rows on screen read their cells again (from what is known).
pub(crate) unsafe fn on_value(app: *mut App) {
    let Some(done) = DONE.take((*app).hwnd) else {
        return;
    };
    crate::instance::signal_hashed((*app).hwnd, HASHED.load(Ordering::Relaxed));
    match done {
        Done::Copy(text) => copied(app, &text),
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

/// Whether "Copy SHA-256" has something to copy: a selected file (no folder) in a file system folder.
pub(crate) unsafe fn can_copy(app: *mut App) -> bool {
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
    let Some(l) = listing(app).filter(|l| crate::ui::is_fs_path(&l.folder.parsing_name)) else {
        let _ = MessageBeep(MB_OK);
        return;
    };
    let rows = crate::list::selected_indices((*app).list);
    let files: Vec<(String, String, Option<Value>)> = rows
        .iter()
        .filter_map(|&i| l.items.get(i))
        .filter(|it| !crate::source::named_folder(it))
        .map(|it| {
            let path = it.parsing_name();
            let known = (*app)
                .views
                .own
                .sha
                .as_ref()
                .and_then(|h| h.fresh(&path, crate::source::pidl_bytes(&it.pidl)));
            (it.file_name(), path, known)
        })
        .collect();
    if files.is_empty() {
        let _ = MessageBeep(MB_OK);
        return;
    }
    let hwnd = (*app).hwnd.0 as isize;
    std::thread::spawn(move || {
        let never = AtomicBool::new(false);
        let digests: Vec<(String, hash::Digest)> = files
            .into_iter()
            .filter_map(|(name, path, known)| match known {
                Some(Value::Digest(d)) => Some((name, d)),
                _ => hash::file(Path::new(&path), u64::MAX, &never).ok().map(|d| (name, d)),
            })
            .collect();
        let _ = DONE.post(hwnd, WM_OWN_VALUE, Done::Copy(copy_text(&digests)));
    });
}

/// The clipboard text of `copy`; empty for no file.
fn copy_text(digests: &[(String, hash::Digest)]) -> String {
    match digests {
        [(_, d)] => hash::hex(d),
        _ => digests.iter().map(|(n, d)| format!("{}  {n}\r\n", hash::hex(d))).collect(),
    }
}

unsafe fn copied(app: *mut App, text: &str) {
    if text.is_empty() || rexplorer_core::dragdrop::set_clipboard_text((*app).hwnd, text).is_err() {
        let _ = MessageBeep(MB_OK);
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

    fn showing(&mut self, folder: String) {
        if !folder.eq_ignore_ascii_case(&self.folder)
            && let Some(h) = &mut self.sha
        {
            h.cancel_all();
        }
        self.folder = folder;
    }
}

/// (size, last write as FILETIME ticks): what says a file's contents may have changed.
type Stamp = (u64, u64);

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
    Copy(String),
}

pub(crate) struct Found {
    /// Lowercase parsing name.
    path: String,
    pidl: Vec<u8>,
    stamp: Option<Stamp>,
    value: Value,
}

type Queue = Arc<(Mutex<Vec<Ask>>, Condvar)>;

pub(crate) struct Hashes {
    /// Tells its worker's answers from another pane's.
    id: usize,
    /// By exact path, also used to open the file on the worker.
    known: HashMap<String, Known>,
    /// Paths asked for and not answered yet.
    asked: HashSet<String>,
    queue: Queue,
    /// Set (and replaced) when the work asked for so far is no longer wanted.
    cancel: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
}

/// Values kept at most; past it they all go, as any are as likely to be asked again.
const MAX_KNOWN: usize = 50_000;

impl Hashes {
    fn start(hwnd: isize) -> Hashes {
        let queue: Queue = Arc::new((Mutex::new(Vec::new()), Condvar::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let (q, stopped) = (queue.clone(), stop.clone());
        static IDS: AtomicUsize = AtomicUsize::new(0);
        let id = IDS.fetch_add(1, Ordering::Relaxed);
        std::thread::spawn(move || {
            crate::ui::background_priority();
            while let Some(ask) = next(&q, &stopped) {
                let Some((found, read)) = compute(&ask) else {
                    continue;
                };
                if read {
                    HASHED.fetch_add(1, Ordering::Relaxed);
                }
                let _ = DONE.post_while(hwnd, WM_OWN_VALUE, Done::Value(id, found), || {
                    !stopped.load(Ordering::SeqCst)
                });
            }
        });
        Hashes::idle(id, queue, stop)
    }

    fn idle(id: usize, queue: Queue, stop: Arc<AtomicBool>) -> Hashes {
        Hashes {
            id,
            known: HashMap::new(),
            asked: HashSet::new(),
            queue,
            cancel: Arc::default(),
            stop,
        }
    }

    /// The value to show for `path` with these PIDL bytes now (None: pending). One not known for this PIDL is asked
    /// of the worker when `near` (once until answered); a value known for an older PIDL of the file shows meanwhile.
    fn show(&mut self, path: &str, pidl: &[u8], near: bool) -> Option<Value> {
        let key = path.to_string();
        let known = self.known.get(&key);
        if let Some(k) = known.filter(|k| k.pidl == pidl) {
            return Some(k.value.clone());
        }
        let shown = known.map(|k| k.value.clone());
        if near && self.asked.insert(key.clone()) {
            let prev = known.and_then(|k| k.stamp.map(|s| (s, k.value.clone())));
            let ask = Ask {
                path: key,
                pidl: pidl.to_vec(),
                prev,
                cancel: self.cancel.clone(),
            };
            let (m, cv) = &*self.queue;
            m.lock().unwrap_or_else(|e| e.into_inner()).push(ask);
            cv.notify_one();
        }
        shown
    }

    /// The value known for `path` with exactly these PIDL bytes.
    fn fresh(&self, path: &str, pidl: &[u8]) -> Option<Value> {
        self.known.get(path).filter(|k| k.pidl == pidl).map(|k| k.value.clone())
    }

    fn answered(&mut self, f: Found) {
        self.asked.remove(&f.path);
        if self.known.len() >= MAX_KNOWN {
            self.known.clear();
        }
        self.known.insert(
            f.path,
            Known {
                pidl: f.pidl,
                stamp: f.stamp,
                value: f.value,
            },
        );
    }

    /// Nothing asked so far is read: what is queued goes, the file being read stops.
    fn cancel_all(&mut self) {
        self.cancel.store(true, Ordering::SeqCst);
        self.cancel = Arc::default();
        self.asked.clear();
        self.queue.0.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }
}

impl Drop for Hashes {
    fn drop(&mut self) {
        // Not joined: the worker may be reading a big file.
        self.stop.store(true, Ordering::SeqCst);
        self.cancel.store(true, Ordering::SeqCst);
        self.queue.1.notify_all();
    }
}

/// The newest request, waiting for one; None once stopped.
fn next(q: &Queue, stop: &AtomicBool) -> Option<Ask> {
    let (m, cv) = &**q;
    let mut g = m.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        if stop.load(Ordering::SeqCst) {
            return None;
        }
        if let Some(a) = g.pop() {
            return Some(a);
        }
        g = cv.wait(g).unwrap_or_else(|e| e.into_inner());
    }
}

/// The file's size and last write; None when it cannot be read (gone, refused).
fn stamp(path: &str) -> Option<Stamp> {
    std::fs::symlink_metadata(path).ok().map(|m| (m.len(), m.last_write_time()))
}

/// Works out `ask`: the value it had when the size and time are those it was read at (no read), else the file read
/// again; (the answer, whether the file was read). None when cancelled.
fn compute(ask: &Ask) -> Option<(Found, bool)> {
    let now = stamp(&ask.path);
    if let (Some(now), Some((was, value))) = (now, &ask.prev)
        && now == *was
    {
        return Some((
            Found {
                path: ask.path.clone(),
                pidl: ask.pidl.clone(),
                stamp: Some(now),
                value: value.clone(),
            },
            false,
        ));
    }
    let value = match hash::file(Path::new(&ask.path), u64::MAX, &ask.cancel) {
        Err(e) if e.kind() == io::ErrorKind::Interrupted => return None,
        Ok(d) => Value::Digest(d),
        Err(e) => Value::Unreadable(e.kind()),
    };
    // Written while it was read: no size and time are kept, so a reload (another PIDL) reads it again, never reuses it.
    let stamp = now.filter(|&s| stamp(&ask.path) == Some(s));
    Some((
        Found {
            path: ask.path.clone(),
            pidl: ask.pidl.clone(),
            stamp,
            value,
        },
        true,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(tag: &str) -> std::path::PathBuf {
        let d =
            std::env::temp_dir().join(format!("rexplorer-own-cols-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn hex_of(v: &Value) -> String {
        match v {
            Value::Digest(d) => hash::hex(d),
            Value::Unreadable(k) => format!("{k:?}"),
        }
    }

    #[test]
    fn keys_are_past_every_shell_column_and_within_16_bits() {
        assert_eq!(Own::of(Own::Sha256.index()), Some(Own::Sha256));
        assert_eq!((Own::Tags.index(), Own::Note.index()), (0xF001, 0xF002));
        assert!(Own::ALL.iter().all(|o| is_own(o.index())
            && o.index() > 1000
            && 1 + (o.index() as usize) < 0x10001
            && Own::of(o.index()) == Some(*o)));
        assert_eq!(Own::Compare.index(), 0xF003);
        assert!(
            !is_own(0) && !is_own(999) && !is_own(0x10000) && is_own(0xF004),
            "a newer build's own column is still own"
        );
        assert_eq!(Own::of(0xF004), None);
        assert_eq!(
            offered("C:\\x").iter().map(|c| c.index).collect::<Vec<_>>(),
            [BASE, BASE + 1, BASE + 2]
        );
        assert!(
            offered("::{20D04FE0-3AEA-1069-A2D8-08002B30309D}").is_empty()
                && offered("ftp://h/").is_empty()
        );
        assert_eq!(offered("\\\\server\\share").len(), 3);
    }

    #[test]
    fn no_shell_folder_answers_an_own_columns_key() {
        // What an older build does with the key it reads in folders.txt: asks the folder, gets nothing, leaves it out.
        let _com = rexplorer_core::com::ComInit::sta();
        let d = temp("shell");
        std::fs::write(d.join("a.txt"), "x").unwrap();
        let zip = d.join("z.zip");
        // The smallest valid zip: an empty end-of-central-directory record.
        std::fs::write(
            &zip,
            [0x50, 0x4b, 5, 6, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
        )
        .unwrap();
        for f in [
            d.display().to_string(),
            zip.display().to_string(),
            "::{20D04FE0-3AEA-1069-A2D8-08002B30309D}".to_string(),
        ] {
            let folder = rexplorer_core::folder::ShellFolder::parse(&f).unwrap();
            assert!(
                folder.columns_at(&[Own::Sha256.index(), LAST]).is_empty(),
                "{f}"
            );
            assert!(folder.all_columns().iter().all(|c| !is_own(c.index)), "{f}");
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_value_shows_for_its_pidl_and_is_asked_once_for_a_row_near_the_screen() {
        let mut h = Hashes::idle(0, Arc::default(), Arc::default());
        assert_eq!(h.show("C:\\A.txt", b"p1", false), None);
        assert!(
            h.queue.0.lock().unwrap().is_empty(),
            "a row far from the screen asks nothing"
        );
        assert_eq!(h.show("C:\\A.txt", b"p1", true), None);
        assert_eq!(h.show("C:\\A.txt", b"p1", true), None);
        assert_eq!(
            h.queue.0.lock().unwrap().len(),
            1,
            "asked once until answered"
        );
        let v = Value::Digest([7; 32]);
        h.answered(Found {
            path: "C:\\A.txt".into(),
            pidl: b"p1".to_vec(),
            stamp: Some((1, 2)),
            value: v.clone(),
        });
        assert_eq!(h.show("C:\\A.txt", b"p1", true), Some(v.clone()));
        assert_eq!(h.fresh("C:\\A.txt", b"p1"), Some(v.clone()));
        assert_eq!(
            h.fresh("C:\\a.txt", b"p1"),
            None,
            "case-sensitive directories can hold both names"
        );
        // Reloaded with another PIDL (size or time changed, or not): the old value shows while it is checked.
        h.queue.0.lock().unwrap().clear();
        assert_eq!(h.show("C:\\A.txt", b"p2", true), Some(v.clone()));
        assert_eq!(h.fresh("C:\\A.txt", b"p2"), None);
        let asks = std::mem::take(&mut *h.queue.0.lock().unwrap());
        assert_eq!(
            asks[0].prev,
            Some(((1, 2), v)),
            "the check carries the size and time it was read at"
        );
        // Gone to another folder: nothing asked stays queued or asked.
        h.show("c:\\b.txt", b"q", true);
        let cancel = h.cancel.clone();
        h.cancel_all();
        assert!(
            cancel.load(Ordering::SeqCst)
                && h.queue.0.lock().unwrap().is_empty()
                && h.asked.is_empty()
        );
        assert!(
            !h.cancel.load(Ordering::SeqCst),
            "new work is not cancelled"
        );
    }

    #[test]
    fn a_value_is_reused_while_size_and_time_hold_and_read_again_when_they_change() {
        let d = temp("stamp");
        let p = d.join("f.bin").to_string_lossy().to_lowercase();
        std::fs::write(&p, "abc").unwrap();
        let ask = |prev| Ask {
            path: p.clone(),
            pidl: Vec::new(),
            prev,
            cancel: Arc::default(),
        };
        let (first, read) = compute(&ask(None)).unwrap();
        assert!(read);
        assert_eq!(
            hex_of(&first.value),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let was = first.stamp.unwrap();
        // Same size and time: the value known, no read (a wrong one here, to show it was not read).
        let wrong = Value::Digest([0; 32]);
        let (same, read) = compute(&ask(Some((was, wrong.clone())))).unwrap();
        assert_eq!((same.value, read), (wrong.clone(), false));
        // Another size: read again.
        std::fs::write(&p, "abcd").unwrap();
        let (changed, read) = compute(&ask(Some((was, wrong.clone())))).unwrap();
        assert!(read);
        assert_eq!(
            hex_of(&changed.value),
            "88d4266fd4e6338d13b845fcf289579d209c897823b9217da3e161936f031589"
        );
        // Same size, a later last write: read again.
        std::fs::write(&p, "abce").unwrap();
        let f = std::fs::OpenOptions::new().write(true).open(&p).unwrap();
        f.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(5))
            .unwrap();
        drop(f);
        let (later, read) =
            compute(&ask(Some((changed.stamp.unwrap(), changed.value.clone())))).unwrap();
        assert!(read && later.value != changed.value);
        // A cancelled read gives nothing; a file gone is unreadable.
        let stop = Ask {
            cancel: Arc::new(AtomicBool::new(true)),
            ..ask(None)
        };
        assert!(compute(&stop).is_none());
        std::fs::remove_dir_all(&d).unwrap();
        let (gone, _) = compute(&ask(None)).unwrap();
        assert_eq!(gone.value, Value::Unreadable(io::ErrorKind::NotFound));
    }

    #[test]
    fn copy_text_is_the_digest_alone_or_one_line_per_file() {
        assert_eq!(copy_text(&[("a".into(), [0xab; 32])]), "ab".repeat(32));
        assert_eq!(
            copy_text(&[("a".into(), [1; 32]), ("b c".into(), [2; 32])]),
            format!("{}  a\r\n{}  b c\r\n", "01".repeat(32), "02".repeat(32))
        );
        assert_eq!(copy_text(&[]), "");
    }
}

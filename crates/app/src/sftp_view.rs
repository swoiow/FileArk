//! A remote folder over SFTP (`sftp://user@host:port/path`) as a listing of rexplorer's own, as archives are: rows from
//! `core::sftp`, sorted here, opened, previewed and copied out through temporary copies, and changed on the server by
//! paste, rename, delete and new folder. Every network step runs on a worker; the window thread never waits on one.
//! Also the askpass mode: ssh.exe starts this exe to ask for a password or about a host key it does not know.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};

use rexplorer_core::archive::Password;
use rexplorer_core::i18n::{tr, trf};
use rexplorer_core::sftp::{self, Address, Entry, Progress, Session};
use windows::Win32::Foundation::E_FAIL;
use windows::Win32::UI::Shell::{
    CLSID_ProgressDialog,
    IProgressDialog,
    PROGDLG_AUTOTIME,
    PROGDLG_NORMAL,
};

use super::*;
use crate::nav::{Crumb, Loaded, Target, source};
use crate::source::{Source, WM_WORKER_ERROR, WORKER_ERROR};

/// One server's session, shared by every tab that shows it; ssh ends when the last of them goes.
pub(crate) type Conn = Arc<Mutex<Session>>;

/// One remote folder, rows cached and sorted.
pub(crate) struct SftpView {
    /// Its path is always set (the home folder resolved).
    pub addr: Address,
    pub rows: Vec<Entry>,
    pub icons: Vec<i32>,
    pub conn: Conn,
    /// Names left out because Windows cannot use them.
    pub hidden: usize,
    /// Sorted column (0 name, 1 date, 2 type, 3 size) and whether descending.
    pub sort: (usize, bool),
}

/// The window an askpass prompt sits over: the one that last started a load.
pub(crate) static OWNER: AtomicIsize = AtomicIsize::new(0);
/// Each server's session, and its abort flag (set without the session's lock, which a request in flight holds).
static SERVERS: Mutex<Vec<Server>> = Mutex::new(Vec::new());
type Server = (String, Weak<Mutex<Session>>, Arc<AtomicBool>);
/// One login per server at a time: two tabs opening the same server ask once; other servers log in meanwhile.
static LOGINS: Logins = Logins {
    busy: Mutex::new(Vec::new()),
    done: std::sync::Condvar::new(),
};
/// The window closed: transfers stop at their next chunk, and no login starts.
static CLOSING: AtomicBool = AtomicBool::new(false);
/// SFTP jobs still running.
static RUNNING: AtomicUsize = AtomicUsize::new(0);

fn lock(c: &Conn) -> std::sync::MutexGuard<'_, Session> {
    c.lock().unwrap_or_else(|e| e.into_inner())
}

/// The servers a login is under way for.
struct Logins {
    busy: Mutex<Vec<String>>,
    done: std::sync::Condvar,
}

/// The turn to log in to one server; the next one waiting for it goes when this ends.
struct Turn<'a> {
    logins: &'a Logins,
    key: String,
}

impl Logins {
    /// Waits while another worker logs in to `key`; None when `stop` gives up first.
    fn enter(&self, key: &str, stop: &dyn Fn() -> bool) -> Option<Turn<'_>> {
        let mut busy = self.busy.lock().unwrap_or_else(|e| e.into_inner());
        while busy.iter().any(|k| k == key) {
            if stop() {
                return None;
            }
            busy = self
                .done
                .wait_timeout(busy, std::time::Duration::from_millis(200))
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
        busy.push(key.to_string());
        Some(Turn {
            logins: self,
            key: key.to_string(),
        })
    }
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        self.logins
            .busy
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|k| *k != self.key);
        self.logins.done.notify_all();
    }
}

/// The live session for server `key`. A session busy with a request (its lock held) is alive: a dead one fails that
/// request, and the next load logs in again.
fn live(key: &str) -> Option<Conn> {
    let found = SERVERS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .find(|(k, ..)| *k == key)
        .and_then(|(_, w, _)| w.upgrade())?;
    let dead = match found.try_lock() {
        Ok(s) => s.is_dead(),
        Err(std::sync::TryLockError::Poisoned(p)) => p.into_inner().is_dead(),
        Err(std::sync::TryLockError::WouldBlock) => false,
    };
    (!dead).then_some(found)
}

/// After the window closed, before the process ends: running transfers stop at their next chunk (a remote `.part` is
/// removed as on Cancel); what is still running after 3 s, a request the server does not answer, is ended with its
/// session, and ssh with everything it started. No rexplorer or ssh.exe outlives the window by more than that.
pub(crate) fn shutdown() {
    CLOSING.store(true, Ordering::SeqCst);
    let until = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while RUNNING.load(Ordering::SeqCst) > 0 && std::time::Instant::now() < until {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    for (_, w, abort) in SERVERS.lock().unwrap_or_else(|e| e.into_inner()).iter() {
        abort.store(true, Ordering::SeqCst);
        // An idle session (no request to see the flag) ends here; a busy one ends through the flag.
        if let Some(c) = w.upgrade()
            && let Ok(mut s) = c.try_lock()
        {
            s.end();
        }
    }
    // What this run fetched goes with it (a file another program still holds open stays).
    if let Some(Ok(dir)) = FETCHED.get() {
        drop(HELD.lock().unwrap_or_else(|e| e.into_inner()).take());
        let _ = std::fs::remove_dir_all(dir);
    }
}

static FETCHED: std::sync::OnceLock<std::result::Result<PathBuf, String>> =
    std::sync::OnceLock::new();
/// `FETCHED`'s folder, open without delete sharing for the whole run: nobody can rename it away or remove it, so the
/// name keeps meaning the folder `private_dir` made.
static HELD: Mutex<Option<std::fs::File>> = Mutex::new(None);

/// This run's folder for what is fetched from a server to open, show or copy: made fresh under a name nobody can make
/// first, for this user alone (`item::private_dir`) even where accounts share %TEMP%. Removed by `shutdown`; one a
/// killed rexplorer left, by `install::cleanup_old`.
fn fetch_root() -> std::io::Result<PathBuf> {
    use std::hash::BuildHasher;
    FETCHED
        .get_or_init(|| {
            let nonce = std::collections::hash_map::RandomState::new().build_hasher().finish();
            let dir = std::env::temp_dir().join(format!(
                "rexplorer-sftp-{}-{nonce:016x}",
                std::process::id()
            ));
            use std::os::windows::fs::OpenOptionsExt;
            rexplorer_core::item::private_dir(&dir).map_err(|e| e.message())?;
            // FILE_SHARE_READ | FILE_SHARE_WRITE, FILE_FLAG_BACKUP_SEMANTICS (a folder).
            let held = std::fs::File::options()
                .read(true)
                .share_mode(1 | 2)
                .custom_flags(0x0200_0000)
                .open(&dir);
            *HELD.lock().unwrap_or_else(|e| e.into_inner()) =
                Some(held.map_err(|e| e.to_string())?);
            Ok(dir)
        })
        .clone()
        .map_err(std::io::Error::other)
}

fn err(e: impl std::fmt::Display) -> Error {
    Error::new(E_FAIL, e.to_string())
}

impl SftpView {
    pub fn dir(&self) -> &str {
        self.addr.path.as_deref().unwrap_or("/")
    }

    pub fn url(&self) -> String {
        self.addr.to_url()
    }

    pub fn title(&self) -> String {
        match self.dir().rsplit('/').next() {
            Some(n) if !n.is_empty() => n.to_string(),
            _ => self.addr.host.clone(),
        }
    }

    pub fn parent(&self) -> Option<Target> {
        sftp::parent(self.dir()).map(|p| Target::Name(self.addr.at(&p).to_url()))
    }

    fn remote(&self, e: &Entry) -> String {
        sftp::join(self.dir(), &e.name)
    }

    /// 0 Name, 1 Date modified, 2 Type, 3 Size.
    pub fn detail(e: &Entry, column: usize) -> String {
        match column {
            0 => e.name.clone(),
            1 => e.mtime.map(format_time).unwrap_or_default(),
            2 if e.dir => tr("col.file_folder").into(),
            2 => match Path::new(&e.name).extension() {
                Some(x) => trf(
                    "col.file_kind",
                    &[("ext", &x.to_string_lossy().to_uppercase())],
                ),
                None => tr("col.file").into(),
            },
            3 if !e.dir => crate::archive_view::format_size(e.size),
            _ => String::new(),
        }
    }

    /// Folders first, then by `col`, names breaking ties.
    pub fn sort(&mut self, col: usize, desc: bool) {
        self.sort = (col, desc);
        sort_rows(&mut self.rows, col, desc);
        self.icons = vec![ICON_UNKNOWN; self.rows.len()];
    }
}

fn sort_rows(rows: &mut [Entry], col: usize, desc: bool) {
    rows.sort_by(|a, b| {
        let by = match col {
            1 => a.mtime.cmp(&b.mtime),
            2 => SftpView::detail(a, 2)
                .to_lowercase()
                .cmp(&SftpView::detail(b, 2).to_lowercase()),
            3 => a.size.cmp(&b.size),
            _ => std::cmp::Ordering::Equal,
        };
        let by = by.then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        b.dir.cmp(&a.dir).then(if desc { by.reverse() } else { by })
    });
}

/// Seconds since 1970 (UTC) as local "YYYY-MM-DD HH:MM", as archives show their dates.
fn format_time(secs: u32) -> String {
    use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
    let t = (secs as u64 + 11_644_473_600) * 10_000_000;
    let ft = FILETIME {
        dwLowDateTime: t as u32,
        dwHighDateTime: (t >> 32) as u32,
    };
    let (mut utc, mut l) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    if unsafe {
        FileTimeToSystemTime(&ft, &mut utc).is_err()
            || SystemTimeToTzSpecificLocalTime(None, &utc, &mut l).is_err()
    } {
        return String::new();
    }
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        l.wYear, l.wMonth, l.wDay, l.wHour, l.wMinute
    )
}

// ---- the session and the listing (worker side) --------------------------------------------------------------------

/// The live session for `addr`'s server, else a new one (ssh asks for what it needs meanwhile).
fn conn(addr: &Address, stop: &dyn Fn() -> bool) -> std::io::Result<Conn> {
    let key = addr.server();
    let stop = || stop() || CLOSING.load(Ordering::SeqCst);
    let cancelled =
        || std::io::Error::new(std::io::ErrorKind::Interrupted, tr("err.sftp_cancelled"));
    let _turn = LOGINS.enter(&key, &stop).ok_or_else(cancelled)?;
    // Another worker may have logged in while this one waited.
    if let Some(c) = live(&key) {
        return Ok(c);
    }
    if stop() {
        return Err(cancelled());
    }
    // The address names no password, ever: this line is safe in the log.
    crash::log(&format!("sftp: connect {key}"));
    let exe = std::env::current_exe()?;
    let s = sftp::connect(
        addr,
        &sftp::known_hosts(&settings::dir()),
        &exe,
        OWNER.load(Ordering::Relaxed),
        &stop,
    )
    .inspect_err(|e| crash::log(&format!("sftp: {key} failed ({:?})", e.kind())))?;
    let abort = s.abort_flag();
    let c = Arc::new(Mutex::new(s));
    let mut all = SERVERS.lock().unwrap_or_else(|e| e.into_inner());
    // The dead session a tab still holds goes too: else it is found first, and every load logs in again.
    all.retain(|(k, w, _)| *k != key && w.strong_count() > 0);
    all.push((key, Arc::downgrade(&c), abort.clone()));
    // Closed while this login went on: `shutdown` did not see this session.
    if CLOSING.load(Ordering::SeqCst) {
        abort.store(true, Ordering::SeqCst);
    }
    Ok(c)
}

fn address(name: &str) -> Result<Address> {
    Address::parse(name).map_err(|e| {
        err(tr(if e == sftp::AddressError::Password {
            "err.sftp_address_password"
        } else {
            "err.sftp_address"
        }))
    })
}

/// Worker side of a load: connects (or reuses the session), lists the folder, builds the crumbs (the server, then
/// each folder). `stop` ends a login nobody waits for any more.
pub(crate) fn load(name: &str, stop: &dyn Fn() -> bool) -> Result<Loaded> {
    let mut addr = address(name)?;
    let conn = conn(&addr, stop).map_err(err)?;
    let dir = match addr.path.clone() {
        Some(p) => p,
        None => lock(&conn).realpath(".").map_err(err)?,
    };
    addr.path = Some(dir.clone());
    let l = sftp::list(&conn, &dir, stop).map_err(err)?;
    if l.truncated {
        return Err(err(tr("err.sftp_truncated")));
    }
    let mut rows = l.entries;
    // A link to a folder opens as one: its target is asked once here. A recursive copy or delete never follows it.
    for e in rows.iter_mut().filter(|e| e.link).take(1000) {
        if stop() {
            return Err(err(tr("err.sftp_cancelled")));
        }
        if lock(&conn).stat(&sftp::join(&dir, &e.name)).is_ok_and(|a| a.is_dir()) {
            e.dir = true;
        }
    }
    let root = addr.at("/");
    let host = if addr.user.is_empty() {
        addr.host.clone()
    } else {
        format!("{}@{}", addr.user, addr.host)
    };
    let mut crumbs = vec![Crumb {
        name: host,
        parsing: root.to_url(),
        pidl: None,
    }];
    let mut path = String::new();
    for step in dir.split('/').filter(|s| !s.is_empty()) {
        path = format!("{path}/{step}");
        crumbs.push(Crumb {
            name: step.to_string(),
            parsing: addr.at(&path).to_url(),
            pidl: None,
        });
    }
    let mut v = SftpView {
        addr,
        rows,
        icons: Vec::new(),
        conn,
        hidden: l.hidden,
        sort: (0, false),
    };
    v.sort(0, false);
    Ok(Loaded {
        source: Source::Sftp(v),
        crumbs,
        icon: crate::source::type_icon("x", true),
        unsorted: false,
        parked: false,
    })
}

// ---- jobs: network work off the window thread ---------------------------------------------------------------------

/// Runs `f` on a worker counted with the archive jobs (the window waits for them before the process ends). An error
/// is shown over the window; `changed`, a folder's address, is listed again in the tabs that show it when the job is
/// done, whatever happened (in dual pane the focus may have moved to the other pane meanwhile).
fn job(
    hwnd: HWND,
    changed: Option<String>,
    f: impl FnOnce() -> std::io::Result<()> + Send + 'static,
) {
    struct Running;
    impl Drop for Running {
        fn drop(&mut self) {
            RUNNING.fetch_sub(1, Ordering::SeqCst);
            crate::source::JOBS.fetch_sub(1, Ordering::SeqCst);
        }
    }
    crate::source::JOBS.fetch_add(1, Ordering::SeqCst);
    RUNNING.fetch_add(1, Ordering::SeqCst);
    let hwnd = hwnd.0 as isize;
    std::thread::spawn(move || {
        let _running = Running;
        let _com = ComInit::sta();
        let r = f();
        if let Some(url) = changed {
            let _ = CHANGED.post(hwnd, WM_SFTP_CHANGED, url);
        }
        if let Err(e) = r.filter_err() {
            // The window closed: a box with no owner would keep rexplorer running after it. Said in the log instead.
            if CLOSING.load(Ordering::SeqCst) {
                return crash::log(&format!("sftp: after the window closed: {e}"));
            }
            if let Err(text) = WORKER_ERROR.post(hwnd, WM_WORKER_ERROR, e.to_string()) {
                unsafe { message(HWND::default(), &text) };
            }
        }
    });
}

trait Quiet {
    /// The error, unless it is the user's own Cancel.
    fn filter_err(self) -> std::result::Result<(), std::io::Error>;
}

impl Quiet for std::io::Result<()> {
    fn filter_err(self) -> std::result::Result<(), std::io::Error> {
        match self {
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => Ok(()),
            r => r,
        }
    }
}

/// The shell's progress window, run by this worker: Cancel there stops the transfer between chunks. It opens only
/// once a transfer has taken a second, and stays at least a second: stopped just after it started, the shell's
/// window can stay on screen (seen with a paste of 1.5 MB).
struct Bar {
    d: IProgressDialog,
    owner: isize,
    title: String,
    born: std::time::Instant,
    shown: std::cell::Cell<Option<std::time::Instant>>,
    cancel: AtomicBool,
}

impl Bar {
    fn new(owner: isize, title: &str) -> Option<Bar> {
        use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
        let d: IProgressDialog =
            unsafe { CoCreateInstance(&CLSID_ProgressDialog, None, CLSCTX_INPROC_SERVER) }.ok()?;
        let now = std::time::Instant::now();
        Some(Bar {
            d,
            owner,
            title: title.to_string(),
            born: now,
            shown: Default::default(),
            cancel: AtomicBool::new(false),
        })
    }

    fn line(&self, text: &str) {
        let _ = unsafe { self.d.SetLine(1, &HSTRING::from(text), false, None) };
    }

    fn set(&self, done: u64, total: u64) {
        unsafe {
            if self.shown.get().is_none()
                && self.born.elapsed() >= std::time::Duration::from_secs(1)
            {
                let _ = self.d.SetTitle(&HSTRING::from(self.title.as_str()));
                let started = self.d.StartProgressDialog(
                    Some(HWND(self.owner as *mut c_void)),
                    None,
                    PROGDLG_NORMAL | PROGDLG_AUTOTIME,
                    None,
                );
                self.shown.set(started.is_ok().then(std::time::Instant::now));
            }
            let _ = self.d.SetProgress64(done, total.max(done).max(1));
            if (self.shown.get().is_some() && self.d.HasUserCancelled().as_bool())
                || CLOSING.load(Ordering::SeqCst)
            {
                self.cancel.store(true, Ordering::Relaxed);
            }
        }
    }
}

impl Drop for Bar {
    fn drop(&mut self) {
        if let Some(at) = self.shown.get() {
            std::thread::sleep(std::time::Duration::from_secs(1).saturating_sub(at.elapsed()));
            let _ = unsafe { self.d.StopProgressDialog() };
        }
    }
}

/// What stops a transfer: its progress window's Cancel, else (no window) the main window closing.
fn cancel_of(bar: Option<&Bar>) -> &AtomicBool {
    bar.map_or(&CLOSING, |b| &b.cancel)
}

/// Downloads file `remote` as `dest_dir\<name>` through a `.part` file, so a cut-short copy never has the real name.
fn fetch(
    c: &Conn,
    remote: &str,
    e: &Entry,
    dest_dir: &Path,
    max: u64,
    bar: Option<&Bar>,
) -> std::io::Result<PathBuf> {
    static PART: AtomicU64 = AtomicU64::new(0);
    std::fs::create_dir_all(dest_dir)?;
    let target = dest_dir.join(&e.name);
    let part = dest_dir.join(format!(
        ".part-{}-{}",
        std::process::id(),
        PART.fetch_add(1, Ordering::Relaxed)
    ));
    if let Some(b) = bar {
        b.line(&e.name);
    }
    let cancel = cancel_of(bar);
    let progress = |n| {
        if let Some(b) = bar {
            b.set(n, e.size);
        }
    };
    let mut f = std::fs::File::create_new(&part)?;
    let r = (|| {
        sftp::download(
            c,
            remote,
            &mut f,
            max,
            &Progress {
                cancel,
                progress: &progress,
            },
        )?;
        drop(f);
        let _ = std::fs::remove_file(&target);
        std::fs::rename(&part, &target)?;
        sftp::mark_from_internet(&target);
        Ok(target)
    })();
    if r.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    r
}

/// A folder of its own per server, folder, name, size and time: a changed file is fetched again.
fn cache_dir(root: &Path, v: &SftpView, e: &Entry) -> PathBuf {
    let mut h = DefaultHasher::new();
    (v.addr.server(), v.dir(), &e.name, e.size, e.mtime).hash(&mut h);
    root.join(format!("sftp-{:016x}", h.finish()))
}

unsafe fn picked(app: *mut App) -> Vec<Entry> {
    let rows = list::selected_indices((*app).list);
    match source(app) {
        Some(Source::Sftp(v)) => rows.iter().filter_map(|&i| v.rows.get(i)).cloned().collect(),
        _ => Vec::new(),
    }
}

// ---- what the window asks (UI thread) -----------------------------------------------------------------------------

/// Enter or double-click on row `i`: a folder (or a link to one) opens in the tab; a file is fetched into the temp
/// folder and opened with its app. Edits to that copy stay local (nothing is uploaded back).
pub(crate) unsafe fn open(app: *mut App, i: usize) {
    let Some(Source::Sftp(v)) = source(app) else {
        return;
    };
    let Some(e) = v.rows.get(i).cloned() else {
        return;
    };
    if e.dir {
        let to = v.addr.at(&v.remote(&e)).to_url();
        return nav::go(app, Target::Name(to), nav::History::Push);
    }
    let (c, remote, owner) = (v.conn.clone(), v.remote(&e), (*app).hwnd.0 as isize);
    // Its own folder, apart from the preview pane's copies: a copy the pane shows is never replaced under it.
    let dir = fetch_root().map(|root| cache_dir(&root.join("open"), v, &e));
    let title = trf("dlg.sftp_copying_from", &[("host", &v.addr.host)]);
    job((*app).hwnd, None, move || {
        let bar = Bar::new(owner, &title);
        let path = fetch(&c, &remote, &e, &dir?, u64::MAX, bar.as_ref())?;
        drop(bar);
        instance::open_default_app(&path).map_err(std::io::Error::other)
    });
}

/// The preview pane's subject for row `i`: a picture or text within `MEMBER_MAX`, once fetched (on a worker, which
/// asks for the preview again when done). Thumbnails are never fetched.
pub(crate) unsafe fn preview(
    app: *mut App,
    v: &SftpView,
    i: usize,
) -> Option<crate::preview_pane::Subject> {
    let e = v.rows.get(i)?;
    let ext = Path::new(&e.name).extension().and_then(|x| x.to_str()).unwrap_or("");
    let showable = rexplorer_core::preview::is_image(ext)
        || rexplorer_core::preview::kind(ext) == rexplorer_core::preview::Kind::Text;
    if e.dir || !showable || e.size > crate::archive_view::MEMBER_MAX {
        return None;
    }
    let dir = cache_dir(&fetch_root().ok()?, v, e);
    let path = dir.join(&e.name);
    if !path.is_file() {
        if first_fetch(&dir) {
            let (c, remote, e, hwnd) = (
                v.conn.clone(),
                v.remote(e),
                e.clone(),
                (*app).hwnd.0 as isize,
            );
            // Quiet: a row merely selected does not open a message box when its preview cannot be fetched.
            job((*app).hwnd, None, move || {
                if fetch(&c, &remote, &e, &dir, crate::archive_view::MEMBER_MAX, None).is_ok() {
                    let _ = PostMessageW(
                        Some(HWND(hwnd as *mut c_void)),
                        WM_TIMER,
                        WPARAM(TIMER_PREVIEW),
                        LPARAM(0),
                    );
                }
                Ok(())
            });
        }
        return None;
    }
    Some(crate::preview_pane::Subject {
        abs_pidl: crate::archive_view::path_pidl(&path)?,
        path: Some(path),
        name: e.name.clone(),
        is_folder: false,
        size: Some(e.size),
        type_text: SftpView::detail(e, 2),
    })
}

/// Whether the preview of the entry cached in `dir` (one per server, folder, name, size and time) is fetched now: once
/// per process. A file whose size differs from what the listing said is shown as fetched, never fetched again and again.
fn first_fetch(dir: &Path) -> bool {
    static TRIED: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
    let mut tried = TRIED.lock().unwrap_or_else(|e| e.into_inner());
    let new = !tried.iter().any(|d| d == dir);
    if new {
        tried.push(dir.to_path_buf());
    }
    new
}

/// The listing's own context menu (right-click, Shift+F10, the Menu key): only what an SFTP folder can do. On rows:
/// Open (one), Copy, Rename (one), Delete; on the background: Paste (files on the clipboard), New folder. Then Copy
/// address and Refresh. Each entry runs the command its key runs.
pub(crate) unsafe fn menu(app: *mut App, on_item: bool, pt: POINT) {
    use crate::ui::{Entry as Item, hinted};
    let rows = if on_item {
        list::selected_indices((*app).list)
    } else {
        Vec::new()
    };
    let mut items = Vec::new();
    if let [_] = rows[..] {
        items.push(Item::new(CMD_ENTER as usize, tr("tb.action_open"), 0xE8E5));
        items.push(Item::new(
            CMD_COPY as usize,
            &hinted("tb.copy", "Ctrl+C"),
            0xE8C8,
        ));
        items.push(Item::new(
            CMD_RENAME as usize,
            &hinted("tb.rename", "F2"),
            0xE8AC,
        ));
    } else if !rows.is_empty() {
        items.push(Item::new(
            CMD_COPY as usize,
            &hinted("tb.copy", "Ctrl+C"),
            0xE8C8,
        ));
    }
    if !rows.is_empty() {
        items.push(Item::new(
            CMD_DELETE as usize,
            &hinted("tb.delete", "Del"),
            0xE74D,
        ));
    } else {
        if crate::commands::clipboard_has_files() {
            items.push(Item::new(
                CMD_PASTE as usize,
                &hinted("menu.list.paste", "Ctrl+V"),
                0xE77F,
            ));
        }
        items.push(Item::new(
            CMD_NEW_FOLDER as usize,
            &hinted("dlg.sftp_new_folder", "Ctrl+Shift+N"),
            0xE8F4,
        ));
    }
    items.push(Item::sep());
    items.push(Item::new(
        CMD_COPY_ADDRESS as usize,
        tr("menu.crumb.copy"),
        0xE8C8,
    ));
    items.push(Item::new(
        CMD_REFRESH as usize,
        &hinted("menu.list.refresh", "F5"),
        0xE72C,
    ));
    match crate::ui::pick_entries(app, &items, pt.x, pt.y) {
        // The row the menu was for, not whichever has the focus.
        Some(id) if id == CMD_ENTER as usize => {
            if let [i] = rows[..] {
                open(app, i);
            }
        }
        Some(id) => on_command(app, id as u16),
        None => {}
    }
}

/// Copy, Delete and Paste on an SFTP listing. Cut is refused: nothing moves across places from here.
pub(crate) unsafe fn verb(app: *mut App, verb: &str) {
    match verb {
        "copy" => copy_out(app),
        "delete" => delete(app),
        "paste" => paste(app),
        _ => {
            let _ = MessageBeep(MB_OK);
        }
    }
}

/// Copy: the selection is fetched into this process's temp folder, then its files go on the clipboard.
unsafe fn copy_out(app: *mut App) {
    let Some(Source::Sftp(v)) = source(app) else {
        return;
    };
    let picks = picked(app);
    if picks.is_empty() {
        return;
    }
    static COPY: AtomicU64 = AtomicU64::new(0);
    let root = fetch_root().map(|root| {
        root.join(format!(
            "sftp-copy-{}",
            COPY.fetch_add(1, Ordering::Relaxed)
        ))
    });
    let (c, dir, owner) = (v.conn.clone(), v.dir().to_string(), (*app).hwnd.0 as isize);
    let title = trf("dlg.sftp_copying_from", &[("host", &v.addr.host)]);
    job((*app).hwnd, None, move || {
        let root = root?;
        let bar = Bar::new(owner, &title);
        let mut paths = Vec::new();
        let mut left_out = 0;
        let mut seen = std::collections::HashSet::new();
        for e in &picks {
            if e.link || !seen.insert(e.name.to_lowercase()) {
                left_out += 1;
                continue;
            }
            let remote = sftp::join(&dir, &e.name);
            if e.dir {
                let (cancel, b) = (cancel_of(bar.as_ref()), bar.as_ref());
                let progress = |n| {
                    if let Some(b) = b {
                        b.set(n, 0);
                    }
                };
                sftp::download_tree(
                    &c,
                    &remote,
                    &root.join(&e.name),
                    &Progress {
                        cancel,
                        progress: &progress,
                    },
                    0,
                    &mut left_out,
                )?;
                paths.push(root.join(&e.name).display().to_string());
            } else {
                paths.push(
                    fetch(&c, &remote, e, &root, u64::MAX, bar.as_ref())?.display().to_string(),
                );
            }
        }
        drop(bar);
        let _ = COPIED.post(owner, WM_SFTP_COPIED, paths);
        if left_out > 0 {
            return Err(std::io::Error::other(trf(
                "err.sftp_left_out",
                &[("count", &left_out)],
            )));
        }
        Ok(())
    });
}

/// Copy's fetched files, for the window to put on the clipboard. The clipboard is set on the window's thread, as every
/// other Copy sets it: set with OLE on the worker, which then ended, a later Copy crashed in ole32 (live check).
pub(crate) const WM_SFTP_COPIED: u32 = WM_APP + 32;
pub(crate) static COPIED: crate::mailbox::Mailbox<Vec<String>> = crate::mailbox::Mailbox::new();

/// A job changed a folder on a server: its address, for the window to list it again where it is shown (`mark_changed`).
pub(crate) const WM_SFTP_CHANGED: u32 = WM_APP + 33;
pub(crate) static CHANGED: crate::mailbox::Mailbox<String> = crate::mailbox::Mailbox::new();

/// WM_SFTP_CHANGED: marks every tab showing folder `url` as changed; whether a pane shows one now (the caller arms the
/// change timer, which reloads the focused pane's tab and, lent, the other pane's). A tab in neither pane reloads when
/// it is shown again.
pub(crate) unsafe fn mark_changed(app: *mut App, url: &str) -> bool {
    let other = crate::dual::other_tab(app);
    let active = (*app).active;
    let mut shown = false;
    for (t, tab) in (*app).tabs.iter_mut().enumerate() {
        if matches!(&tab.source, Some(Source::Sftp(v)) if v.url() == url) {
            tab.dirty = true;
            shown |= t == active || Some(t) == other;
        }
    }
    shown
}

/// WM_SFTP_COPIED: the files go on the clipboard, rendered at once (they stay in this process's temp folder).
pub(crate) unsafe fn on_copied(hwnd: HWND, paths: Vec<String>) {
    use windows::Win32::Foundation::CLIPBRD_E_CANT_OPEN;
    use windows::Win32::System::Ole::{OleFlushClipboard, OleSetClipboard};
    let Ok(d) = rexplorer_core::dragdrop::data_object_of_paths(&paths)
        .map_err(|e| message(hwnd, &e.message()))
    else {
        return;
    };
    // Another program (a clipboard history, a manager) can hold the clipboard for a moment: tried 10 times 30 ms apart.
    let mut r = OleSetClipboard(&d).and_then(|_| OleFlushClipboard());
    for _ in 0..9 {
        match &r {
            Err(e) if e.code() == CLIPBRD_E_CANT_OPEN => {
                std::thread::sleep(std::time::Duration::from_millis(30));
                r = OleSetClipboard(&d).and_then(|_| OleFlushClipboard());
            }
            _ => break,
        }
    }
    if let Err(e) = r {
        message(hwnd, &e.message());
    }
}

/// Paste: the clipboard's files and folders are uploaded into this folder. A name already there asks Replace (Yes),
/// Skip (No) or stop (Cancel). Each file goes up as `.<name>.part-<pid>` and gets its name once whole.
unsafe fn paste(app: *mut App) {
    let Some(Source::Sftp(v)) = source(app) else {
        return;
    };
    // Taken before any question: a message box pumps messages, and a refresh landing then replaces the listing.
    let names: Vec<String> = v.rows.iter().map(|e| e.name.clone()).collect();
    let (c, dir, owner) = (v.conn.clone(), v.dir().to_string(), (*app).hwnd.0 as isize);
    let title = trf("dlg.sftp_copying_to", &[("host", &v.addr.host)]);
    let url = v.url();
    let mut plan = Vec::new();
    let Some(paths) = rexplorer_core::dragdrop::clipboard_paths_for_paste() else {
        return message((*app).hwnd, tr("err.clipboard_busy"));
    };
    // Items with no file behind them (a phone, an FTP listing): offered by the menu, nothing to upload.
    if paths.is_empty() && crate::commands::clipboard_has_files() {
        return message((*app).hwnd, tr("err.sftp_paste_virtual"));
    }
    for p in paths {
        let path = PathBuf::from(&p);
        let Some(name) = path.file_name().map(|n| n.to_string_lossy().into_owned()) else {
            continue;
        };
        let replace = names.contains(&name);
        if replace {
            let t = HSTRING::from(trf("dlg.sftp_replace", &[("name", &name)]));
            match MessageBoxW(
                Some((*app).hwnd),
                PCWSTR(t.as_ptr()),
                w!("rexplorer"),
                MB_YESNOCANCEL | MB_ICONQUESTION | rtl::message_box(),
            ) {
                IDYES => {}
                IDNO => continue,
                _ => return,
            }
        }
        plan.push((path, name, replace));
    }
    if plan.is_empty() {
        return;
    }
    job((*app).hwnd, Some(url), move || {
        let bar = Bar::new(owner, &title);
        let mut left_out = 0;
        for (local, name, replace) in plan {
            if let Some(b) = &bar {
                b.line(&name);
            }
            put(
                &c,
                &local,
                &dir,
                &name,
                replace,
                bar.as_ref(),
                0,
                &mut left_out,
            )?;
        }
        if left_out > 0 {
            return Err(std::io::Error::other(trf(
                "err.sftp_left_out",
                &[("count", &left_out)],
            )));
        }
        Ok(())
    });
}

/// Uploads `local` (a file, or a folder and what is in it) as `dir/name`. Links and junctions are not followed.
/// `left_out` counts them: the rest still goes up, and the count is reported at the end.
#[allow(clippy::too_many_arguments)]
fn put(
    c: &Conn,
    local: &Path,
    dir: &str,
    name: &str,
    replace: bool,
    bar: Option<&Bar>,
    depth: usize,
    left_out: &mut usize,
) -> std::io::Result<()> {
    let remote = sftp::join(dir, name);
    let meta = std::fs::symlink_metadata(local)?;
    if depth > sftp::MAX_DEPTH {
        return Err(std::io::Error::other(tr("err.sftp_too_deep")));
    }
    if meta.file_type().is_symlink() {
        *left_out += 1;
        return Ok(());
    }
    if meta.is_dir() {
        if !replace {
            lock(c).mkdir(&remote)?;
        }
        for f in std::fs::read_dir(local)? {
            let f = f?;
            put(
                c,
                &f.path(),
                &remote,
                &f.file_name().to_string_lossy(),
                false,
                bar,
                depth + 1,
                left_out,
            )?;
        }
        return Ok(());
    }
    let total = meta.len();
    let progress = |n| {
        if let Some(b) = bar {
            b.set(n, total);
        }
    };
    let mut f = std::fs::File::open(local)?;
    sftp::put_file(
        c,
        &mut f,
        dir,
        name,
        replace,
        &Progress {
            cancel: cancel_of(bar),
            progress: &progress,
        },
    )
    .map(|_| ())
}

/// Delete: asked every time (a server has no Recycle Bin), then removed for good on the server.
unsafe fn delete(app: *mut App) {
    let Some(Source::Sftp(v)) = source(app) else {
        return;
    };
    let picks = picked(app);
    let what = match picks.as_slice() {
        [] => return,
        [one] => one.name.clone(),
        many => trf("dlg.sftp_items", &[("count", &many.len())]),
    };
    // Taken before the question, which pumps messages (a refresh then replaces the listing).
    let (c, dir, url) = (v.conn.clone(), v.dir().to_string(), v.url());
    let t = HSTRING::from(trf("dlg.sftp_delete_confirm", &[("name", &what)]));
    if MessageBoxW(
        Some((*app).hwnd),
        PCWSTR(t.as_ptr()),
        w!("rexplorer"),
        MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2 | rtl::message_box(),
    ) != IDYES
    {
        return;
    }
    job((*app).hwnd, Some(url), move || {
        for e in picks {
            sftp::remove_tree(
                &c,
                &sftp::join(&dir, &e.name),
                e.dir && !e.link,
                &CLOSING,
                0,
            )?;
        }
        Ok(())
    });
}

/// The end of an in-place rename of row `i` to `text`: a name Windows could not use is refused before anything is sent.
pub(crate) unsafe fn rename(app: *mut App, i: usize, text: &str) {
    let Some(Source::Sftp(v)) = source(app) else {
        return;
    };
    let Some(e) = v.rows.get(i) else { return };
    if text.is_empty() || text == e.name {
        return;
    }
    if sftp::usable_name(text.as_bytes()).is_none() {
        return message(
            (*app).hwnd,
            &trf(
                "err.sftp_bad_name",
                &[("name", &sftp::shown_text(text, 255))],
            ),
        );
    }
    // A server whose RENAME overwrites would replace that file without a question.
    if name_taken(text, i, &v.rows) {
        return message((*app).hwnd, &trf("err.sftp_name_taken", &[("name", &text)]));
    }
    let (c, from, to) = (v.conn.clone(), v.remote(e), sftp::join(v.dir(), text));
    job((*app).hwnd, Some(v.url()), move || {
        lock(&c).rename(&from, &to)
    });
}

/// New folder: made on the server under the first free "New folder (n)" name.
pub(crate) unsafe fn new_folder(app: *mut App) {
    let Some(Source::Sftp(v)) = source(app) else {
        return;
    };
    let (c, path) = (
        v.conn.clone(),
        sftp::join(v.dir(), &free_name(tr("dlg.sftp_new_folder"), &v.rows)),
    );
    job((*app).hwnd, Some(v.url()), move || lock(&c).mkdir(&path));
}

/// Whether a row other than `i` already has `name`, in any case (as Windows, which shows the folder, tells names apart).
fn name_taken(name: &str, i: usize, rows: &[Entry]) -> bool {
    rows.iter()
        .enumerate()
        .any(|(j, e)| j != i && e.name.to_lowercase() == name.to_lowercase())
}

fn free_name(base: &str, rows: &[Entry]) -> String {
    let taken = |n: &str| rows.iter().any(|e| e.name.eq_ignore_ascii_case(n));
    (1..)
        .map(|n| {
            if n == 1 {
                base.to_string()
            } else {
                format!("{base} ({n})")
            }
        })
        .find(|n| !taken(n))
        .unwrap_or_default()
}

// ---- askpass mode -------------------------------------------------------------------------------------------------

/// ssh.exe started this exe as its SSH_ASKPASS with its prompt as the only argument: ask in rexplorer's own dialog,
/// write the answer to stdout (ssh's pipe) and end. Returns the exit code: 0 answered, 1 cancelled. A typed secret
/// lives only in a buffer zeroed after use; it is never logged, saved or put on a command line.
pub(crate) fn askpass() -> i32 {
    use rexplorer_core::sftp::Prompt;
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let prompt = std::env::args_os()
        .nth(1)
        .map(|a| a.to_string_lossy().into_owned())
        .unwrap_or_default();
    let owner = std::env::var(sftp::OWNER_ENV)
        .ok()
        .and_then(|o| o.parse::<isize>().ok())
        .map(|o| HWND(o as *mut c_void));
    let owner = owner.filter(|h| unsafe { IsWindow(Some(*h)).as_bool() }).unwrap_or_default();
    let yes_no = |text: String| {
        let t = HSTRING::from(text);
        // Owned by nothing: a box owned across processes disables that window, and a killed prompt would leave it so.
        let flags = MB_YESNO
            | MB_ICONWARNING
            | MB_DEFBUTTON2
            | MB_TOPMOST
            | MB_SETFOREGROUND
            | rtl::message_box();
        let yes = unsafe { MessageBoxW(None, PCWSTR(t.as_ptr()), w!("rexplorer"), flags) } == IDYES;
        sftp::answer(if yes { b"yes".to_vec() } else { b"no".to_vec() });
        0
    };
    let mut label = "dlg.password_label";
    let note = match sftp::classify(&prompt) {
        Prompt::HostKey {
            host,
            kind,
            fingerprint,
            other_known,
        } => {
            let key = if other_known {
                "dlg.sftp_hostkey_other"
            } else {
                "dlg.sftp_hostkey"
            };
            return yes_no(trf(
                key,
                &[("host", &host), ("kind", &kind), ("fingerprint", &fingerprint)],
            ));
        }
        Prompt::Question(text) => return yes_no(trf("dlg.sftp_ssh_asks", &[("text", &text)])),
        Prompt::Password(who) => trf("dlg.sftp_password_note", &[("who", &who)]),
        Prompt::Passphrase(key) => {
            label = "dlg.sftp_passphrase_label";
            trf("dlg.sftp_passphrase_note", &[("key", &key)])
        }
        Prompt::Other(text) => trf("dlg.sftp_server_asks", &[("text", &text)]),
    };
    let s = Settings::load();
    let base = s
        .theme(settings::resolve_theme_name(
            &s.active_profile().theme,
            rexplorer_core::import_explorer::apps_use_dark(),
        ))
        .clone();
    let theme = theme::effective_theme(&base, theme::high_contrast_on(), theme::sys_color);
    let form = connect::Form {
        title: tr("dlg.sftp_password_title").into(),
        note: Some(note),
        labels: &[label],
        masked: Some(0),
        ok: tr("dlg.password_ok").into(),
    };
    match connect::form(owner, &theme, &form).and_then(|f| f.into_iter().next()) {
        Some(text) => {
            sftp::answer(Password::from_wide(text).utf8());
            0
        }
        None => 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// U11-04 through the app's own Paste path: before, a server that allows REMOVE but refuses RENAME lost both
    /// the original and the upload (REMOVE was sent for both). Now the original is never removed.
    #[test]
    fn replace_on_a_server_that_refuses_rename_keeps_the_original() {
        use std::io::{Read as _, Write as _};
        let (cr, mut sw) = std::io::pipe().unwrap();
        let (mut sr, cw) = std::io::pipe().unwrap();
        let removed = Arc::new(Mutex::new(Vec::<String>::new()));
        let log = removed.clone();
        let fr = |raw: &[u8]| {
            let mut v = (raw.len() as u32).to_be_bytes().to_vec();
            v.extend_from_slice(raw);
            v
        };
        let st = move |id: u32, code: u32| {
            let mut b = vec![101u8];
            b.extend(id.to_be_bytes());
            b.extend(code.to_be_bytes());
            b.extend(0u32.to_be_bytes());
            b.extend(0u32.to_be_bytes());
            fr(&b)
        };
        std::thread::spawn(move || {
            loop {
                let mut len = [0u8; 4];
                if sr.read_exact(&mut len).is_err() {
                    return;
                }
                let mut p = vec![0u8; u32::from_be_bytes(len) as usize];
                if sr.read_exact(&mut p).is_err() {
                    return;
                }
                let id = if p.len() >= 5 {
                    u32::from_be_bytes(p[1..5].try_into().unwrap())
                } else {
                    0
                };
                let path = || {
                    let n = u32::from_be_bytes(p[5..9].try_into().unwrap()) as usize;
                    String::from_utf8_lossy(&p[9..9 + n]).into_owned()
                };
                let out = match p[0] {
                    1 => fr(&[2, 0, 0, 0, 3]),
                    3 => {
                        let mut b = vec![102u8];
                        b.extend(id.to_be_bytes());
                        b.extend(1u32.to_be_bytes());
                        b.push(b'h');
                        fr(&b)
                    }
                    13 => {
                        log.lock().unwrap().push(path());
                        st(id, 0)
                    }
                    18 => st(id, 3), // SSH_FX_PERMISSION_DENIED
                    _ => st(id, 0),
                };
                if sw.write_all(&out).is_err() {
                    return;
                }
            }
        });
        let t = sftp::Transport {
            reader: Box::new(cr),
            writer: Box::new(cw),
            child: None,
            stderr: Default::default(),
        };
        let c: Conn = Arc::new(Mutex::new(
            Session::start(t, std::time::Duration::from_secs(5), &|| false).unwrap(),
        ));
        let local =
            std::env::temp_dir().join(format!("rexplorer-replace-{}.txt", std::process::id()));
        std::fs::write(&local, b"new").unwrap();
        let r = put(&c, &local, "/d", "report.txt", true, None, 0, &mut 0);
        let _ = std::fs::remove_file(&local);
        assert_eq!(r.unwrap_err().kind(), std::io::ErrorKind::PermissionDenied);
        assert_eq!(
            *removed.lock().unwrap(),
            [format!("/d/.report.txt.part-{}", std::process::id())],
            "only the upload is removed"
        );
    }

    /// U11-11: a server whose RENAME overwrites would replace `b.txt` without a question.
    #[test]
    fn rename_onto_another_rows_name_is_refused() {
        let rows = [entry("a.txt", false, 1, None), entry("B.txt", false, 1, None)];
        assert!(name_taken("b.TXT", 0, &rows));
        assert!(
            !name_taken("A.TXT", 0, &rows),
            "a change of case of the row itself"
        );
        assert!(!name_taken("c.txt", 0, &rows));
    }

    /// U11-06: before, a file whose size differed from the listing's was fetched again on every preview.
    #[test]
    fn a_preview_is_fetched_once() {
        let dir =
            std::env::temp_dir().join(format!("rexplorer-preview-once-{}", std::process::id()));
        assert!(first_fetch(&dir));
        assert!(
            !first_fetch(&dir),
            "the second preview of the same entry does not fetch again"
        );
        assert!(first_fetch(&dir.join("other")));
    }

    /// U11-10: a login to one server holds up only the tabs that open that server.
    #[test]
    fn a_login_waits_only_for_the_same_server() {
        let logins = Logins {
            busy: Mutex::new(Vec::new()),
            done: std::sync::Condvar::new(),
        };
        let a = logins.enter("u@a:22", &|| false).unwrap();
        let started = std::time::Instant::now();
        drop(logins.enter("u@b:22", &|| false).unwrap());
        assert!(
            started.elapsed() < std::time::Duration::from_millis(100),
            "another server does not wait"
        );
        assert!(
            logins
                .enter("u@a:22", &|| started.elapsed()
                    > std::time::Duration::from_millis(300))
                .is_none(),
            "the same server waits"
        );
        std::thread::scope(|sc| {
            sc.spawn(|| {
                std::thread::sleep(std::time::Duration::from_millis(200));
                drop(a);
            });
            assert!(
                logins.enter("u@a:22", &|| false).is_some(),
                "and goes once that login ends"
            );
        });
    }

    /// Fetched files go to one folder a run, under a name that cannot be made ahead of it, and `cleanup_old` knows
    /// that name for the run that left it.
    #[test]
    fn fetched_files_go_to_a_folder_made_for_this_run() {
        let (a, b) = (fetch_root().unwrap(), fetch_root().unwrap());
        assert_eq!(a, b);
        assert!(a.is_dir());
        let name = a.file_name().unwrap().to_string_lossy().into_owned();
        assert_eq!(
            rexplorer_core::install::run_pid(&name),
            Some(std::process::id()),
            "{name}"
        );
        assert!(
            std::fs::rename(&a, a.with_extension("away")).is_err(),
            "held for the run: it cannot be renamed away"
        );
        assert!(
            std::fs::create_dir_all(a.join("open").join("sftp-1")).is_ok(),
            "what goes inside is made as before"
        );
    }

    fn entry(name: &str, dir: bool, size: u64, mtime: Option<u32>) -> Entry {
        Entry {
            name: name.into(),
            dir,
            link: false,
            size,
            mtime,
        }
    }

    /// A read that finds nothing while files are offered (the clipboard held by another program) was a paste that
    /// did nothing; it is now read again, and said when it never works.
    #[test]
    fn a_busy_clipboard_is_read_again() {
        let tries = std::cell::Cell::new(0);
        let busy_twice = || {
            tries.set(tries.get() + 1);
            if tries.get() <= 2 {
                Vec::new()
            } else {
                vec![r"C:\a.txt".to_string()]
            }
        };
        assert_eq!(
            rexplorer_core::dragdrop::read_again(busy_twice, || true),
            Some(vec![r"C:\a.txt".to_string()])
        );
        assert_eq!(tries.get(), 3);
        assert_eq!(
            rexplorer_core::dragdrop::read_again(Vec::new, || true),
            None,
            "never readable: said, not dropped"
        );
        assert_eq!(
            rexplorer_core::dragdrop::read_again(Vec::new, || false),
            Some(Vec::new()),
            "nothing offered: nothing to do"
        );
    }

    #[test]
    fn details() {
        let f = entry("Photo.jpg", false, 1536 * 1024, Some(0));
        assert_eq!(SftpView::detail(&f, 0), "Photo.jpg");
        assert_eq!(SftpView::detail(&f, 1).len(), 16, "a local date and time");
        assert_eq!(SftpView::detail(&f, 2), "JPG file");
        assert_eq!(SftpView::detail(&f, 3), "1.5 MB");
        assert_eq!(SftpView::detail(&entry("d", true, 4096, None), 3), "");
        assert_eq!(
            SftpView::detail(&entry("d", true, 4096, None), 2),
            "File folder"
        );
    }

    #[test]
    fn folders_first_then_the_column() {
        let mut rows = vec![
            entry("b.txt", false, 9, Some(2)),
            entry("Z", true, 0, Some(1)),
            entry("a.txt", false, 10, Some(3)),
            entry("c", true, 0, Some(9)),
        ];
        let names = |rows: &[Entry]| rows.iter().map(|e| e.name.clone()).collect::<Vec<_>>();
        sort_rows(&mut rows, 0, false);
        assert_eq!(names(&rows), ["c", "Z", "a.txt", "b.txt"]);
        sort_rows(&mut rows, 3, true);
        assert_eq!(names(&rows), ["Z", "c", "a.txt", "b.txt"]);
        sort_rows(&mut rows, 1, false);
        assert_eq!(names(&rows), ["Z", "c", "b.txt", "a.txt"]);
        assert_eq!(
            free_name(
                "New folder",
                &[entry("new folder", true, 0, None), entry("New folder (2)", true, 0, None)]
            ),
            "New folder (3)"
        );
    }

    #[test]
    fn addresses_shown_never_hold_a_password() {
        let a = Address::parse("sftp://u@h:2222/home/u").unwrap();
        assert_eq!(
            sftp::parent(a.path.as_deref().unwrap()).map(|p| a.at(&p).to_url()).as_deref(),
            Some("sftp://u@h:2222/home")
        );
        assert_eq!(
            a.at(&sftp::join("/home/u", "x y")).to_url(),
            "sftp://u@h:2222/home/u/x%20y"
        );
        for typed in ["sftp://u:pw@h:2222/home", "SFTP://u:pw@h/", "sftp://u:p%40ss@[::1]:22/x"] {
            assert!(
                !crate::connect::redact(typed).contains("pw")
                    && !crate::connect::redact(typed).contains("p%40ss"),
                "{typed}"
            );
        }
        assert_eq!(
            address("sftp://u:pw@h/").err().map(|e| e.message()),
            Some(tr("err.sftp_address_password").to_string())
        );
        assert_eq!(
            address("sftp://-oProxyCommand=x/").err().map(|e| e.message()),
            Some(tr("err.sftp_address").to_string())
        );
    }
}

//! The drop-down of suggestions under the address bar and the search box, drawn by us so it follows the theme, the
//! text size and the reading order (the system's did none of those). `rexplorer_core::suggest` decides its rows and
//! what each key does. It never takes the keyboard: the box keeps the focus and the caret, and the message loop hands
//! it the box's keys before the accelerators do (`pre_translate`).

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{Sender, TryRecvError, channel};

use rexplorer_core::access;
use rexplorer_core::i18n::tr;
use rexplorer_core::suggest::{self as model, Action, Key, Origin, Row};
use windows::Win32::Foundation::COLORREF;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Accessibility::{ROLE_SYSTEM_LIST, ROLE_SYSTEM_LISTITEM};
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    PostThreadMessageW,
    STATE_SYSTEM_SELECTABLE,
    STATE_SYSTEM_SELECTED,
};

use super::*;
use crate::mailbox::Mailbox;

const SUBCLASS_ID: usize = 0x5E66;
/// The worker's rows for the address bar are waiting in `ROWS`.
const WM_ROWS: u32 = WM_APP + 1;
/// Most rows in view at once.
const PAGE: usize = 10;

static ROWS: Mailbox<(u64, Vec<Row>)> = Mailbox::new();

#[derive(Default)]
pub(crate) struct Suggest {
    popup: HWND,
    /// The box the list is open under; null while it is closed.
    edit: HWND,
    list: model::List<Row>,
    /// The tab (`tab_id`) and the box text the rows were shown for: a row taken acts only while both are the same.
    tab: usize,
    text: String,
    /// Moves on each time the rows change; `served`, its value when a screen reader last read them, so a default
    /// action asked for by row number never takes a row that came in since.
    version: u64,
    served: u64,
    /// The row under the pointer: drawn as hovered, never taken by Enter or Tab.
    hot: Option<usize>,
    /// The address bar's last request to the worker: rows for an older one, or that come after the list closed, are dropped.
    asked: u64,
    worker: Option<Worker>,
    acc: Option<access::Server>,
    row_h: i32,
    /// Independent geometry and text scale captured when the list opened.
    scale: crate::layout::DpiScale,
    /// The arrows put a screen reader's focus on a row; typing hands it back to the box.
    on_row: bool,
    /// Where the pointer was when the list opened or last moved over it.
    pointer: POINT,
}

/// The thread that lists what the address bar offers. A single-threaded apartment, so it pumps while it waits (COM
/// calls into it and broadcasts sent to it wait on its messages); a wake-up post follows each request and the end.
struct Worker {
    tx: Option<Sender<(u64, String)>>,
    thread: Arc<AtomicU32>,
    #[cfg(test)]
    handle: Option<std::thread::JoinHandle<()>>,
}

impl Worker {
    /// Starts the worker; the rows it lists go to window `to` as WM_ROWS.
    fn start(to: isize) -> Worker {
        let (tx, rx) = channel::<(u64, String)>();
        let thread = Arc::new(AtomicU32::new(0));
        let tid = thread.clone();
        let _handle = std::thread::spawn(move || {
            crate::ui::background_priority();
            let _com = rexplorer_core::com::ComInit::sta();
            // The queue exists before the id is published, so the first wake-up post cannot fail.
            let mut m = MSG::default();
            let _ = unsafe { PeekMessageW(&mut m, None, 0, 0, PM_NOREMOVE) };
            #[cfg(test)]
            let _own = tests::message_window();
            tid.store(unsafe { GetCurrentThreadId() }, Ordering::SeqCst);
            loop {
                let mut job = match rx.try_recv() {
                    Ok(job) => job,
                    Err(TryRecvError::Disconnected) => break,
                    Err(TryRecvError::Empty) => {
                        if unsafe { GetMessageW(&mut m, None, 0, 0) }.0 <= 0 {
                            break;
                        }
                        unsafe { DispatchMessageW(&m) };
                        continue;
                    }
                };
                // Only the latest text counts: what was typed while a slow folder was being listed is skipped.
                while let Ok(newer) = rx.try_recv() {
                    job = newer;
                }
                if ROWS.post(to, WM_ROWS, (job.0, model::address(&job.1))).is_err() {
                    break;
                }
            }
        });
        Worker {
            tx: Some(tx),
            thread,
            #[cfg(test)]
            handle: Some(_handle),
        }
    }

    fn send(&self, job: (u64, String)) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(job);
        }
        self.wake();
    }

    fn wake(&self) {
        let tid = self.thread.load(Ordering::SeqCst);
        if tid != 0 {
            let _ = unsafe { PostThreadMessageW(tid, WM_NULL, WPARAM(0), LPARAM(0)) };
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        // The worker sees the channel closed once it wakes; not joined, as it may be listing a slow drive.
        self.tx = None;
        self.wake();
    }
}

/// A mouse move to screen point `at` (None: unknown) over row `row`. Windows sends a move when the list opens under a
/// resting pointer: only a real move marks the row under it as hot, and never as the keys' highlight, which alone
/// Enter and Tab take. True when the hot row changed.
fn hover(s: &mut Suggest, at: Option<POINT>, row: Option<usize>) -> bool {
    let moved = at.is_some_and(|p| std::mem::replace(&mut s.pointer, p) != p);
    if !moved || row == s.hot {
        return false;
    }
    s.hot = row;
    true
}

/// The popup is going: its screen reader object, its worker and the rows still queued for it go too.
fn teardown(s: &mut Suggest, popup: HWND) {
    s.acc = None;
    s.worker = None;
    ROWS.forget(popup);
    (s.popup, s.edit) = (HWND::default(), HWND::default());
}

/// A suggestion holding a password (`connect::redact` changes it) is never offered, read out or kept.
pub(crate) fn may_offer(text: &str) -> bool {
    crate::connect::redact(text) == text
}

/// The active tab, by its own load counter: unlike its place in the strip, no move of another tab changes it.
unsafe fn tab_id(app: *mut App) -> usize {
    Arc::as_ptr(&cur(app).latest) as usize
}

fn sc(px: i32, dpi: u32) -> i32 {
    px * dpi as i32 / 96
}

/// Puts the list on `edit`. Attached after the box's other subclasses, it sees every change the user makes to the
/// text, whichever of them handled the key.
pub(crate) unsafe fn attach(app: *mut App, edit: HWND) {
    let _ = SetWindowSubclass(edit, Some(subclass), SUBCLASS_ID, app as usize);
}

fn key_of(vk: VIRTUAL_KEY) -> Option<Key> {
    Some(match vk {
        VK_UP => Key::Up,
        VK_DOWN => Key::Down,
        VK_PRIOR => Key::PageUp,
        VK_NEXT => Key::PageDown,
        VK_RETURN => Key::Enter,
        VK_TAB => Key::Tab,
        VK_ESCAPE => Key::Escape,
        _ => return None,
    })
}

/// The message loop's first look at a key or a wheel turn for the address bar or the search box, before the
/// accelerators (which take Enter, Escape and Tab there): true when the list used it up.
pub(crate) unsafe fn pre_translate(app: *mut App, msg: &MSG) -> bool {
    let edit = msg.hwnd;
    if edit.is_invalid() || (edit != (*app).addr && edit != (*app).search) {
        return false;
    }
    let open = (*app).suggest.edit == edit;
    if msg.message == WM_MOUSEWHEEL && open {
        scroll(app, -((msg.wParam.0 >> 16) as i16 as i32) * 3 / 120);
        return true;
    }
    // With Ctrl, Alt or Shift the key is a shortcut or a selection, never the list's (Ctrl+Enter opens a tab).
    let plain = ![VK_CONTROL, VK_MENU, VK_SHIFT].iter().any(|k| GetKeyState(k.0 as i32) < 0);
    let Some(key) =
        key_of(VIRTUAL_KEY(msg.wParam.0 as u16)).filter(|_| msg.message == WM_KEYDOWN && plain)
    else {
        return false;
    };
    let empty = GetWindowTextLengthW(edit) == 0;
    match (*app).suggest.list.key(key, open, empty) {
        Action::Pass => false,
        Action::Open => {
            offer(app, edit, "");
            true
        }
        Action::Moved => {
            moved(app);
            true
        }
        Action::Close => {
            close(app);
            true
        }
        Action::Take(Some(row)) => {
            take(app, row);
            true
        }
        // Nothing highlighted: the key goes on and the box's own Enter reads the text typed.
        Action::Take(None) => {
            close(app);
            false
        }
        Action::Complete(row) => {
            put(edit, &row.text);
            close(app);
            true
        }
    }
}

/// Sets the box text, caret at the end. No list opens for it: only the user's own edits open one.
unsafe fn put(edit: HWND, t: &str) {
    let _ = SetWindowTextW(edit, &HSTRING::from(t));
    let n = GetWindowTextLengthW(edit).max(0) as usize;
    SendMessageW(edit, EM_SETSEL, Some(WPARAM(n)), Some(LPARAM(n as isize)));
}

/// What the box offers for `text`: the past searches at once (none with "Show recently used files" off), the address
/// bar's from the worker.
unsafe fn offer(app: *mut App, edit: HWND, text: &str) {
    if edit == (*app).search {
        let past = (*app).searches.items().iter().map(|t| Row {
            text: t.clone(),
            origin: Origin::Search,
        });
        let rows = if (*app).profile.show_recent {
            model::matching(&past.collect::<Vec<_>>(), text)
        } else {
            Vec::new()
        };
        show(app, edit, rows, false);
        return;
    }
    // Until the worker answers, the rows shown narrow as typed.
    if (*app).suggest.edit == edit {
        let rows = model::matching((*app).suggest.list.rows(), text);
        show(app, edit, rows, false);
    }
    ask(app, text);
}

/// Has the worker list what the address bar offers for `text`: a slow drive never holds up typing.
unsafe fn ask(app: *mut App, text: &str) {
    let Some(popup) = popup(app) else { return };
    let s = &mut (*app).suggest;
    s.asked += 1;
    s.worker
        .get_or_insert_with(|| Worker::start(popup.0 as isize))
        .send((s.asked, text.to_string()));
}

/// The popup, made the first time a list opens.
unsafe fn popup(app: *mut App) -> Option<HWND> {
    if !(*app).suggest.popup.is_invalid() {
        return Some((*app).suggest.popup);
    }
    static REGISTER: std::sync::Once = std::sync::Once::new();
    let hinst: HINSTANCE = GetModuleHandleW(None).ok()?.into();
    REGISTER.call_once(|| {
        let wc = WNDCLASSW {
            hInstance: hinst,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpfnWndProc: Some(wndproc),
            lpszClassName: w!("RexSuggest"),
            ..Default::default()
        };
        RegisterClassW(&wc);
    });
    let ex = WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | crate::rtl::layout();
    let h = CreateWindowExW(
        ex,
        w!("RexSuggest"),
        PCWSTR::null(),
        WS_POPUP,
        0,
        0,
        0,
        0,
        Some((*app).hwnd),
        None,
        Some(hinst),
        Some(app as *const c_void),
    )
    .ok()?;
    (*app).suggest.popup = h;
    Some(h)
}

/// A line of the UI font, and room above and below it.
unsafe fn row_height(popup: HWND, font: HFONT, dpi: u32) -> i32 {
    let dc = GetDC(Some(popup));
    let old = SelectObject(dc, font.into());
    let mut tm = TEXTMETRICW::default();
    let _ = GetTextMetricsW(dc, &mut tm);
    SelectObject(dc, old);
    ReleaseDC(Some(popup), dc);
    tm.tmHeight + 2 * sc(5, dpi)
}

/// Opens the list with `rows` under `edit` (above it where the work area has more room there), or closes it when
/// there are none or the box no longer has the keyboard. `keep`: the same text's rows filled in, so a highlighted row
/// stays highlighted; after typing nothing is.
unsafe fn show(app: *mut App, edit: HWND, mut rows: Vec<Row>, keep: bool) {
    rows.retain(|r| may_offer(&r.text));
    let Some(popup) = popup(app).filter(|_| !rows.is_empty() && GetFocus() == edit) else {
        return close(app);
    };
    let mut er = RECT::default();
    let _ = GetWindowRect(edit, &mut er);
    let scale = theme::window_scale(GetDpiForWindow((*app).hwnd));
    let dpi = scale.text_dpi();
    let row_h = row_height(popup, (*app).font, scale.raw()).max(1);
    let work = crate::fit::work_area(&er);
    let fits = |room: i32| ((room - 2) / row_h).max(0) as usize;
    let (want, below, above) = (
        rows.len().min(PAGE),
        fits(work.bottom - er.bottom),
        fits(er.top - work.top),
    );
    let down = below >= want || below >= above;
    let n = want.min(if down { below } else { above }).max(1);
    let h = n as i32 * row_h + 2;
    let w = (er.right - er.left).max(sc(240, dpi)).min(work.right - work.left);
    // Right to left the list lines up with the box's right edge.
    let x = if crate::rtl::layout().0 != 0 {
        er.right - w
    } else {
        er.left
    }
    .clamp(work.left, work.right - w);
    let y = if down { er.bottom } else { er.top - h };
    let tab = tab_id(app);
    let text = window_text(edit);
    let s = &mut (*app).suggest;
    (s.row_h, s.scale, s.edit, s.tab, s.text, s.hot) = (row_h, scale, edit, tab, text, None);
    s.version += 1;
    // A list that opens under a resting pointer highlights nothing until it moves.
    let _ = GetCursorPos(&mut s.pointer);
    if keep {
        s.list.refill(rows, n)
    } else {
        s.list.set(rows, n)
    }
    let _ = SetWindowPos(
        popup,
        Some(HWND_TOP),
        x,
        y,
        w,
        h,
        SWP_NOACTIVATE | SWP_SHOWWINDOW,
    );
    let _ = InvalidateRect(Some(popup), None, false);
    access::event(EVENT_OBJECT_REORDER, popup, None);
}

/// Closes the list, if open. A screen reader's focus on a row goes back to the box.
pub(crate) unsafe fn close(app: *mut App) {
    // Rows the worker is still listing are for a list that is gone.
    (*app).suggest.asked += 1;
    let edit = std::mem::take(&mut (*app).suggest.edit);
    if edit.is_invalid() {
        return;
    }
    (*app).suggest.list.set(Vec::new(), 1);
    (*app).suggest.hot = None;
    let _ = ShowWindow((*app).suggest.popup, SW_HIDE);
    if std::mem::take(&mut (*app).suggest.on_row) {
        access::event(EVENT_OBJECT_FOCUS, edit, None);
    }
}

/// The highlight moved: the row reached takes the focus a screen reader follows, while the keyboard stays in the box.
unsafe fn moved(app: *mut App) {
    let popup = (*app).suggest.popup;
    let _ = InvalidateRect(Some(popup), None, false);
    if let Some(i) = (*app).suggest.list.selected() {
        (*app).suggest.on_row = true;
        access::event(EVENT_OBJECT_FOCUS, popup, Some(i));
        access::event(EVENT_OBJECT_SELECTION, popup, Some(i));
    }
}

unsafe fn scroll(app: *mut App, rows: i32) {
    (*app).suggest.list.scroll(rows);
    let _ = InvalidateRect(Some((*app).suggest.popup), None, false);
}

/// The user changed the box text.
unsafe fn typed(app: *mut App, edit: HWND) {
    if std::mem::take(&mut (*app).suggest.on_row) {
        access::event(EVENT_OBJECT_FOCUS, edit, None);
    }
    let text = window_text(edit);
    if text.is_empty() {
        close(app)
    } else {
        offer(app, edit, &text)
    }
}

/// Row `i` taken with the mouse or a screen reader's default action.
unsafe fn take_row(app: *mut App, i: usize) {
    if let Some(row) = (*app).suggest.list.rows().get(i).cloned() {
        take(app, row);
    }
}

/// Acts on `row` of the open list (Enter on it, a click, a screen reader's default action) at once, never as a key
/// replayed later: a folder's own name opens as that path, a typed address or a past search as if typed. Nothing
/// happens when the box lost the keyboard, or the tab or the box text changed, since the rows were shown.
unsafe fn take(app: *mut App, row: Row) {
    let s = &(*app).suggest;
    let edit = s.edit;
    let same = !edit.is_invalid()
        && GetFocus() == edit
        && s.tab == tab_id(app)
        && window_text(edit) == s.text;
    close(app);
    if !same {
        return;
    }
    put(edit, &row.text);
    if edit == (*app).search {
        source::search_enter(app, &row.text);
    } else {
        crate::enter_address(app, &row.text, row.origin == Origin::Path);
    }
}

unsafe extern "system" fn subclass(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    data: usize,
) -> LRESULT {
    let app = data as *mut App;
    match msg {
        WM_KILLFOCUS if (*app).suggest.edit == hwnd => close(app),
        // The user's own edits: typing, deleting, pasting, cutting, undoing. A program's WM_SETTEXT opens nothing.
        WM_CHAR | WM_KEYDOWN | WM_PASTE | WM_CUT | WM_CLEAR | WM_UNDO | EM_UNDO => {
            let before = window_text(hwnd);
            let r = DefSubclassProc(hwnd, msg, wparam, lparam);
            if GetFocus() == hwnd && window_text(hwnd) != before {
                typed(app, hwnd);
            }
            return r;
        }
        WM_NCDESTROY => {
            let _ = RemoveWindowSubclass(hwnd, Some(subclass), SUBCLASS_ID);
        }
        _ => {}
    }
    DefSubclassProc(hwnd, msg, wparam, lparam)
}

/// Row `k` of those in view, in client coordinates (inside the one-pixel edge).
fn row_rect(k: usize, cw: i32, row_h: i32) -> RECT {
    let top = 1 + k as i32 * row_h;
    RECT {
        left: 1,
        top,
        right: cw - 1,
        bottom: top + row_h,
    }
}

/// The row under the mouse position packed in `lparam`, if any.
unsafe fn row_at(app: *mut App, lparam: LPARAM) -> Option<usize> {
    let y = (lparam.0 >> 16) as i16 as i32 - 1;
    let s = &(*app).suggest;
    let i = s.list.visible().start + (y / s.row_h.max(1)) as usize;
    (y >= 0 && s.list.visible().contains(&i)).then_some(i)
}

unsafe fn acc_tree(app: *mut App, hwnd: HWND, t: &mut access::Tree) {
    (*app).suggest.served = (*app).suggest.version;
    let s = &(*app).suggest;
    let mut rc = RECT::default();
    let _ = GetClientRect(hwnd, &mut rc);
    t.name = tr("tb.suggestions").into();
    t.role = ROLE_SYSTEM_LIST;
    t.focusable = true;
    t.focus = s.list.selected();
    let shown = s.list.visible();
    // Every row, so a reader says "3 of 40"; those scrolled out of view are off screen.
    for (i, row) in s.list.rows().iter().enumerate() {
        let (rect, off) = match shown.contains(&i) {
            true => (row_rect(i - shown.start, rc.right, s.row_h), 0),
            false => (
                RECT::default(),
                windows::Win32::UI::Controls::STATE_SYSTEM_OFFSCREEN.0,
            ),
        };
        let selected = if s.list.selected() == Some(i) {
            STATE_SYSTEM_SELECTED
        } else {
            0
        };
        t.items.push(access::Item {
            name: row.text.clone(),
            role: ROLE_SYSTEM_LISTITEM,
            state: STATE_SYSTEM_SELECTABLE | selected | off,
            rect,
            action: tr("tb.action_open"),
            ..Default::default()
        });
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_NCCREATE {
        let cs = &*(lparam.0 as *const CREATESTRUCTW);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let app = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;
    if app.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    match msg {
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_ERASEBKGND => return LRESULT(1),
        WM_PAINT => {
            paint(app, hwnd);
            return LRESULT(0);
        }
        WM_MOUSEMOVE => {
            let mut at = POINT::default();
            let at = GetCursorPos(&mut at).is_ok().then_some(at);
            if hover(&mut (*app).suggest, at, row_at(app, lparam)) {
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                let _ = TrackMouseEvent(&mut tme);
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            return LRESULT(0);
        }
        WM_MOUSELEAVE => {
            if (*app).suggest.hot.take().is_some() {
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            return LRESULT(0);
        }
        WM_DESTROY => teardown(&mut (*app).suggest, hwnd),
        WM_LBUTTONDOWN => {
            if let Some(i) = row_at(app, lparam) {
                take_row(app, i);
            }
            return LRESULT(0);
        }
        WM_MOUSEWHEEL => {
            scroll(app, -((wparam.0 >> 16) as i16 as i32) * 3 / 120);
            return LRESULT(0);
        }
        WM_ROWS => {
            let addr = (*app).addr;
            if let Some((n, rows)) = ROWS.take(hwnd)
                && n == (*app).suggest.asked
            {
                show(app, addr, rows, true);
            }
            return LRESULT(0);
        }
        WM_GETOBJECT if access::is_client(lparam) => {
            return (*app)
                .suggest
                .acc
                .get_or_insert_with(|| access::Server::new(hwnd))
                .answer(wparam);
        }
        access::WM_ACC_ITEMS if access::own_send(hwnd, msg, lparam) => {
            acc_tree(app, hwnd, &mut *(lparam.0 as *mut access::Tree));
            return LRESULT(1);
        }
        access::WM_ACC_INVOKE => {
            if (*app).suggest.served == (*app).suggest.version {
                take_row(app, wparam.0);
            }
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe fn fill(dc: HDC, r: &RECT, color: u32) {
    let b = CreateSolidBrush(COLORREF(color));
    FillRect(dc, r, b);
    let _ = DeleteObject(b.into());
}

unsafe fn paint(app: *mut App, hwnd: HWND) {
    let mut ps = PAINTSTRUCT::default();
    let hdc = BeginPaint(hwnd, &mut ps);
    let mut rc = RECT::default();
    let _ = GetClientRect(hwnd, &mut rc);
    let (cw, ch) = (rc.right, rc.bottom);
    let mem = CreateCompatibleDC(Some(hdc));
    let bmp = CreateCompatibleBitmap(hdc, cw, ch);
    let old_bmp = SelectObject(mem, bmp.into());
    crate::rtl::match_dc(mem, hdc);
    let (t, s) = (&(*app).theme, &(*app).suggest);
    let old_font = SelectObject(mem, (*app).font.into());
    SetBkMode(mem, TRANSPARENT);
    fill(mem, &rc, t.surface);
    let shown = s.list.visible();
    let pad = sc(8, s.scale.raw());
    for i in shown.clone() {
        let row = row_rect(i - shown.start, cw, s.row_h);
        let selected = s.list.selected() == Some(i);
        let inner = RECT {
            left: row.left + 2,
            right: row.right - 2,
            ..row
        };
        if selected {
            theme::fill_round(mem, &inner, t.selection, theme::pill_radius(s.scale.raw()));
        } else if s.hot == Some(i) {
            if t.contrast.is_none() {
                theme::fill_round(
                    mem,
                    &inner,
                    theme::blend(t.surface, t.text, 0.08),
                    theme::pill_radius(s.scale.raw()),
                );
            }
            theme::hot_outline(
                mem,
                &inner,
                t,
                theme::pill_radius(s.scale.raw()),
                s.scale.raw(),
            );
        }
        SetTextColor(
            mem,
            COLORREF(if selected {
                theme::on_selection(t, t.text)
            } else {
                t.text
            }),
        );
        let mut r = RECT {
            left: pad,
            right: cw - pad,
            ..row
        };
        theme::draw_text(
            mem,
            &s.list.rows()[i].text,
            &mut r,
            DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_PATH_ELLIPSIS,
        );
    }
    let all = s.list.rows().len() as i32;
    if all > shown.len() as i32 {
        // Where the rows in view sit among them all.
        let (top, bottom) = (
            1 + (ch - 2) * shown.start as i32 / all,
            1 + (ch - 2) * shown.end as i32 / all,
        );
        fill(
            mem,
            &RECT {
                left: cw - 1 - sc(3, s.scale.raw()),
                top,
                right: cw - 1,
                bottom,
            },
            t.secondary_text,
        );
    }
    // The edge: in a contrast theme the popup and the window share a color, so it takes the text's.
    let b = CreateSolidBrush(COLORREF(if t.contrast.is_some() {
        t.text
    } else {
        t.border
    }));
    FrameRect(mem, &rc, b);
    let _ = DeleteObject(b.into());
    let _ = BitBlt(hdc, 0, 0, cw, ch, Some(mem), 0, 0, SRCCOPY);
    SelectObject(mem, old_font);
    SelectObject(mem, old_bmp);
    let _ = DeleteObject(bmp.into());
    let _ = DeleteDC(mem);
    let _ = EndPaint(hwnd, &ps);
}

#[cfg(test)]
pub(crate) mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    /// A message-only window of the calling thread, titled with its id: the worker of a test build has one.
    pub(super) fn message_window() -> HWND {
        let title = HSTRING::from(format!("rexplorer-suggest-pump-{}", unsafe {
            GetCurrentThreadId()
        }));
        unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                &title,
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                None,
                None,
            )
        }
        .unwrap()
    }

    fn window() -> HWND {
        unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                PCWSTR::null(),
                WS_OVERLAPPEDWINDOW,
                0,
                0,
                80,
                60,
                None,
                None,
                None,
                None,
            )
        }
        .unwrap()
    }

    /// Waits up to 5 s for the worker's rows for `to`.
    fn rows_for(to: HWND) -> Option<(u64, Vec<Row>)> {
        let end = Instant::now() + Duration::from_secs(5);
        while Instant::now() < end {
            if let Some(r) = ROWS.take(to) {
                return Some(r);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        None
    }

    #[test]
    fn the_worker_pumps_while_it_waits_and_ends_with_the_popup() {
        // A message sent to a window of the worker's thread is answered while no request is queued: blocked in a
        // plain channel read, the send would time out.
        let _com = rexplorer_core::com::ComInit::sta();
        let popup = window();
        let mut w = Worker::start(popup.0 as isize);
        w.send((1, r"C:\Win".into()));
        let (n, rows) = rows_for(popup).expect("rows for the first request");
        assert!(n == 1 && rows.iter().any(|r| r.text.eq_ignore_ascii_case(r"C:\Windows") && r.origin == Origin::Path), "{rows:?}");
        let tid = w.thread.load(Ordering::SeqCst);
        let title = HSTRING::from(format!("rexplorer-suggest-pump-{tid}"));
        let own = unsafe { FindWindowExW(Some(HWND_MESSAGE), None, w!("STATIC"), &title) }
            .expect("the worker's own window");
        std::thread::sleep(Duration::from_millis(200));
        let mut out = 0usize;
        let answered = unsafe {
            SendMessageTimeoutW(
                own,
                WM_NULL,
                WPARAM(0),
                LPARAM(0),
                SMTO_ABORTIFHUNG,
                2000,
                Some(&mut out),
            )
        };
        assert_ne!(answered.0, 0, "the idle worker answers a sent message");
        // Torn down with rows still queued: the worker ends and the queue is empty.
        let handle = w.handle.take().unwrap();
        w.send((2, r"C:\Win".into()));
        std::thread::sleep(Duration::from_millis(300));
        let mut s = Suggest {
            worker: Some(w),
            acc: Some(access::Server::new(popup)),
            ..Default::default()
        };
        teardown(&mut s, popup);
        assert!(s.worker.is_none() && s.acc.is_none());
        assert!(
            ROWS.take(popup).is_none(),
            "nothing left queued for the popup"
        );
        let end = Instant::now() + Duration::from_secs(5);
        while !handle.is_finished() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(handle.is_finished(), "the worker ends");
        let _ = unsafe { DestroyWindow(popup) };
    }

    #[test]
    fn the_pointer_marks_a_row_that_enter_never_takes() {
        let row = |t: &str| Row {
            text: t.into(),
            origin: Origin::Path,
        };
        let mut s = Suggest::default();
        s.list.set(vec![row("ab"), row("abc")], 10);
        // Opened under the pointer at (5, 5): a move that is no move marks nothing.
        s.pointer = POINT { x: 5, y: 5 };
        assert!(!hover(&mut s, Some(POINT { x: 5, y: 5 }), Some(1)) && s.hot.is_none());
        assert!(
            !hover(&mut s, None, Some(1)) && s.hot.is_none(),
            "where the pointer is cannot be read"
        );
        assert!(hover(&mut s, Some(POINT { x: 9, y: 30 }), Some(1)) && s.hot == Some(1));
        assert_eq!(
            s.list.selected(),
            None,
            "the keys' highlight stays where it was"
        );
        assert_eq!(
            s.list.key(Key::Enter, true, false),
            Action::Take(None),
            "Enter goes on with the text typed"
        );
        assert_eq!(s.list.key(Key::Tab, true, false), Action::Pass);
    }

    #[test]
    fn a_row_holding_a_password_is_never_offered() {
        assert!(
            may_offer(r"C:\Users") && may_offer("ftp://bob@host/docs/") && may_offer("report 2024")
        );
        assert!(!may_offer("ftp://bob:s3cret@host/docs/"));
        assert!(
            may_offer("sftp://bob@host:2222/home/bob") && !may_offer("sftp://bob:s3cret@host/x")
        );
        assert!(!may_offer("find ftp://bob:s3cret@host/ here"));
    }
}

//! "Sync..." (Ctrl+F9): the plan a folder compare makes (`rexplorer_core::compare::plan`) for the direction chosen,
//! one row per step (what is copied which way, what is replaced) and per item skipped with why, then Run, which hands
//! the steps to the dual pane's job thread (`dual::run_job`): one undo entry, and Replace sends the old file to the
//! Recycle Bin first. Nothing that is only on one side is ever deleted. Made like rename_dialog.rs: one surface card,
//! real radio buttons and a check box painted as Folder options paints its own, a virtual list, pill buttons, laid
//! out at the window's DPI grown by the text size, kept inside the work area and scrolled there when it does not fit.

use std::ffi::c_void;
use std::sync::Once;
use std::sync::atomic::{AtomicIsize, Ordering};

use rexplorer_core::compare::{Direction, Plan, State as Pair, Step};
use rexplorer_core::i18n::{tr, trf};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWMWA_BORDER_COLOR,
    DWMWA_CAPTION_COLOR,
    DWMWA_USE_IMMERSIVE_DARK_MODE,
    DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Diagnostics::Debug::MessageBeep;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, GetFocus, SetFocus};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR, PWSTR, w};

use crate::folder_options::{Fonts, Kind, draw_option};
use crate::{App, theme};

const ID_DIRECTION: i32 = 520; // first to second, second to first, both ways
const ID_CONTENT: i32 = 530;
const ID_LIST: i32 = 531;
const DM_GETDEFID: u32 = 0x0400; // WM_USER
const DC_HASDEFID: isize = 0x534B;
/// The dialog's own: the compare under it changed (a result landed, or it ended), so its plan is read again.
const WM_REPLAN: u32 = 0x0400 + 2;
const STYLE: WINDOW_STYLE =
    WINDOW_STYLE(WS_POPUP.0 | WS_CAPTION.0 | WS_SYSMENU.0 | WS_THICKFRAME.0);
const DIRECTIONS: [Direction; 3] =
    [Direction::FirstToSecond, Direction::SecondToFirst, Direction::Both];
const COLUMNS: [&str; 3] = ["dlg.sync.col.action", "dlg.sync.col.name", "dlg.sync.col.details"];

/// Client size, in 96-DPI pixels, the dialog asks for, and the height under which it scrolls.
const CLIENT: (i32, i32) = (680, 520);
const MIN_H: i32 = 440;

/// The dialog open now, for `compared`.
static OPEN: AtomicIsize = AtomicIsize::new(0);

type Rc4 = (i32, i32, i32, i32); // x, y, w, h

struct Layout {
    label: Rc4,
    directions: [Rc4; 3],
    content: Rc4,
    list: Rc4,
    status: Rc4,
    ok: Rc4,
    cancel: Rc4,
}

/// Where everything goes in a client area `cw` x `ch`: one row per choice, the list takes the height left, then two
/// lines of totals over the buttons.
fn layout(cw: i32, ch: i32, dpi: i32) -> Layout {
    let s = |v: i32| v * dpi / 96;
    let (pad, row, gap, btn_w) = (s(16), s(28), s(4), s(96));
    let wide = cw - 2 * pad;
    let y = |r: i32| pad + r * (row + gap);
    let by = ch - pad - s(32);
    let status = (pad, by - gap - 2 * row, wide, 2 * row);
    Layout {
        label: (pad, y(0), wide, row),
        directions: std::array::from_fn(|i| (pad, y(1 + i as i32), wide, row)),
        content: (pad, y(4), wide, row),
        list: (
            pad,
            y(5) + gap,
            wide,
            (status.1 - gap - y(5) - gap).max(s(96)),
        ),
        status,
        ok: (cw - pad - 2 * btn_w - s(8), by, btn_w, s(32)),
        cancel: (cw - pad - btn_w, by, btn_w, s(32)),
    }
}

struct State {
    app: *mut App,
    theme: rexplorer_core::settings::Theme,
    fonts: Fonts,
    bg: HBRUSH,
    label: HWND,
    directions: Vec<HWND>,
    content: HWND,
    list: HWND,
    status: HWND,
    ok: HWND,
    cancel: HWND,
    /// Why there is no plan (the compare cannot run), shown in place of the totals.
    why: Option<&'static str>,
    /// The direction chosen on Run.
    result: Option<Direction>,
    done: bool,
    scroll: crate::fit::Scroll,
}

fn dpi_of(h: HWND) -> i32 {
    theme::text_dpi(unsafe { GetDpiForWindow(h) }) as i32
}

fn register() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| unsafe {
        let hinst = GetModuleHandleW(None).map(Into::into).unwrap_or_default();
        let wc = WNDCLASSW {
            hInstance: hinst,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hIcon: LoadIconW(Some(hinst), PCWSTR(std::ptr::without_provenance(1)))
                .unwrap_or_default(),
            lpfnWndProc: Some(wndproc),
            lpszClassName: w!("RexSync"),
            ..Default::default()
        };
        RegisterClassW(&wc); // ERROR_CLASS_ALREADY_EXISTS is harmless
    });
}

unsafe fn text_of(h: HWND) -> String {
    let mut buf = vec![0u16; GetWindowTextLengthW(h) as usize + 1];
    let n = GetWindowTextW(h, &mut buf) as usize;
    String::from_utf16_lossy(&buf[..n])
}

unsafe fn checked(h: HWND) -> bool {
    SendMessageW(h, BM_GETCHECK, None, None).0 == 1
}

unsafe fn direction(st: &State) -> Direction {
    DIRECTIONS
        .into_iter()
        .zip(&st.directions)
        .find(|(_, h)| checked(**h))
        .map_or(Direction::FirstToSecond, |(d, _)| d)
}

/// The last part of a path (`C:\` for a drive root).
fn leaf(p: &str) -> &str {
    p.trim_end_matches('\\')
        .rsplit('\\')
        .next()
        .filter(|s| !s.is_empty() && !p.ends_with(":\\"))
        .unwrap_or(p)
}

fn why_skipped(s: Pair) -> &'static str {
    tr(match s {
        Pair::NewerFirst => "dlg.sync.skip.newer_first",
        Pair::NewerSecond => "dlg.sync.skip.newer_second",
        Pair::Clash => "dlg.sync.skip.clash",
        _ => "dlg.sync.skip.different",
    })
}

/// The rows: the steps, then what is skipped, then what could not be read.
fn rows(p: &Plan) -> usize {
    p.steps.len() + p.skipped.len() + p.unread.len()
}

/// Text of cell (`row`, `col`): what is done, to which item, from where to where (or why not).
fn cell(p: &Plan, row: usize, col: i32) -> String {
    let parent = |x: &str| {
        std::path::Path::new(x)
            .parent()
            .map(|d| d.display().to_string())
            .unwrap_or_default()
    };
    if let Some(st) = p.steps.get(row) {
        let name = std::path::Path::new(st.from())
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        return match col {
            0 => tr(if matches!(st, Step::Replace { .. }) {
                "dlg.sync.replace"
            } else {
                "dlg.sync.copy"
            })
            .to_string(),
            1 => name,
            _ => trf(
                "dlg.sync.from_to",
                &[("from", &parent(st.from())), ("to", &st.into())],
            ),
        };
    }
    let row = row - p.steps.len();
    if let Some((rel, why)) = p.skipped.get(row) {
        return match col {
            0 => tr("dlg.sync.skip").to_string(),
            1 => rel.clone(),
            _ => why_skipped(*why).to_string(),
        };
    }
    match (p.unread.get(row - p.skipped.len()), col) {
        (Some(_), 0) => tr("dlg.sync.skip").to_string(),
        (Some((rel, _)), 1) => rel.clone(),
        (Some((_, err)), _) => trf("dlg.sync.skip.unread", &[("error", err)]),
        (None, _) => String::new(),
    }
}

/// The lines over the buttons: what Run does, and a warning where a replaced file cannot go to the Recycle Bin.
fn totals(p: &Plan) -> String {
    let replace = p.steps.iter().filter(|s| matches!(s, Step::Replace { .. })).count();
    let mut text = trf(
        "dlg.sync.totals",
        &[
            ("copy", &(p.steps.len() - replace).to_string()),
            ("replace", &replace.to_string()),
            ("skip", &(p.skipped.len() + p.unread.len()).to_string()),
            ("size", &crate::statusbar::format_size(p.bytes)),
        ],
    );
    if p.steps.is_empty() {
        text = tr("dlg.sync.nothing").to_string();
    }
    if p.steps
        .iter()
        .any(|s| matches!(s, Step::Replace { old, .. } if !rexplorer_core::undo::bin_takes(old)))
    {
        text.push('\n');
        text.push_str(tr("sync.no_bin"));
    }
    text
}

/// Reads the plan again from the compare shown: the list, the totals and Run follow.
unsafe fn refresh(st: &mut State) {
    let plan = crate::compare_view::plan(st.app, direction(st));
    let (n, text) = match (plan, st.why) {
        (_, Some(why)) => (0, tr(why).to_string()),
        (Some((_, p)), None) => (rows(p), totals(p)),
        (None, None) => (0, tr("compare.running").to_string()),
    };
    let can = plan.is_some_and(|(_, p)| !p.steps.is_empty()) && st.why.is_none();
    SendMessageW(
        st.list,
        LVM_SETITEMCOUNT,
        Some(WPARAM(n)),
        Some(LPARAM(LVSICF_NOSCROLL as isize)),
    );
    let _ = SetWindowTextW(st.status, &HSTRING::from(text));
    let _ = EnableWindow(st.ok, can);
    let _ = InvalidateRect(Some(st.ok), None, false);
    let _ = InvalidateRect(Some(st.list), None, false);
    SendMessageW(
        st.content,
        BM_SETCHECK,
        Some(WPARAM((*st.app).session.compare_content as usize)),
        None,
    );
    let _ = InvalidateRect(Some(st.content), None, false);
}

/// The compare under an open dialog changed: its plan is read again.
pub(crate) fn compared(_app: *mut App) {
    let h = OPEN.load(Ordering::SeqCst);
    if h != 0 {
        let _ = unsafe {
            PostMessageW(
                Some(HWND(h as *mut c_void)),
                WM_REPLAN,
                WPARAM(0),
                LPARAM(0),
            )
        };
    }
}

unsafe fn create_children(hwnd: HWND, st: &mut State, roots: Option<[String; 2]>) {
    let hinst = GetModuleHandleW(None).map(Into::into).unwrap_or_default();
    let font = st.fonts.ui;
    let mk = |class: PCWSTR, text: &str, style: u32, id: i32| {
        let h = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class,
            &HSTRING::from(text),
            WS_CHILD | WS_VISIBLE | WINDOW_STYLE(style),
            0,
            0,
            0,
            0,
            Some(hwnd),
            Some(HMENU(id as usize as *mut c_void)),
            Some(hinst),
            None,
        )
        .unwrap_or_default();
        SendMessageW(
            h,
            WM_SETFONT,
            Some(WPARAM(font.0 as usize)),
            Some(LPARAM(1)),
        );
        h
    };
    st.label = mk(
        w!("STATIC"),
        tr("dlg.sync.direction"),
        0x200, /* SS_CENTERIMAGE */
        -1,
    );
    // The folders by name in the choices, never "left" and "right" (the panes trade sides right to left).
    let [first, second] = roots.unwrap_or_default();
    let (first, second) = (
        crate::connect::redact(leaf(&first)),
        crate::connect::redact(leaf(&second)),
    );
    let labels = [
        trf(
            "dlg.sync.first_to_second",
            &[("first", &first), ("second", &second)],
        ),
        trf(
            "dlg.sync.second_to_first",
            &[("first", &first), ("second", &second)],
        ),
        tr("dlg.sync.both").to_string(),
    ];
    for (i, text) in labels.iter().enumerate() {
        let group = if i == 0 { WS_GROUP.0 | WS_TABSTOP.0 } else { 0 };
        st.directions.push(mk(
            w!("BUTTON"),
            text,
            group | BS_AUTORADIOBUTTON as u32,
            ID_DIRECTION + i as i32,
        ));
    }
    SendMessageW(st.directions[0], BM_SETCHECK, Some(WPARAM(1)), None);
    st.content = mk(
        w!("BUTTON"),
        tr("dlg.sync.content"),
        WS_TABSTOP.0 | WS_GROUP.0 | BS_AUTOCHECKBOX as u32,
        ID_CONTENT,
    );
    // A virtual list: its rows are read from the plan, so 100,000 steps cost nothing here.
    st.list = mk(
        w!("SysListView32"),
        "",
        WS_TABSTOP.0
            | WS_GROUP.0
            | WS_VSCROLL.0
            | LVS_REPORT
            | LVS_OWNERDATA
            | LVS_SINGLESEL
            | LVS_SHOWSELALWAYS
            | LVS_NOSORTHEADER,
        ID_LIST,
    );
    let t = &st.theme;
    SendMessageW(
        st.list,
        LVM_SETEXTENDEDLISTVIEWSTYLE,
        Some(WPARAM(0)),
        Some(LPARAM(
            (LVS_EX_FULLROWSELECT | LVS_EX_DOUBLEBUFFER) as isize,
        )),
    );
    // A contrast theme keeps the system's look.
    if t.contrast.is_none() {
        theme::apply_control(st.list, t);
        let header = HWND(SendMessageW(st.list, LVM_GETHEADER, None, None).0 as *mut c_void);
        let _ = SetWindowTheme(
            header,
            if t.dark {
                w!("DarkMode_ItemsView")
            } else {
                w!("ItemsView")
            },
            None,
        );
    }
    for (msg, c) in [
        (LVM_SETBKCOLOR, t.background),
        (LVM_SETTEXTBKCOLOR, t.background),
        (LVM_SETTEXTCOLOR, t.text),
    ] {
        SendMessageW(st.list, msg, Some(WPARAM(0)), Some(LPARAM(c as isize)));
    }
    let _ = rexplorer_core::access::set_name(st.list, tr("dlg.sync.list"));
    for (i, key) in COLUMNS.iter().enumerate() {
        let mut text: Vec<u16> = tr(key).encode_utf16().chain([0]).collect();
        let col = LVCOLUMNW {
            mask: LVCF_WIDTH | LVCF_TEXT,
            cx: 100,
            pszText: PWSTR(text.as_mut_ptr()),
            ..Default::default()
        };
        SendMessageW(
            st.list,
            LVM_INSERTCOLUMNW,
            Some(WPARAM(i)),
            Some(LPARAM(&col as *const _ as isize)),
        );
    }
    st.status = mk(w!("STATIC"), "", 0, -1);
    let _ = rexplorer_core::access::set_name(st.status, tr("dlg.sync.totals_name"));
    // Pills drawn on WM_DRAWITEM; Enter still means Run through DM_GETDEFID.
    st.ok = mk(
        w!("BUTTON"),
        tr("dlg.sync.run"),
        WS_TABSTOP.0 | WS_GROUP.0 | BS_OWNERDRAW as u32,
        IDOK.0,
    );
    st.cancel = mk(
        w!("BUTTON"),
        tr("conn.cancel"),
        WS_TABSTOP.0 | BS_OWNERDRAW as u32,
        IDCANCEL.0,
    );
}

fn all(st: &State) -> Vec<HWND> {
    let mut v = st.directions.clone();
    v.extend([st.label, st.content, st.list, st.status, st.ok, st.cancel]);
    v
}

/// The size the content needs at the window's DPI.
fn content(hwnd: HWND) -> (i32, i32) {
    let dpi = dpi_of(hwnd);
    (CLIENT.0 * dpi / 96, MIN_H * dpi / 96)
}

/// The layout over the client area (the content's size where that is larger), moved by the scroll position.
unsafe fn layout_of(hwnd: HWND, st: &State) -> Layout {
    let mut rc = RECT::default();
    let _ = GetClientRect(hwnd, &mut rc);
    let (cw, ch) = content(hwnd);
    let mut l = layout(cw.max(rc.right), ch.max(rc.bottom), dpi_of(hwnd));
    let by = |r: &mut Rc4| (r.0, r.1) = (r.0 - st.scroll.x, r.1 - st.scroll.y);
    [
        &mut l.label,
        &mut l.content,
        &mut l.list,
        &mut l.status,
        &mut l.ok,
        &mut l.cancel,
    ]
    .into_iter()
    .chain(&mut l.directions)
    .for_each(by);
    l
}

unsafe fn place(hwnd: HWND, st: &State) {
    let l = layout_of(hwnd, st);
    let mv = |h: HWND, r: Rc4| {
        let _ = MoveWindow(h, r.0, r.1, r.2, r.3, true);
    };
    for (h, r) in st.directions.iter().zip(l.directions) {
        mv(*h, r);
    }
    for (h, r) in [
        (st.label, l.label),
        (st.content, l.content),
        (st.list, l.list),
        (st.status, l.status),
        (st.ok, l.ok),
        (st.cancel, l.cancel),
    ] {
        mv(h, r);
    }
    // The name and the action share a third; where it goes (or why not) takes the rest.
    let w = l.list.2 - GetSystemMetrics(SM_CXVSCROLL) - 4;
    for (i, part) in [(0, 15), (1, 30), (2, 55)] {
        SendMessageW(
            st.list,
            LVM_SETCOLUMNWIDTH,
            Some(WPARAM(i)),
            Some(LPARAM((w * part / 100) as isize)),
        );
    }
}

unsafe fn on_notify(st: &mut State, lparam: LPARAM) -> Option<LRESULT> {
    let hdr = &*(lparam.0 as *const NMHDR);
    if hdr.hwndFrom == st.list {
        if hdr.code != LVN_GETDISPINFOW {
            return None;
        }
        let di = &mut *(lparam.0 as *mut NMLVDISPINFOW);
        if di.item.mask.0 & LVIF_TEXT.0 != 0 && !di.item.pszText.is_null() && di.item.cchTextMax > 0
        {
            let text = crate::compare_view::plan(st.app, direction(st))
                .map(|(_, p)| cell(p, di.item.iItem.max(0) as usize, di.item.iSubItem))
                .unwrap_or_default();
            let w: Vec<u16> =
                text.encode_utf16().take(di.item.cchTextMax as usize - 1).chain([0]).collect();
            std::ptr::copy_nonoverlapping(w.as_ptr(), di.item.pszText.0, w.len());
        }
        return Some(LRESULT(0));
    }
    // The radios and the check box are real buttons, so a screen reader hears what they are and whether they are on;
    // they are painted as Folder options paints its own.
    let kind = if hdr.hwndFrom == st.content {
        Kind::Check
    } else if st.directions.contains(&hdr.hwndFrom) {
        Kind::Radio(0)
    } else {
        return None;
    };
    if hdr.code != NM_CUSTOMDRAW {
        return None;
    }
    let cd = &*(lparam.0 as *const NMCUSTOMDRAW);
    if cd.dwDrawStage != CDDS_PREPAINT {
        return Some(LRESULT(CDRF_DODEFAULT as isize));
    }
    let b = CreateSolidBrush(COLORREF(st.theme.surface));
    FillRect(cd.hdc, &cd.rc, b);
    let _ = DeleteObject(b.into());
    let label = text_of(hdr.hwndFrom).replace('&', "");
    let (enabled, focus) = (
        cd.uItemState.0 & CDIS_DISABLED.0 == 0,
        cd.uItemState.0 & CDIS_FOCUS.0 != 0,
    );
    draw_option(
        cd.hdc,
        &cd.rc,
        kind,
        checked(hdr.hwndFrom),
        enabled,
        focus,
        &label,
        &st.theme,
        &st.fonts,
        dpi_of(hdr.hwndFrom),
        st.theme.surface,
    );
    Some(LRESULT(CDRF_SKIPDEFAULT as isize))
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_NCCREATE {
        let cs = &*(lparam.0 as *const CREATESTRUCTW);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let st = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut State;
    if st.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let st = &mut *st;
    match msg {
        WM_SIZE => {
            if !st.cancel.0.is_null() {
                st.scroll.fit(hwnd, content(hwnd));
                place(hwnd, st);
            }
            LRESULT(0)
        }
        WM_VSCROLL | WM_HSCROLL | WM_MOUSEWHEEL => {
            if st.scroll.on_message(hwnd, msg, wparam, 32 * dpi_of(hwnd) / 96) {
                place(hwnd, st);
                let _ = InvalidateRect(Some(hwnd), None, true);
            }
            LRESULT(0)
        }
        // Moved to a monitor of another scale: fonts for it, sized for it inside its work area (WM_SIZE lays out).
        WM_DPICHANGED => {
            let frame_dpi = (wparam.0 & 0xFFFF) as u32;
            let fonts = Fonts {
                ui: theme::ui_font(&st.theme, frame_dpi),
                glyphs: theme::icon_font(theme::text_dpi(frame_dpi), 16),
            };
            for h in all(st) {
                SendMessageW(
                    h,
                    WM_SETFONT,
                    Some(WPARAM(fonts.ui.0 as usize)),
                    Some(LPARAM(1)),
                );
            }
            let old = std::mem::replace(&mut st.fonts, fonts);
            let _ = DeleteObject(old.ui.into());
            let _ = DeleteObject(old.glyphs.into());
            let dpi = theme::text_dpi(frame_dpi) as i32;
            let r = crate::fit::window_rect(
                (CLIENT.0 * dpi / 96, CLIENT.1 * dpi / 96),
                STYLE,
                frame_dpi,
                &*(lparam.0 as *const RECT),
            );
            let _ = SetWindowPos(
                hwnd,
                None,
                r.left,
                r.top,
                r.right - r.left,
                r.bottom - r.top,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            let _ = InvalidateRect(Some(hwnd), None, true);
            LRESULT(0)
        }
        WM_ERASEBKGND => {
            let dc = HDC(wparam.0 as *mut c_void);
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            FillRect(dc, &rc, st.bg);
            LRESULT(1)
        }
        WM_CTLCOLORSTATIC => {
            let hdc = HDC(wparam.0 as *mut c_void);
            let from = HWND(lparam.0 as *mut c_void);
            SetTextColor(
                hdc,
                COLORREF(if from == st.status {
                    st.theme.text
                } else {
                    st.theme.secondary_text
                }),
            );
            SetBkColor(hdc, COLORREF(st.theme.surface));
            LRESULT(st.bg.0 as isize)
        }
        WM_DRAWITEM => {
            let di = &*(lparam.0 as *const DRAWITEMSTRUCT);
            crate::connect::draw_pill(
                &st.theme,
                st.fonts.ui,
                if di.CtlID as i32 == IDOK.0 {
                    tr("dlg.sync.run")
                } else {
                    tr("conn.cancel")
                },
                di,
            );
            LRESULT(1)
        }
        WM_NOTIFY => {
            on_notify(st, lparam).unwrap_or_else(|| DefWindowProcW(hwnd, msg, wparam, lparam))
        }
        WM_REPLAN => {
            refresh(st);
            LRESULT(0)
        }
        // IsDialogMessage asks this to find the Enter button; without it Enter does nothing in a plain window.
        DM_GETDEFID => LRESULT((DC_HASDEFID << 16) | IDOK.0 as isize),
        WM_COMMAND => {
            let (id, code) = (
                (wparam.0 & 0xFFFF) as i32,
                ((wparam.0 >> 16) & 0xFFFF) as u32,
            );
            if st.cancel.0.is_null() {
                return LRESULT(0);
            }
            match id {
                x if x == IDOK.0 => {
                    // Enter reaches here while Run is off too.
                    if crate::compare_view::plan(st.app, direction(st))
                        .is_some_and(|(_, p)| !p.steps.is_empty())
                        && st.why.is_none()
                    {
                        st.result = Some(direction(st));
                        st.done = true;
                    } else {
                        let _ = MessageBeep(MB_OK);
                    }
                }
                x if x == IDCANCEL.0 => st.done = true,
                ID_CONTENT if code == BN_CLICKED => {
                    // The compare runs again with the option: the plan shows once it lands (WM_REPLAN).
                    if (*st.app).session.compare_content != checked(st.content) {
                        crate::compare_view::toggle_content(st.app);
                    }
                    refresh(st);
                }
                x if (ID_DIRECTION..ID_DIRECTION + 3).contains(&x) && code == BN_CLICKED => {
                    refresh(st);
                    for h in &st.directions {
                        let _ = InvalidateRect(Some(*h), None, false);
                    }
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            st.done = true;
            LRESULT(0)
        }
        WM_NCDESTROY => {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0); // `run` owns and drops the State
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// Ctrl+F9: compares the panes' folders first when no compare is shown, then shows the plan; Run starts the sync job.
/// False (a beep) outside dual pane, while a job runs, or when the dialog is cancelled.
pub(crate) unsafe fn open(app: *mut App) -> bool {
    if crate::dual::on(app).is_none() || OPEN.load(Ordering::SeqCst) != 0 {
        return false;
    }
    if crate::dual::syncing() {
        return crate::dual::run_job(app, Vec::new(), true);
    }
    let why = if crate::compare_view::showing(app) {
        None
    } else {
        crate::compare_view::begin(app).err()
    };
    let Some(direction) = run(app, why) else {
        return true;
    };
    let Some(steps) = crate::compare_view::plan(app, direction).map(|(_, p)| p.steps.clone())
    else {
        return false;
    };
    crate::dual::run_job(app, steps, true)
}

/// Shows the dialog over the main window, `why` the reason no compare can run: the direction on Run, None on Cancel.
unsafe fn run(app: *mut App, why: Option<&'static str>) -> Option<Direction> {
    register();
    let parent = (*app).hwnd;
    let t = (*app).theme.clone();
    let frame_dpi = GetDpiForWindow(parent).max(96);
    // Its own fonts: the main window replaces (and deletes) its font on a text size change while this is open.
    let ui = theme::ui_font(&t, frame_dpi);
    let ui = if ui.is_invalid() {
        HFONT(GetStockObject(DEFAULT_GUI_FONT).0)
    } else {
        ui
    };
    let roots = crate::compare_view::roots(app);
    let mut st = Box::new(State {
        app,
        theme: t.clone(),
        fonts: Fonts {
            ui,
            glyphs: theme::icon_font(theme::text_dpi(frame_dpi), 16),
        },
        bg: CreateSolidBrush(COLORREF(t.surface)),
        label: HWND::default(),
        directions: Vec::new(),
        content: HWND::default(),
        list: HWND::default(),
        status: HWND::default(),
        ok: HWND::default(),
        cancel: HWND::default(),
        why,
        result: None,
        done: false,
        scroll: Default::default(),
    });
    let dpi = theme::text_dpi(frame_dpi) as i32;
    let mut pr = RECT::default();
    if GetWindowRect(parent, &mut pr).is_err() {
        pr = RECT {
            left: 0,
            top: 0,
            right: GetSystemMetrics(SM_CXSCREEN),
            bottom: GetSystemMetrics(SM_CYSCREEN),
        };
    }
    // Over the parent, inside its monitor's work area; the frame itself follows the display scale only.
    let wr = crate::fit::window_rect(
        (CLIENT.0 * dpi / 96, CLIENT.1 * dpi / 96),
        STYLE,
        frame_dpi,
        &pr,
    );
    let hinst = GetModuleHandleW(None).map(Into::into).unwrap_or_default();
    let created = CreateWindowExW(
        crate::rtl::layout(),
        w!("RexSync"),
        &HSTRING::from(tr("dlg.sync.title")),
        STYLE,
        wr.left,
        wr.top,
        wr.right - wr.left,
        wr.bottom - wr.top,
        Some(parent),
        None,
        Some(hinst),
        Some(&mut *st as *mut State as *const c_void),
    );
    let result = match created {
        Ok(hwnd) => {
            // A contrast theme keeps the system's caption and frame.
            if t.contrast.is_none() {
                theme::apply_control(hwnd, &t); // its scroll bars, when it has them
                let dark = t.dark as i32;
                let _ = DwmSetWindowAttribute(
                    hwnd,
                    DWMWA_USE_IMMERSIVE_DARK_MODE,
                    &dark as *const i32 as *const c_void,
                    4,
                );
                // The title bar and frame merge into the card.
                for attr in [DWMWA_CAPTION_COLOR, DWMWA_BORDER_COLOR] {
                    let _ = DwmSetWindowAttribute(
                        hwnd,
                        attr,
                        &t.surface as *const u32 as *const c_void,
                        4,
                    );
                }
            }
            create_children(hwnd, &mut st, roots);
            refresh(&mut st);
            OPEN.store(hwnd.0 as isize, Ordering::SeqCst);
            // The WM_SIZE of creation came before the controls: the scroll range and the first layout are set here.
            st.scroll.fit(hwnd, content(hwnd));
            place(hwnd, &st);
            let _ = EnableWindow(parent, false);
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetFocus(Some(st.directions[0]));
            let mut msg = MSG::default();
            #[allow(clippy::while_immutable_condition)]
            // st.done is set by the window procedure during GetMessageW
            while !st.done {
                if !GetMessageW(&mut msg, None, 0, 0).as_bool() {
                    PostQuitMessage(msg.wParam.0 as i32); // re-post WM_QUIT for the outer loop
                    break;
                }
                if !IsDialogMessageW(hwnd, &msg).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                // Tab can move the focus to a control scrolled out of view.
                if msg.message == WM_KEYDOWN && st.scroll.reveal(hwnd, GetFocus()) {
                    place(hwnd, &st);
                    let _ = InvalidateRect(Some(hwnd), None, true);
                }
            }
            OPEN.store(0, Ordering::SeqCst);
            let _ = EnableWindow(parent, true); // before destroy, so activation returns to the parent
            let _ = DestroyWindow(hwnd);
            st.result.take()
        }
        Err(_) => None,
    };
    let _ = DeleteObject(st.bg.into());
    let _ = DeleteObject(st.fonts.ui.into());
    let _ = DeleteObject(st.fonts.glyphs.into());
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_keeps_the_rows_apart_at_any_scale() {
        for dpi in [96, 144, 216] {
            let l = layout(CLIENT.0 * dpi / 96, CLIENT.1 * dpi / 96, dpi);
            let bottom = |r: Rc4| r.1 + r.3;
            assert!(
                l.directions[0].1 >= bottom(l.label)
                    && l.content.1 >= bottom(l.directions[2])
                    && l.list.1 >= bottom(l.content),
                "{dpi}"
            );
            assert!(
                l.status.1 >= bottom(l.list)
                    && l.ok.1 >= bottom(l.status)
                    && l.ok.0 + l.ok.2 <= l.cancel.0,
                "{dpi}"
            );
        }
        assert!(
            layout(CLIENT.0, 300, 96).list.3 >= 96,
            "too short a window keeps a few rows (it scrolls then)"
        );
    }

    #[test]
    fn rows_are_the_steps_then_what_is_skipped_and_why() {
        let p = Plan {
            steps: vec![
                Step::Copy {
                    from: "C:\\a\\x.txt".into(),
                    into: "C:\\b".into(),
                },
                Step::Replace {
                    from: "C:\\a\\y.txt".into(),
                    old: "C:\\b\\y.txt".into(),
                    into: "C:\\b".into(),
                },
            ],
            skipped: vec![("sub\\z.txt".into(), Pair::Clash)],
            unread: vec![("locked".into(), "denied".into())],
            bytes: 2048,
        };
        assert_eq!(rows(&p), 4);
        assert_eq!(
            (cell(&p, 0, 0), cell(&p, 0, 1)),
            (tr("dlg.sync.copy").to_string(), "x.txt".to_string())
        );
        assert_eq!(cell(&p, 1, 0), tr("dlg.sync.replace"));
        assert!(cell(&p, 1, 2).contains("C:\\a") && cell(&p, 1, 2).contains("C:\\b"));
        assert_eq!(
            (cell(&p, 2, 0), cell(&p, 2, 1), cell(&p, 2, 2)),
            (
                tr("dlg.sync.skip").to_string(),
                "sub\\z.txt".to_string(),
                tr("dlg.sync.skip.clash").to_string()
            )
        );
        assert_eq!(cell(&p, 3, 1), "locked");
        assert_eq!(cell(&p, 4, 1), "");
        assert_eq!(
            (
                leaf("C:\\a\\Photos"),
                leaf("C:\\"),
                leaf("\\\\srv\\share\\x\\")
            ),
            ("Photos", "C:\\", "x")
        );
    }
}

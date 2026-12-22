//! "Rename several": a pattern, find and replace and a change of case make new names for the selected items, shown
//! beside the old ones in a list that follows every keystroke (rexplorer_core::rename builds and checks them). Made
//! like connect.rs's dialogs: one surface card, rounded fields, pill buttons, laid out at the window's DPI grown by
//! the text size, kept inside the work area and scrolled there when it does not fit.

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::sync::Once;

use rexplorer_core::i18n::{tr, trf};
use rexplorer_core::rename::{self, Case, Item, Preview, Problem, Rules};
use rexplorer_core::settings::Theme;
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
use crate::theme;

const ID_PATTERN: i32 = 301;
const ID_CHECK: i32 = 310; // match case, regular expression
const ID_CASE: i32 = 320; // keep, lower, upper, title
const ID_LIST: i32 = 330;
const DM_GETDEFID: u32 = 0x0400; // WM_USER
const DC_HASDEFID: isize = 0x534B;
const STYLE: WINDOW_STYLE =
    WINDOW_STYLE(WS_POPUP.0 | WS_CAPTION.0 | WS_SYSMENU.0 | WS_THICKFRAME.0);

/// The fields, in tab order: pattern, number from, step, digits, find, replace with.
const FIELDS: usize = 6;
/// Each field's label (the step and digits labels sit between the number fields).
const LABELS: [&str; FIELDS] = [
    "dlg.rename.pattern",
    "dlg.rename.start",
    "dlg.rename.step",
    "dlg.rename.digits",
    "dlg.rename.find",
    "dlg.rename.replace",
];
const CHECKS: [&str; 2] = ["dlg.rename.match_case", "dlg.rename.regex"];
const CASES: [&str; 4] = [
    "dlg.rename.case.keep",
    "dlg.rename.case.lower",
    "dlg.rename.case.upper",
    "dlg.rename.case.title",
];
const COLUMNS: [&str; 3] = ["dlg.rename.col.old", "dlg.rename.col.new", "dlg.rename.col.problem"];

/// Client size, in 96-DPI pixels, the dialog asks for, and the height under which it scrolls.
const CLIENT: (i32, i32) = (640, 620);
const MIN_H: i32 = 520;

type Rc4 = (i32, i32, i32, i32); // x, y, w, h

struct Layout {
    labels: [Rc4; FIELDS],
    fields: [Rc4; FIELDS],
    hint: Rc4,
    checks: [Rc4; 2],
    case_label: Rc4,
    cases: [Rc4; 4],
    list: Rc4,
    status: Rc4,
    ok: Rc4,
    cancel: Rc4,
}

/// Where everything goes in a client area `cw` x `ch`: one row per setting, the list takes the height left.
fn layout(cw: i32, ch: i32, dpi: i32) -> Layout {
    let s = |v: i32| v * dpi / 96;
    let (pad, lw, row, gap, nw, sw, btn_w) = (s(16), s(128), s(32), s(8), s(64), s(72), s(96));
    let y = |r: i32| pad + r * (row + gap);
    let x0 = pad + lw;
    let wide = cw - pad - x0;
    let line = |r: i32| (x0, y(r), wide, row);
    let by = ch - pad - row;
    let status = (pad, by - gap - row, cw - 2 * pad, row);
    // The number row: field, label, field, label, field.
    let (l2, l3) = (x0 + nw + gap, x0 + 2 * (nw + gap) + sw);
    let cw4 = wide / 4;
    Layout {
        labels: [
            (pad, y(0), lw, row),
            (pad, y(2), lw, row),
            (l2, y(2), sw, row),
            (l3, y(2), sw, row),
            (pad, y(3), lw, row),
            (pad, y(4), lw, row),
        ],
        fields: [
            line(0),
            (x0, y(2), nw, row),
            (l2 + sw, y(2), nw, row),
            (l3 + sw, y(2), nw, row),
            line(3),
            line(4),
        ],
        hint: line(1),
        checks: [(x0, y(5), wide / 2, row), (x0 + wide / 2, y(5), wide / 2, row)],
        case_label: (pad, y(6), lw, row),
        cases: std::array::from_fn(|i| (x0 + i as i32 * cw4, y(6), cw4, row)),
        list: (pad, y(7), cw - 2 * pad, (status.1 - gap - y(7)).max(s(96))),
        status,
        ok: (cw - pad - 2 * btn_w - gap, by, btn_w, row),
        cancel: (cw - pad - btn_w, by, btn_w, row),
    }
}

struct State {
    theme: Theme,
    fonts: Fonts,
    bg: HBRUSH,
    field: HBRUSH,
    labels: Vec<HWND>,
    edits: Vec<HWND>,
    hint: HWND,
    checks: Vec<HWND>,
    case_label: HWND,
    cases: Vec<HWND>,
    list: HWND,
    status: HWND,
    ok: HWND,
    cancel: HWND,
    items: Vec<Item>,
    taken: HashMap<String, HashSet<String>>,
    preview: Preview,
    /// The renames (path, new name) on OK.
    result: Option<Vec<(String, String)>>,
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
            lpszClassName: w!("RexRenameSeveral"),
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

/// What the fields say; a number that does not parse (a lone `-` while typing) counts as its default.
unsafe fn rules(st: &State) -> Rules {
    let t: Vec<String> = st.edits.iter().map(|&e| text_of(e)).collect();
    let d = Rules::default();
    Rules {
        pattern: t[0].clone(),
        start: t[1].trim().parse().unwrap_or(d.start),
        step: t[2].trim().parse().unwrap_or(d.step),
        digits: t[3].trim().parse().unwrap_or(d.digits),
        find: t[4].clone(),
        replace: t[5].clone(),
        match_case: checked(st.checks[0]),
        regex: checked(st.checks[1]),
        case: [Case::Keep, Case::Lower, Case::Upper, Case::Title]
            .into_iter()
            .zip(&st.cases)
            .find(|(_, h)| checked(**h))
            .map_or(Case::Keep, |(c, _)| c),
    }
}

fn problem_text(p: Problem) -> &'static str {
    tr(match p {
        Problem::Empty => "dlg.rename.problem.empty",
        Problem::BadChar => "dlg.rename.problem.char",
        Problem::TrailingDotOrSpace => "dlg.rename.problem.trailing",
        Problem::Device => "dlg.rename.problem.device",
        Problem::TooLong => "dlg.rename.problem.long",
        Problem::Exists => "dlg.rename.problem.exists",
        Problem::Duplicate => "dlg.rename.problem.duplicate",
    })
}

/// The line under the list: why OK is off (the regular expression's error, or the first problem), else what OK does.
fn status_line(items: &[Item], p: &Preview) -> String {
    if let Some(e) = &p.bad_regex {
        return trf("dlg.rename.status.regex", &[("error", e)]);
    }
    if p.slow {
        return tr("dlg.rename.status.slow").to_string();
    }
    let bad: Vec<(usize, Problem)> = p
        .rows
        .iter()
        .enumerate()
        .filter_map(|(i, r)| r.problem.map(|x| (i, x)))
        .collect();
    if let Some(&(i, x)) = bad.first() {
        let name = rename::split_path(&items[i].path).0;
        return trf(
            "dlg.rename.status.problems",
            &[("count", &bad.len()), ("name", &name), ("problem", &problem_text(x))],
        );
    }
    let changed = p.rows.iter().filter(|r| r.changed).count();
    trf(
        "dlg.rename.status.ok",
        &[("count", &changed), ("total", &items.len())],
    )
}

/// Builds the names again from the fields: the list, the line under it and OK follow.
unsafe fn refresh(st: &mut State) {
    st.preview = rename::preview(&st.items, &rules(st), &st.taken);
    let _ = SetWindowTextW(
        st.status,
        &HSTRING::from(status_line(&st.items, &st.preview)),
    );
    let _ = EnableWindow(st.ok, st.preview.ok());
    let _ = InvalidateRect(Some(st.ok), None, false);
    let _ = InvalidateRect(Some(st.list), None, false);
}

unsafe fn create_children(hwnd: HWND, st: &mut State) {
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
    let start = Rules::default();
    let values = [
        start.pattern.clone(),
        start.start.to_string(),
        start.step.to_string(),
        start.digits.to_string(),
        String::new(),
        String::new(),
    ];
    // Each label just before its field: the label's `&` letter moves the focus to the field.
    for (i, key) in LABELS.iter().enumerate() {
        st.labels.push(mk(
            w!("STATIC"),
            tr(key),
            0x200, /* SS_CENTERIMAGE */
            -1,
        ));
        let e = mk(
            w!("EDIT"),
            &values[i],
            WS_TABSTOP.0 | ES_AUTOHSCROLL as u32,
            ID_PATTERN + i as i32,
        );
        crate::edit::attach(e);
        let _ = rexplorer_core::access::set_name(e, tr(key).replace('&', "").trim_end_matches(':'));
        st.edits.push(e);
    }
    // A little over the longest find a regular expression may be, so the refusal shows before typing stops.
    SendMessageW(
        st.edits[4],
        EM_LIMITTEXT,
        Some(WPARAM(rename::MAX_FIND + 1)),
        None,
    );
    // Pattern and Replace: no longer than a file name may be (an edit box takes 30,000 characters otherwise).
    for i in [0, 5] {
        SendMessageW(
            st.edits[i],
            EM_LIMITTEXT,
            Some(WPARAM(rename::MAX_TEXT)),
            None,
        );
    }
    st.hint = mk(
        w!("STATIC"),
        tr("dlg.rename.hint"),
        0x200 | 0x4000, /* SS_ENDELLIPSIS */
        -1,
    );
    for (i, key) in CHECKS.iter().enumerate() {
        st.checks.push(mk(
            w!("BUTTON"),
            tr(key),
            WS_TABSTOP.0 | BS_AUTOCHECKBOX as u32,
            ID_CHECK + i as i32,
        ));
    }
    st.case_label = mk(w!("STATIC"), tr("dlg.rename.case"), 0x200, -1);
    for (i, key) in CASES.iter().enumerate() {
        let group = if i == 0 { WS_GROUP.0 | WS_TABSTOP.0 } else { 0 };
        st.cases.push(mk(
            w!("BUTTON"),
            tr(key),
            group | BS_AUTORADIOBUTTON as u32,
            ID_CASE + i as i32,
        ));
    }
    SendMessageW(st.cases[0], BM_SETCHECK, Some(WPARAM(1)), None);
    // A virtual list: its rows are read from the preview, so 10,000 items cost nothing per keystroke.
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
    let _ = rexplorer_core::access::set_name(st.list, tr("dlg.rename.list"));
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
    SendMessageW(
        st.list,
        LVM_SETITEMCOUNT,
        Some(WPARAM(st.items.len())),
        None,
    );
    st.status = mk(w!("STATIC"), "", 0x200 | 0x4000, -1);
    // Pills drawn on WM_DRAWITEM; Enter still means OK through DM_GETDEFID.
    st.ok = mk(
        w!("BUTTON"),
        tr("dlg.rename.ok"),
        WS_TABSTOP.0 | BS_OWNERDRAW as u32,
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
    let mut v: Vec<HWND> = st
        .labels
        .iter()
        .chain(&st.edits)
        .chain(&st.checks)
        .chain(&st.cases)
        .copied()
        .collect();
    v.extend([st.hint, st.case_label, st.list, st.status, st.ok, st.cancel]);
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
        &mut l.hint,
        &mut l.case_label,
        &mut l.list,
        &mut l.status,
        &mut l.ok,
        &mut l.cancel,
    ]
    .into_iter()
    .chain(&mut l.labels)
    .chain(&mut l.fields)
    .chain(&mut l.checks)
    .chain(&mut l.cases)
    .for_each(by);
    l
}

unsafe fn place(hwnd: HWND, st: &State) {
    let l = layout_of(hwnd, st);
    let dpi = dpi_of(hwnd);
    // A single-line Edit draws its text at the top: one line high, centered in its field.
    let eh = st.theme.font_size * dpi / 72 * 4 / 3 + 4 * dpi / 96;
    let inset = 8 * dpi / 96;
    let mv = |h: HWND, r: Rc4| {
        let _ = MoveWindow(h, r.0, r.1, r.2, r.3, true);
    };
    for i in 0..FIELDS {
        mv(st.labels[i], l.labels[i]);
        let (x, y, w, h) = l.fields[i];
        mv(
            st.edits[i],
            (x + inset, y + (h - eh) / 2, w - 2 * inset, eh),
        );
    }
    for (h, r) in st.checks.iter().zip(l.checks).chain(st.cases.iter().zip(l.cases)) {
        mv(*h, r);
    }
    for (h, r) in [
        (st.hint, l.hint),
        (st.case_label, l.case_label),
        (st.list, l.list),
        (st.status, l.status),
        (st.ok, l.ok),
        (st.cancel, l.cancel),
    ] {
        mv(h, r);
    }
    // Old and new names share most of the width; the problem column takes the rest.
    let w = l.list.2 - GetSystemMetrics(SM_CXVSCROLL) - 4;
    for (i, part) in [(0, 35), (1, 35), (2, 30)] {
        SendMessageW(
            st.list,
            LVM_SETCOLUMNWIDTH,
            Some(WPARAM(i)),
            Some(LPARAM((w * part / 100) as isize)),
        );
    }
}

/// Text of cell (`row`, `col`) of the preview.
fn cell(st: &State, row: usize, col: i32) -> String {
    let (Some(it), Some(r)) = (st.items.get(row), st.preview.rows.get(row)) else {
        return String::new();
    };
    match col {
        0 => rename::split_path(&it.path).0.to_string(),
        1 => r.new.clone(),
        _ => r.problem.map(problem_text).unwrap_or_default().to_string(),
    }
}

unsafe fn on_notify(st: &mut State, lparam: LPARAM) -> Option<LRESULT> {
    let hdr = &*(lparam.0 as *const NMHDR);
    if hdr.hwndFrom == st.list {
        return match hdr.code {
            LVN_GETDISPINFOW => {
                let di = &mut *(lparam.0 as *mut NMLVDISPINFOW);
                if di.item.mask.0 & LVIF_TEXT.0 != 0
                    && !di.item.pszText.is_null()
                    && di.item.cchTextMax > 0
                {
                    let text = cell(st, di.item.iItem.max(0) as usize, di.item.iSubItem);
                    let w: Vec<u16> = text
                        .encode_utf16()
                        .take(di.item.cchTextMax as usize - 1)
                        .chain([0])
                        .collect();
                    std::ptr::copy_nonoverlapping(w.as_ptr(), di.item.pszText.0, w.len());
                }
                Some(LRESULT(0))
            }
            NM_CUSTOMDRAW => {
                let cd = &mut *(lparam.0 as *mut NMLVCUSTOMDRAW);
                Some(LRESULT(match cd.nmcd.dwDrawStage {
                    CDDS_PREPAINT => CDRF_NOTIFYITEMDRAW as isize,
                    // A row whose name stays is dimmed: it is not renamed.
                    CDDS_ITEMPREPAINT => {
                        let same =
                            st.preview.rows.get(cd.nmcd.dwItemSpec).is_some_and(|r| !r.changed);
                        cd.clrText = COLORREF(if same {
                            st.theme.secondary_text
                        } else {
                            st.theme.text
                        });
                        CDRF_NEWFONT as isize
                    }
                    _ => CDRF_DODEFAULT as isize,
                }))
            }
            _ => None,
        };
    }
    // The check boxes and radios are real buttons, so a screen reader hears what they are and whether they are on;
    // they are painted as Folder options paints its own.
    let kind = if st.checks.contains(&hdr.hwndFrom) {
        Kind::Check
    } else if st.cases.contains(&hdr.hwndFrom) {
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
    // The window text keeps its `&` for the mnemonic; the drawing does not show it.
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
            let radius = 8 * dpi_of(hwnd) / 96;
            for (x, y, w, h) in layout_of(hwnd, st).fields {
                let field = RECT {
                    left: x,
                    top: y,
                    right: x + w,
                    bottom: y + h,
                };
                theme::fill_round(dc, &field, st.theme.background, radius);
                theme::field_outline(
                    dc,
                    hwnd,
                    &field,
                    &st.theme,
                    st.theme.background,
                    radius,
                    GetDpiForWindow(hwnd),
                );
            }
            LRESULT(1)
        }
        WM_CTLCOLORSTATIC | WM_CTLCOLOREDIT => {
            let hdc = HDC(wparam.0 as *mut c_void);
            let from = HWND(lparam.0 as *mut c_void);
            let in_field = st.edits.contains(&from);
            let strong = in_field || from == st.status;
            SetTextColor(
                hdc,
                COLORREF(if strong {
                    st.theme.text
                } else {
                    st.theme.secondary_text
                }),
            );
            SetBkColor(
                hdc,
                COLORREF(if in_field {
                    st.theme.background
                } else {
                    st.theme.surface
                }),
            );
            LRESULT(if in_field { st.field.0 } else { st.bg.0 } as isize)
        }
        WM_DRAWITEM => {
            let di = &*(lparam.0 as *const DRAWITEMSTRUCT);
            crate::connect::draw_pill(
                &st.theme,
                st.fonts.ui,
                if di.CtlID as i32 == IDOK.0 {
                    tr("dlg.rename.ok")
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
        // IsDialogMessage asks this to find the Enter button; without it Enter does nothing in a plain window.
        DM_GETDEFID => LRESULT((DC_HASDEFID << 16) | IDOK.0 as isize),
        WM_COMMAND => {
            let (id, code) = (
                (wparam.0 & 0xFFFF) as i32,
                ((wparam.0 >> 16) & 0xFFFF) as u32,
            );
            // A field took or lost the focus: the fields' edges change.
            if code == EN_SETFOCUS || code == EN_KILLFOCUS {
                let _ = InvalidateRect(Some(hwnd), None, true);
            }
            // An Edit says its text changed while it is being made: nothing is read before every control exists.
            if st.cancel.0.is_null() {
                return LRESULT(0);
            }
            match id {
                x if x == IDOK.0 => {
                    // Enter reaches here while OK is off too.
                    if st.preview.ok() {
                        st.result = Some(
                            st.items
                                .iter()
                                .zip(&st.preview.rows)
                                .filter(|(_, r)| r.changed)
                                .map(|(it, r)| (it.path.clone(), r.new.clone()))
                                .collect(),
                        );
                        st.done = true;
                    } else {
                        let _ = MessageBeep(MB_OK);
                    }
                }
                x if x == IDCANCEL.0 => st.done = true,
                x if (ID_PATTERN..ID_PATTERN + FIELDS as i32).contains(&x) && code == EN_CHANGE => {
                    refresh(st)
                }
                x if (ID_CHECK..ID_CASE + CASES.len() as i32).contains(&x)
                    && code == BN_CLICKED =>
                {
                    refresh(st);
                    for h in st.checks.iter().chain(&st.cases) {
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

/// `items` (path, is a folder) as the preview needs them: each one's modified date, and the names each folder holds.
fn read(items: &[(String, bool)]) -> (Vec<Item>, HashMap<String, HashSet<String>>) {
    use rexplorer_core::query::{civil_from_days, filetime, local_day};
    let date = |p: &str| -> String {
        let day = std::fs::metadata(p)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| local_day(filetime(t)));
        day.map(|d| {
            let (y, m, d) = civil_from_days(d);
            format!("{y:04}-{m:02}-{d:02}")
        })
        .unwrap_or_default()
    };
    let mut taken: HashMap<String, HashSet<String>> = HashMap::new();
    let list = items
        .iter()
        .map(|(p, folder)| {
            let dir = rename::split_path(p).1;
            taken.entry(dir.to_lowercase()).or_insert_with(|| {
                std::fs::read_dir(format!("{dir}\\"))
                    .map(|rd| {
                        rd.filter_map(|e| e.ok())
                            .map(|e| e.file_name().to_string_lossy().to_lowercase())
                            .collect()
                    })
                    .unwrap_or_default()
            });
            Item {
                path: p.clone(),
                folder: *folder,
                date: date(p),
            }
        })
        .collect();
    (list, taken)
}

/// Shows the dialog over `parent` for `items` (path, is a folder): the renames (path, new name) on OK, None on Cancel.
pub(crate) fn run(
    parent: HWND,
    t: &Theme,
    items: &[(String, bool)],
) -> Option<Vec<(String, String)>> {
    register();
    unsafe {
        let frame_dpi = GetDpiForWindow(parent).max(96);
        // Its own fonts: the main window replaces (and deletes) its font on a text size change while this is open.
        let ui = theme::ui_font(t, frame_dpi);
        let ui = if ui.is_invalid() {
            HFONT(GetStockObject(DEFAULT_GUI_FONT).0)
        } else {
            ui
        };
        let (items, taken) = read(items);
        let mut st = Box::new(State {
            theme: t.clone(),
            fonts: Fonts {
                ui,
                glyphs: theme::icon_font(theme::text_dpi(frame_dpi), 16),
            },
            bg: CreateSolidBrush(COLORREF(t.surface)),
            field: CreateSolidBrush(COLORREF(t.background)),
            labels: Vec::new(),
            edits: Vec::new(),
            hint: HWND::default(),
            checks: Vec::new(),
            case_label: HWND::default(),
            cases: Vec::new(),
            list: HWND::default(),
            status: HWND::default(),
            ok: HWND::default(),
            cancel: HWND::default(),
            items,
            taken,
            preview: Preview::default(),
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
            w!("RexRenameSeveral"),
            &HSTRING::from(tr("dlg.rename.title")),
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
                    theme::apply_control(hwnd, t); // its scroll bars, when it has them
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
                create_children(hwnd, &mut st);
                refresh(&mut st);
                // The WM_SIZE of creation came before the controls: the scroll range and the first layout are set here.
                st.scroll.fit(hwnd, content(hwnd));
                place(hwnd, &st);
                let _ = EnableWindow(parent, false);
                let _ = ShowWindow(hwnd, SW_SHOW);
                let _ = SetFocus(Some(st.edits[0]));
                SendMessageW(st.edits[0], EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1)));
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
                let _ = EnableWindow(parent, true); // before destroy, so activation returns to the parent
                let _ = DestroyWindow(hwnd);
                st.result.take()
            }
            Err(_) => None,
        };
        let _ = DeleteObject(st.bg.into());
        let _ = DeleteObject(st.field.into());
        let _ = DeleteObject(st.fonts.ui.into());
        let _ = DeleteObject(st.fonts.glyphs.into());
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_keeps_the_rows_apart_at_any_scale() {
        for dpi in [96, 144, 216] {
            let l = layout(CLIENT.0 * dpi / 96, CLIENT.1 * dpi / 96, dpi);
            let bottom = |r: Rc4| r.1 + r.3;
            let right = |r: Rc4| r.0 + r.2;
            // The number row: field, label, field, label, field, left to right without overlap.
            let row = [l.fields[1], l.labels[2], l.fields[2], l.labels[3], l.fields[3]];
            assert!(
                row.windows(2).all(|p| right(p[0]) <= p[1].0),
                "{dpi}: {row:?}"
            );
            assert!(right(l.fields[3]) <= CLIENT.0 * dpi / 96, "{dpi}");
            assert!(
                l.list.1 >= bottom(l.cases[0])
                    && l.status.1 >= bottom(l.list)
                    && l.ok.1 >= bottom(l.status),
                "{dpi}"
            );
            assert!(right(l.ok) <= l.cancel.0, "OK left of Cancel");
        }
        // Too short a window: the list keeps a few rows (the window scrolls then).
        assert!(layout(CLIENT.0, 200, 96).list.3 >= 96);
    }

    #[test]
    fn status_line_names_the_first_problem() {
        let items: Vec<Item> = ["C:\\d\\a.txt", "C:\\d\\b.txt"]
            .iter()
            .map(|p| Item {
                path: p.to_string(),
                ..Default::default()
            })
            .collect();
        let dup = rename::preview(
            &items,
            &Rules {
                pattern: "x".into(),
                ..Default::default()
            },
            &HashMap::new(),
        );
        assert!(status_line(&items, &dup).contains("a.txt"));
        let bad = rename::preview(
            &items,
            &Rules {
                find: "(".into(),
                regex: true,
                ..Default::default()
            },
            &HashMap::new(),
        );
        assert!(bad.bad_regex.is_some() && !status_line(&items, &bad).is_empty());
    }
}

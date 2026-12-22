//! More > Folder options...: a modal themed tabbed dialog (General, View, Search) for the profile's keys.
//! The tab strip, group headers, labels, check boxes and radios are painted by hand; edits, the start-folder combo and the
//! advanced list (window class "RexOptList") are real controls on the dialog.

use std::ffi::c_void;
use std::sync::Once;
use std::sync::atomic::Ordering;

use rexplorer_core::i18n::tr as loc;
use rexplorer_core::settings::{HOME_START, Theme};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWMWA_BORDER_COLOR,
    DWMWA_CAPTION_COLOR,
    DWMWA_USE_IMMERSIVE_DARK_MODE,
    DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::{
    CDDS_PREPAINT,
    CDIS_DISABLED,
    CDIS_FOCUS,
    CDRF_SKIPDEFAULT,
    DRAWITEMSTRUCT,
    NM_CUSTOMDRAW,
    NMCUSTOMDRAW,
    NMHDR,
    ODS_COMBOBOXEDIT,
    ODS_DISABLED,
    ODS_FOCUS,
    ODS_SELECTED,
    ODT_COMBOBOX,
    SetScrollInfo,
    SetWindowTheme,
};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR, w};

use crate::*;

const DM_GETDEFID: u32 = 0x0400; // WM_USER
const DC_HASDEFID: isize = 0x534B;
const THIS_PC: &str = "shell:MyComputerFolder";

const ID_APPLY: i32 = 100;
const ID_START: i32 = 101;
const ID_SINGLE: i32 = 102;
const ID_DOUBLE: i32 = 103;
const ID_UL_ALWAYS: i32 = 104;
const ID_UL_HOVER: i32 = 105;
const ID_RECENT: i32 = 106;
const ID_FREQ: i32 = 107;
const ID_CLEAR: i32 = 108;
const ID_RESTORE_TABS: i32 = 109;
const ID_RESTORE: i32 = 110; // + page
const ID_LIST: i32 = 120;
const ID_HIDDEN_SHOW: i32 = 121;
const ID_HIDDEN_HIDE: i32 = 122;
const ID_EXT: i32 = 123;
const ID_STATUS: i32 = 124;
const ID_PREVIEW: i32 = 125;
const ID_CHECKS: i32 = 126;
const ID_SEARCH_DELAY: i32 = 127;
const ID_HOVER_DELAY: i32 = 128;
const ID_SYSTEM: i32 = 130;
const ID_ARCHIVES: i32 = 131;
const ID_CONTENTS: i32 = 133;
const ID_UPDATES: i32 = 132;
const ID_APPLY_FOLDERS: i32 = 134;
const ID_RESET_FOLDERS: i32 = 135;
const ID_PROTECTED: i32 = 136;
const ID_COMPACT: i32 = 137;
const ID_NO_THUMBS: i32 = 138;
const ID_FULL_PATH: i32 = 139;
const ID_TIPS: i32 = 140;
const ID_WIN_E_WINDOW: i32 = 141;
const ID_EXPAND: i32 = 142;
const ID_VERIFY: i32 = 143;
const ID_CLOUD: i32 = 144;

const PAGES: [&str; 3] = ["fo.page_general", "fo.page_view", "fo.page_search"];
const TAB: (i32, i32, i32, i32) = (12, 12, 72, 28);
/// Client size and page rectangle (x, y, w, h) in 96-DPI pixels; the controls are placed relative to the page.
const CLIENT: (i32, i32) = (520, 600);
const STYLE: WINDOW_STYLE =
    WINDOW_STYLE(WS_POPUP.0 | WS_CAPTION.0 | WS_SYSMENU.0 | WS_CLIPCHILDREN.0);
const PAGE: (i32, i32, i32, i32) = (12, 40, 496, 510);
const ROW: i32 = 24;
const DROP_ROWS: i32 = 7;
const COMBO_ROW: i32 = 28;

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Kind {
    Header,
    Label,
    Hint,
    Check,
    Radio(u8),
    Push,
    Combo,
    Edit,
    List,
}

struct Ctl {
    page: usize,
    kind: Kind,
    id: i32,
    text: &'static str,
    r: (i32, i32, i32, i32),
}

#[allow(clippy::too_many_arguments)] // const constructor for the control table
const fn c(
    page: usize,
    kind: Kind,
    id: i32,
    text: &'static str,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
) -> Ctl {
    Ctl {
        page,
        kind,
        id,
        text,
        r: (x, y, w, h),
    }
}

const RESTORE: (i32, i32, i32, i32) = (324, 436, 160, 32);

const CTLS: [Ctl; 38] = [
    c(0, Kind::Label, -1, "fo.open_to", 12, 12, 180, 26),
    c(0, Kind::Combo, ID_START, "", 200, 12, 232, 26),
    c(0, Kind::Header, -1, "fo.click_items", 12, 52, 472, 20),
    c(
        0,
        Kind::Radio(1),
        ID_SINGLE,
        "fo.single_click",
        24,
        76,
        448,
        ROW,
    ),
    c(
        0,
        Kind::Radio(2),
        ID_UL_ALWAYS,
        "fo.underline_always",
        48,
        100,
        424,
        ROW,
    ),
    c(
        0,
        Kind::Radio(2),
        ID_UL_HOVER,
        "fo.underline_hover",
        48,
        124,
        424,
        ROW,
    ),
    c(
        0,
        Kind::Radio(1),
        ID_DOUBLE,
        "fo.double_click",
        24,
        148,
        448,
        ROW,
    ),
    c(0, Kind::Header, -1, "fo.privacy", 12, 188, 472, 20),
    c(
        0,
        Kind::Check,
        ID_RECENT,
        "fo.show_recent",
        24,
        212,
        448,
        ROW,
    ),
    c(
        0,
        Kind::Check,
        ID_FREQ,
        "fo.show_frequent",
        24,
        236,
        448,
        ROW,
    ),
    c(0, Kind::Check, ID_CLOUD, "fo.show_cloud", 24, 260, 448, ROW),
    c(0, Kind::Label, -1, "fo.clear_recent", 24, 292, 300, 26),
    c(0, Kind::Push, ID_CLEAR, "fo.clear", 384, 292, 88, 26),
    c(0, Kind::Header, -1, "fo.startup", 12, 328, 472, 20),
    c(
        0,
        Kind::Check,
        ID_RESTORE_TABS,
        "fo.restore_tabs",
        24,
        352,
        296,
        ROW,
    ),
    c(
        0,
        Kind::Check,
        ID_WIN_E_WINDOW,
        "fo.win_e_window",
        24,
        376,
        296,
        ROW,
    ),
    c(
        0,
        Kind::Check,
        ID_UPDATES,
        "fo.check_updates",
        24,
        400,
        296,
        ROW,
    ),
    c(
        0,
        Kind::Push,
        ID_RESTORE,
        "fo.restore_defaults",
        RESTORE.0,
        436,
        RESTORE.2,
        RESTORE.3,
    ),
    c(1, Kind::Header, -1, "fo.folder_views", 12, 12, 472, 20),
    c(1, Kind::Hint, -1, "fo.folder_views_hint", 24, 36, 448, 40),
    c(
        1,
        Kind::Push,
        ID_APPLY_FOLDERS,
        "fo.apply_folders",
        24,
        80,
        210,
        26,
    ),
    c(
        1,
        Kind::Push,
        ID_RESET_FOLDERS,
        "fo.reset_folders",
        242,
        80,
        210,
        26,
    ),
    c(1, Kind::Header, -1, "fo.advanced", 12, 124, 472, 20),
    c(1, Kind::List, ID_LIST, "", 12, 148, 472, 200),
    c(1, Kind::Header, -1, "fo.timing", 12, 364, 472, 20),
    c(1, Kind::Label, -1, "fo.search_delay", 24, 392, 200, 26),
    c(1, Kind::Edit, ID_SEARCH_DELAY, "", 240, 392, 72, 26),
    c(1, Kind::Hint, -1, "fo.range_search", 364, 392, 120, 26),
    c(1, Kind::Label, -1, "fo.hover_delay", 24, 426, 200, 26),
    c(1, Kind::Edit, ID_HOVER_DELAY, "", 240, 426, 72, 26),
    c(1, Kind::Hint, -1, "fo.range_hover", 364, 426, 120, 26),
    c(
        1,
        Kind::Push,
        ID_RESTORE + 1,
        "fo.restore_defaults",
        RESTORE.0,
        464,
        RESTORE.2,
        RESTORE.3,
    ),
    c(2, Kind::Header, -1, "fo.when_searching", 12, 12, 472, 20),
    c(
        2,
        Kind::Check,
        ID_SYSTEM,
        "fo.include_system",
        24,
        36,
        448,
        ROW,
    ),
    c(
        2,
        Kind::Check,
        ID_ARCHIVES,
        "fo.include_archives",
        24,
        60,
        448,
        ROW,
    ),
    // Two rows: its label is longer than the page is wide.
    c(
        2,
        Kind::Check,
        ID_CONTENTS,
        "fo.search_contents",
        24,
        84,
        448,
        2 * ROW,
    ),
    c(
        2,
        Kind::Push,
        ID_RESTORE + 2,
        "fo.restore_defaults",
        RESTORE.0,
        196,
        RESTORE.2,
        RESTORE.3,
    ),
    c(2, Kind::Hint, -1, "fo.elevated_hint", 24, 144, 448, 40),
];

fn at(id: i32) -> usize {
    CTLS.iter().position(|c| c.id == id).unwrap_or(0)
}

/// The DPI the dialog is laid out at: the window's, grown by the Windows text size (every control holds text).
fn dpi_of(h: HWND) -> i32 {
    theme::text_dpi(unsafe { GetDpiForWindow(h) }) as i32
}

fn pos(r: (i32, i32, i32, i32), dpi: i32) -> RECT {
    let s = |v: i32| v * dpi / 96;
    RECT {
        left: s(r.0),
        top: s(r.1),
        right: s(r.0 + r.2),
        bottom: s(r.1 + r.3),
    }
}

fn solid(dc: HDC, r: &RECT, color: u32) {
    unsafe {
        let b = CreateSolidBrush(COLORREF(color));
        FillRect(dc, r, b);
        let _ = DeleteObject(b.into());
    }
}

/// A 1 px frame with rounded corners: the border color, then the fill inside it.
unsafe fn field(dc: HDC, r: &RECT, border: u32, fill: u32, radius: i32) {
    theme::fill_round(dc, r, border, radius);
    let inner = RECT {
        left: r.left + 1,
        top: r.top + 1,
        right: r.right - 1,
        bottom: r.bottom - 1,
    };
    theme::fill_round(dc, &inner, fill, (radius - 1).max(0));
}

unsafe fn text(dc: HDC, font: HFONT, color: u32, s: &str, r: &mut RECT, flags: DRAW_TEXT_FORMAT) {
    let old = SelectObject(dc, font.into());
    SetBkMode(dc, TRANSPARENT);
    SetTextColor(dc, COLORREF(color));
    theme::draw_text(dc, s, r, flags | DT_NOPREFIX);
    SelectObject(dc, old);
}

unsafe fn text_width(dc: HDC, font: HFONT, s: &str) -> i32 {
    // An empty text's buffer pointer is dangling: GDI must not be handed one.
    if s.is_empty() {
        return 0;
    }
    let old = SelectObject(dc, font.into());
    let u: Vec<u16> = s.encode_utf16().collect();
    let mut sz = SIZE::default();
    let _ = GetTextExtentPoint32W(dc, &u, &mut sz);
    SelectObject(dc, old);
    sz.cx
}

/// Colors of a field and its frame on the page.
fn field_colors(t: &Theme) -> (u32, u32) {
    (
        if t.contrast.is_some() {
            t.text
        } else {
            theme::blend(t.surface, t.text, 0.3)
        },
        t.background,
    )
}

fn line_color(t: &Theme) -> u32 {
    if t.contrast.is_some() {
        t.text
    } else {
        theme::blend(t.surface, t.text, 0.14)
    }
}

pub(crate) struct Fonts {
    pub ui: HFONT,
    pub glyphs: HFONT,
}

/// A check box or radio and its label inside `r`, on a `bg` backdrop.
#[allow(clippy::too_many_arguments)] // a Win32 draw helper; a params struct would only be built at its two call sites
pub(crate) unsafe fn draw_option(
    dc: HDC,
    r: &RECT,
    kind: Kind,
    on: bool,
    enabled: bool,
    focus: bool,
    label: &str,
    t: &Theme,
    f: &Fonts,
    dpi: i32,
    bg: u32,
) {
    let g = 16 * dpi / 96;
    let gy = r.top + (r.bottom - r.top - g) / 2;
    let fade = |c: u32| match t.contrast {
        _ if enabled => c,
        Some(k) => k.gray,
        None => theme::blend(c, bg, 0.55),
    };
    let b = RECT {
        left: r.left,
        top: gy,
        right: r.left + g,
        bottom: gy + g,
    };
    if let Kind::Radio(_) = kind {
        let glyph = if on { "\u{ECCB}" } else { "\u{ECCA}" };
        let mut gr = b;
        text(
            dc,
            f.glyphs,
            fade(if on { t.accent } else { t.secondary_text }),
            glyph,
            &mut gr,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
        );
    } else if on {
        theme::fill_round(dc, &b, fade(t.accent), 4 * dpi / 96);
        let mut gr = b;
        text(
            dc,
            f.glyphs,
            theme::on_accent(t),
            "\u{E73E}",
            &mut gr,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
        );
    } else {
        field(dc, &b, fade(t.secondary_text), bg, 4 * dpi / 96);
    }
    let room = RECT {
        left: b.right + 8 * dpi / 96,
        top: r.top,
        right: r.right,
        bottom: r.bottom,
    };
    let (mut tr, width, flags) = label_layout(dc, f.ui, label, room, dpi);
    text(dc, f.ui, fade(t.text), label, &mut tr, flags);
    if focus {
        let pad = if flags.contains(DT_WORDBREAK) { -1 } else { 2 };
        let fr = RECT {
            left: tr.left - 3 * dpi / 96,
            top: tr.top + pad,
            right: (tr.left + width + 3 * dpi / 96).min(r.right),
            bottom: tr.bottom - pad,
        };
        SetTextColor(dc, COLORREF(t.text));
        SetBkColor(dc, COLORREF(bg));
        let _ = DrawFocusRect(dc, &fr);
    }
}

/// Where an option's label goes in `room` (right of its box), its width, and how it is drawn: one line centred, or in a
/// box taller than a row, as many lines as it needs, centred as a block (as a tall hint wraps).
unsafe fn label_layout(
    dc: HDC,
    font: HFONT,
    label: &str,
    room: RECT,
    dpi: i32,
) -> (RECT, i32, DRAW_TEXT_FORMAT) {
    let wrap = room.bottom - room.top > 30 * dpi / 96;
    let mut calc = room;
    let old = SelectObject(dc, font.into());
    theme::draw_text(
        dc,
        label,
        &mut calc,
        DT_CALCRECT | DT_NOPREFIX | if wrap { DT_WORDBREAK } else { DT_SINGLELINE },
    );
    SelectObject(dc, old);
    if !wrap {
        return (
            room,
            calc.right - calc.left,
            DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
        );
    }
    let h = calc.bottom - calc.top;
    let top = room.top + (room.bottom - room.top - h).max(0) / 2;
    (
        RECT {
            top,
            bottom: top + h,
            ..room
        },
        calc.right - calc.left,
        DT_WORDBREAK,
    )
}

// ---- the advanced list ----------------------------------------------------------------------------------

struct Row {
    kind: Kind,
    level: i32,
    id: i32,
    text: &'static str,
    on: bool,
}

const fn row(kind: Kind, level: i32, id: i32, text: &'static str) -> Row {
    Row {
        kind,
        level,
        id,
        text,
        on: false,
    }
}

struct ListState {
    theme: Theme,
    fonts: Fonts,
    rows: Vec<Row>,
    top: i32,
    focus: usize,
    parent: HWND,
}

fn list_rows() -> Vec<Row> {
    vec![
        row(Kind::Header, 0, -1, "fo.files_folders"),
        row(Kind::Header, 1, -1, "fo.hidden"),
        row(Kind::Radio(1), 2, ID_HIDDEN_SHOW, "fo.hidden_show"),
        row(Kind::Radio(1), 2, ID_HIDDEN_HIDE, "fo.hidden_hide"),
        row(Kind::Check, 1, ID_EXT, "fo.hide_ext"),
        row(Kind::Check, 1, ID_PROTECTED, "fo.hide_protected"),
        row(Kind::Check, 1, ID_STATUS, "fo.show_status"),
        row(Kind::Check, 1, ID_PREVIEW, "fo.preview_handlers"),
        row(Kind::Check, 1, ID_CHECKS, "fo.check_boxes"),
        row(Kind::Check, 1, ID_NO_THUMBS, "fo.never_thumbs"),
        row(Kind::Check, 1, ID_COMPACT, "fo.compact"),
        row(Kind::Check, 1, ID_FULL_PATH, "fo.full_path"),
        row(Kind::Check, 1, ID_TIPS, "fo.item_tips"),
        row(Kind::Check, 1, ID_VERIFY, "fo.verify_copies"),
        row(Kind::Header, 0, -1, "fo.nav_pane"),
        row(Kind::Check, 1, ID_EXPAND, "fo.expand_to_folder"),
    ]
}

unsafe fn list_state(h: HWND) -> *mut ListState {
    GetWindowLongPtrW(h, GWLP_USERDATA) as *mut ListState
}

fn row_h(dpi: i32) -> i32 {
    ROW * dpi / 96
}

unsafe fn list_scroll(h: HWND, ls: &mut ListState) {
    let mut rc = RECT::default();
    let _ = GetClientRect(h, &mut rc);
    let dpi = dpi_of(h);
    let total = ls.rows.len() as i32 * row_h(dpi);
    let page = rc.bottom - 2;
    ls.top = ls.top.clamp(0, (total - page).max(0));
    let si = SCROLLINFO {
        cbSize: size_of::<SCROLLINFO>() as u32,
        fMask: SIF_RANGE | SIF_PAGE | SIF_POS,
        nMin: 0,
        nMax: total - 1,
        nPage: page.max(0) as u32,
        nPos: ls.top,
        nTrackPos: 0,
    };
    SetScrollInfo(h, SB_VERT, &si, true);
}

unsafe fn list_paint(h: HWND, ls: &ListState) {
    let mut ps = PAINTSTRUCT::default();
    let wdc = BeginPaint(h, &mut ps);
    let mut rc = RECT::default();
    let _ = GetClientRect(h, &mut rc);
    let dc = CreateCompatibleDC(Some(wdc));
    let bmp = CreateCompatibleBitmap(wdc, rc.right, rc.bottom);
    let old = SelectObject(dc, bmp.into());
    crate::rtl::match_dc(dc, wdc);
    let (t, dpi) = (&ls.theme, dpi_of(h));
    let (border, fill) = field_colors(t);
    solid(dc, &rc, t.surface);
    field(dc, &rc, border, fill, 4 * dpi / 96);
    let (rh, focused) = (row_h(dpi), GetFocus() == h);
    for (i, r) in ls.rows.iter().enumerate() {
        let top = 1 + i as i32 * rh - ls.top;
        if top + rh < 1 || top > rc.bottom {
            continue;
        }
        let x = 8 * dpi / 96 + r.level * 18 * dpi / 96;
        let right = rc.right - 8 * dpi / 96;
        let rr = RECT {
            left: x,
            top,
            right,
            bottom: top + rh,
        };
        if focused && i == ls.focus && !matches!(r.kind, Kind::Header) {
            let pill = RECT {
                left: 4 * dpi / 96,
                top: top + 1,
                right: rc.right - 4 * dpi / 96,
                bottom: top + rh - 1,
            };
            if t.contrast.is_some() {
                let _ = DrawFocusRect(dc, &pill);
            } else {
                theme::fill_round(dc, &pill, t.selection, 4 * dpi / 96);
            }
        }
        if r.kind == Kind::Header {
            let mut tr = rr;
            text(
                dc,
                ls.fonts.ui,
                if r.level == 0 {
                    t.text
                } else {
                    t.secondary_text
                },
                loc(r.text),
                &mut tr,
                DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
            );
        } else {
            draw_option(
                dc,
                &rr,
                r.kind,
                r.on,
                true,
                false,
                loc(r.text),
                t,
                &ls.fonts,
                dpi,
                fill,
            );
        }
    }
    let _ = BitBlt(wdc, 0, 0, rc.right, rc.bottom, Some(dc), 0, 0, SRCCOPY);
    SelectObject(dc, old);
    let _ = DeleteObject(bmp.into());
    let _ = DeleteDC(dc);
    let _ = EndPaint(h, &ps);
}

/// Toggles a check or selects a radio (clearing its group) and tells the dialog.
unsafe fn list_set(h: HWND, ls: &mut ListState, i: usize) {
    match ls.rows[i].kind {
        Kind::Check => ls.rows[i].on = !ls.rows[i].on,
        Kind::Radio(g) => {
            for r in ls.rows.iter_mut().filter(|r| r.kind == Kind::Radio(g)) {
                r.on = false;
            }
            ls.rows[i].on = true;
        }
        _ => return,
    }
    let _ = InvalidateRect(Some(h), None, false);
    SendMessageW(
        ls.parent,
        WM_COMMAND,
        Some(WPARAM(ID_LIST as usize)),
        Some(LPARAM(h.0 as isize)),
    );
}

unsafe fn list_focus(h: HWND, ls: &mut ListState, i: usize) {
    ls.focus = i;
    let mut rc = RECT::default();
    let _ = GetClientRect(h, &mut rc);
    let rh = row_h(dpi_of(h));
    ls.top = ls.top.min(i as i32 * rh).max((i as i32 + 1) * rh - (rc.bottom - 2));
    list_scroll(h, ls);
    let _ = InvalidateRect(Some(h), None, false);
}

unsafe extern "system" fn list_proc(h: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_NCCREATE {
        let cs = &*(lparam.0 as *const CREATESTRUCTW);
        SetWindowLongPtrW(h, GWLP_USERDATA, cs.lpCreateParams as isize);
        return DefWindowProcW(h, msg, wparam, lparam);
    }
    let ls = list_state(h);
    if ls.is_null() {
        return DefWindowProcW(h, msg, wparam, lparam);
    }
    let ls = &mut *ls;
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            list_paint(h, ls);
            LRESULT(0)
        }
        WM_SIZE => {
            list_scroll(h, ls);
            LRESULT(0)
        }
        WM_GETDLGCODE => LRESULT(DLGC_WANTARROWS as isize),
        WM_SETFOCUS | WM_KILLFOCUS => {
            let _ = InvalidateRect(Some(h), None, false);
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let _ = SetFocus(Some(h));
            let y = (lparam.0 >> 16) as i16 as i32;
            let i = (y - 1 + ls.top).max(0) / row_h(dpi_of(h));
            if (i as usize) < ls.rows.len() && ls.rows[i as usize].kind != Kind::Header {
                list_focus(h, ls, i as usize);
                list_set(h, ls, i as usize);
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let lines = (wparam.0 >> 16) as i16 as i32 / 120;
            ls.top -= lines * 3 * row_h(dpi_of(h));
            list_scroll(h, ls);
            let _ = InvalidateRect(Some(h), None, false);
            LRESULT(0)
        }
        WM_VSCROLL => {
            let mut si = SCROLLINFO {
                cbSize: size_of::<SCROLLINFO>() as u32,
                fMask: SIF_ALL,
                ..Default::default()
            };
            let _ = GetScrollInfo(h, SB_VERT, &mut si);
            let rh = row_h(dpi_of(h));
            ls.top = match SCROLLBAR_COMMAND((wparam.0 & 0xFFFF) as i32) {
                SB_LINEUP => ls.top - rh,
                SB_LINEDOWN => ls.top + rh,
                SB_PAGEUP => ls.top - si.nPage as i32,
                SB_PAGEDOWN => ls.top + si.nPage as i32,
                SB_THUMBTRACK | SB_THUMBPOSITION => si.nTrackPos,
                _ => ls.top,
            };
            list_scroll(h, ls);
            let _ = InvalidateRect(Some(h), None, false);
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let vk = VIRTUAL_KEY(wparam.0 as u16);
            let n = ls.rows.len();
            let step = |from: usize, down: bool| -> Option<usize> {
                let order: Vec<usize> = if down {
                    (from + 1..n).collect()
                } else {
                    (0..from).rev().collect()
                };
                order.into_iter().find(|&i| ls.rows[i].kind != Kind::Header)
            };
            let target = match vk {
                VK_DOWN | VK_RIGHT => step(ls.focus, true),
                VK_UP | VK_LEFT => step(ls.focus, false),
                VK_HOME => (0..n).find(|&i| ls.rows[i].kind != Kind::Header),
                VK_END => step(n, false),
                VK_SPACE => {
                    list_set(h, ls, ls.focus);
                    return LRESULT(0);
                }
                _ => None,
            };
            if let Some(i) = target {
                let radio_move = matches!((ls.rows[ls.focus].kind, ls.rows[i].kind), (Kind::Radio(a), Kind::Radio(b)) if a == b);
                list_focus(h, ls, i);
                if radio_move {
                    list_set(h, ls, i);
                }
            }
            LRESULT(0)
        }
        WM_NCDESTROY => {
            SetWindowLongPtrW(h, GWLP_USERDATA, 0);
            drop(Box::from_raw(ls as *mut ListState));
            DefWindowProcW(h, msg, wparam, lparam)
        }
        _ => DefWindowProcW(h, msg, wparam, lparam),
    }
}

// ---- the dialog -----------------------------------------------------------------------------------------

struct State {
    app: *mut App,
    theme: Theme,
    fonts: Fonts,
    /// The dialog's own UI font (the same as `fonts.ui`), deleted when it closes or a DPI change replaces it.
    own_ui: HFONT,
    bg: HBRUSH,
    field: HBRUSH,
    hw: Vec<HWND>,
    on: Vec<bool>,
    list: *mut ListState,
    /// The start entry Home and This PC leave out: the profile's own folder.
    start_other: Option<String>,
    page: usize,
    ok: HWND,
    cancel: HWND,
    apply: HWND,
    dirty: bool,
    ready: bool,
    done: bool,
    /// Restore defaults was pressed on the View page: `expand_to_folder` follows Explorer's setting again.
    expand_restored: bool,
    /// Where the content is scrolled to: a work area smaller than the dialog shows part of it.
    scroll: crate::fit::Scroll,
}

unsafe fn page_origin(dpi: i32) -> (i32, i32) {
    (PAGE.0 * dpi / 96, PAGE.1 * dpi / 96)
}

/// The size the dialog's content is laid out in: `CLIENT` at `dpi`, or the client area where that is larger.
unsafe fn extent(hwnd: HWND, dpi: i32) -> (i32, i32) {
    let mut rc = RECT::default();
    let _ = GetClientRect(hwnd, &mut rc);
    (
        (CLIENT.0 * dpi / 96).max(rc.right),
        (CLIENT.1 * dpi / 96).max(rc.bottom),
    )
}

struct Frame {
    top: i32,
    bottom: i32,
    buttons: [(i32, i32, i32, i32); 3],
}

unsafe fn frame(hwnd: HWND, st: &State) -> Frame {
    let mut rc = RECT::default();
    let _ = GetClientRect(hwnd, &mut rc);
    let dpi = GetDpiForWindow(hwnd);
    let d = |n: i32| n * dpi as i32 / 96;
    let (pad, gap, h) = (d(12), d(8), theme::band(32, 10, dpi));
    let dc = GetDC(Some(hwnd));
    let widths = ["fo.ok", "fo.cancel", "fo.apply"]
        .map(|k| d(96).max(text_width(dc, st.fonts.ui, loc(k)) + d(24)));
    ReleaseDC(Some(hwnd), dc);
    let mut buttons = [(0, 0, 0, 0); 3];
    let (mut x, mut y) = (rc.right - pad, rc.bottom - pad - h);
    for i in (0..3).rev() {
        let w = widths[i].min((rc.right - 2 * pad).max(1));
        if i != 2 && x - w < pad {
            x = rc.right - pad;
            y -= h + gap;
        }
        buttons[i] = (x - w, y, w, h);
        x -= w + gap;
    }
    let top = page_origin(dpi_of(hwnd)).1;
    if y - pad < top + ROW * dpi_of(hwnd) / 96 {
        let shift = CLIENT.1 * dpi_of(hwnd) / 96 - rc.bottom - st.scroll.y;
        for b in &mut buttons {
            b.1 += shift;
        }
        return Frame {
            top: 0,
            bottom: 0,
            buttons,
        };
    }
    Frame {
        top,
        bottom: rc.bottom - y + pad,
        buttons,
    }
}

unsafe fn fit_page(hwnd: HWND, st: &mut State) {
    let dpi = dpi_of(hwnd);
    let f = frame(hwnd, st);
    let end = CTLS
        .iter()
        .filter(|c| c.page == st.page)
        .map(|c| c.r.1 + c.r.3)
        .max()
        .unwrap_or(0);
    let height = if f.top == 0 { CLIENT.1 } else { end + 16 };
    st.scroll.fit_page(
        hwnd,
        (CLIENT.0 * dpi / 96, height * dpi / 96),
        f.top + f.bottom,
    );
}

unsafe fn place(hwnd: HWND, st: &State) {
    let dpi = dpi_of(hwnd);
    let f = frame(hwnd, st);
    let mut client = RECT::default();
    let _ = GetClientRect(hwnd, &mut client);
    let s = |v: i32| v * dpi / 96;
    let (ox, oy) = page_origin(dpi);
    let (ox, oy) = (ox - st.scroll.x, oy - st.scroll.y);
    let eh = st.theme.font_size * dpi / 72 * 4 / 3 + s(4);
    for (i, ctl) in CTLS.iter().enumerate() {
        let h = st.hw[i];
        if h.0.is_null() {
            continue;
        }
        let r = pos(ctl.r, dpi);
        let (x, y, w, hh) = (ox + r.left, oy + r.top, r.right - r.left, r.bottom - r.top);
        let _ = match ctl.kind {
            Kind::Edit => MoveWindow(h, x + s(8), y + (hh - eh) / 2, w - s(16), eh, true),
            Kind::Combo => MoveWindow(h, x, y, w, hh + DROP_ROWS * s(COMBO_ROW), true),
            _ => MoveWindow(h, x, y, w, hh, true),
        };
        // The child keeps its full rect for keyboard navigation, clipped to the scrolling page.
        let mut r = RECT::default();
        let _ = GetWindowRect(h, &mut r);
        let mut origin = POINT::default();
        let _ = ClientToScreen(hwnd, &mut origin);
        let y = r.top - origin.y;
        let height = r.bottom - r.top;
        let top = (f.top - y).clamp(0, height);
        let bottom = (client.bottom - f.bottom - y).clamp(top, height);
        let region = if top == 0 && bottom == height {
            HRGN::default()
        } else {
            CreateRectRgn(0, top, r.right - r.left, bottom)
        };
        if SetWindowRgn(h, Some(region), true) == 0 && !region.is_invalid() {
            let _ = DeleteObject(region.into());
        }
    }
    for (h, (x, y, w, height)) in [st.ok, st.cancel, st.apply].into_iter().zip(f.buttons) {
        let _ = MoveWindow(h, x, y, w, height, true);
    }
}

unsafe fn create_children(hwnd: HWND, st: &mut State) {
    let hinst = GetModuleHandleW(None).map(Into::into).unwrap_or_default();
    let dark = st.theme.dark;
    let mk = |class: PCWSTR, text: &str, style: u32, id: i32, param: *const c_void| {
        let h = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class,
            &HSTRING::from(text),
            WS_CHILD | WINDOW_STYLE(style),
            0,
            0,
            0,
            0,
            Some(hwnd),
            Some(HMENU(id as usize as *mut c_void)),
            Some(hinst),
            if param.is_null() { None } else { Some(param) },
        )
        .unwrap_or_default();
        SendMessageW(
            h,
            WM_SETFONT,
            Some(WPARAM(st.fonts.ui.0 as usize)),
            Some(LPARAM(1)),
        );
        h
    };
    let tab = WS_TABSTOP.0;
    for (i, ctl) in CTLS.iter().enumerate() {
        st.hw[i] = match ctl.kind {
            // Real check and radio buttons, so a screen reader hears what they are and whether they are on; they are
            // painted here all the same (NM_CUSTOMDRAW, `draw_check`). Not the auto kinds: WM_COMMAND keeps the state.
            Kind::Check => mk(
                w!("BUTTON"),
                loc(ctl.text),
                tab | BS_CHECKBOX as u32,
                ctl.id,
                std::ptr::null(),
            ),
            Kind::Radio(_) => mk(
                w!("BUTTON"),
                loc(ctl.text),
                tab | BS_RADIOBUTTON as u32,
                ctl.id,
                std::ptr::null(),
            ),
            Kind::Push => mk(
                w!("BUTTON"),
                loc(ctl.text),
                tab | BS_OWNERDRAW as u32,
                ctl.id,
                std::ptr::null(),
            ),
            Kind::Edit => {
                let h = mk(
                    w!("EDIT"),
                    "",
                    tab | ES_AUTOHSCROLL as u32 | ES_NUMBER as u32,
                    ctl.id,
                    std::ptr::null(),
                );
                crate::edit::attach(h);
                name_after_label(h, i);
                h
            }
            Kind::Combo => {
                let style =
                    WS_VSCROLL.0 | (CBS_DROPDOWNLIST | CBS_OWNERDRAWFIXED | CBS_HASSTRINGS) as u32;
                let h = mk(w!("COMBOBOX"), "", tab | style, ctl.id, std::ptr::null());
                if dark {
                    let _ = SetWindowTheme(h, w!("DarkMode_CFD"), w!("Combobox"));
                }
                name_after_label(h, i);
                h
            }
            Kind::List => {
                let ls = Box::new(ListState {
                    theme: st.theme.clone(),
                    fonts: Fonts {
                        ui: st.fonts.ui,
                        glyphs: st.fonts.glyphs,
                    },
                    rows: list_rows(),
                    top: 0,
                    focus: 2,
                    parent: hwnd,
                });
                let p = Box::into_raw(ls);
                st.list = p;
                let h = mk(
                    w!("RexOptList"),
                    "",
                    tab | WS_VSCROLL.0,
                    ctl.id,
                    p as *const c_void,
                );
                if dark {
                    let _ = SetWindowTheme(h, w!("DarkMode_Explorer"), PCWSTR::null());
                }
                h
            }
            _ => HWND::default(),
        };
    }
    st.ok = mk(
        w!("BUTTON"),
        loc("fo.ok"),
        tab | BS_OWNERDRAW as u32,
        IDOK.0,
        std::ptr::null(),
    );
    st.cancel = mk(
        w!("BUTTON"),
        loc("fo.cancel"),
        tab | BS_OWNERDRAW as u32,
        IDCANCEL.0,
        std::ptr::null(),
    );
    st.apply = mk(
        w!("BUTTON"),
        loc("fo.apply"),
        tab | BS_OWNERDRAW as u32 | WS_DISABLED.0,
        ID_APPLY,
        std::ptr::null(),
    );
    for h in [st.ok, st.cancel, st.apply] {
        let _ = ShowWindow(h, SW_SHOW);
    }
    // The views of a folder type come from the folder the dialog was opened on: Home, a search or an archive has none.
    let _ = EnableWindow(
        st.hw[at(ID_APPLY_FOLDERS)],
        nav::view_kind(st.app).is_some(),
    );
}

/// Names a box for screen readers after the painted label before it in `CTLS` (the label is not a window).
fn name_after_label(h: HWND, i: usize) {
    if let Some(label) = CTLS[..i].iter().rev().find(|c| c.kind == Kind::Label) {
        let _ = rexplorer_core::access::set_name(h, loc(label.text).trim_end_matches(':'));
    }
}

/// Tells the button of control `i` (a check box or a radio) its state, which is what a screen reader asks it for.
unsafe fn sync_check(st: &State, i: usize) {
    let h = st.hw[i];
    SendMessageW(h, BM_SETCHECK, Some(WPARAM(st.on[i] as usize)), None);
    // BM_SETCHECK takes the tab stop from a radio button that is off; every option here stays a tab stop.
    SetWindowLongPtrW(
        h,
        GWL_STYLE,
        GetWindowLongPtrW(h, GWL_STYLE) | WS_TABSTOP.0 as isize,
    );
}

unsafe fn show_page(st: &mut State, page: usize) {
    st.page = page;
    for (i, ctl) in CTLS.iter().enumerate() {
        if !st.hw[i].0.is_null() {
            let _ = ShowWindow(st.hw[i], if ctl.page == page { SW_SHOW } else { SW_HIDE });
        }
    }
    let parent = GetParent(st.ok).unwrap_or_default();
    st.scroll.y = 0;
    fit_page(parent, st);
    place(parent, st);
    let _ = InvalidateRect(Some(parent), None, true);
    if let Some(i) = CTLS.iter().position(|c| {
        c.page == page
            && !matches!(c.kind, Kind::Header | Kind::Label | Kind::Hint)
            && (c.kind != Kind::Push)
    }) {
        let _ = SetFocus(Some(st.hw[i]));
    }
}

unsafe fn get_on(st: &State, id: i32) -> bool {
    match st.list.as_ref().and_then(|l| l.rows.iter().find(|r| r.id == id)) {
        Some(r) => r.on,
        None => st.on[at(id)],
    }
}

unsafe fn set_on(st: &mut State, id: i32, on: bool) {
    if let Some(r) = st.list.as_mut().and_then(|l| l.rows.iter_mut().find(|r| r.id == id)) {
        r.on = on;
        return;
    }
    st.on[at(id)] = on;
    sync_check(st, at(id));
}

unsafe fn number(h: HWND, old: u32) -> u32 {
    let mut buf = vec![0u16; GetWindowTextLengthW(h) as usize + 1];
    let n = GetWindowTextW(h, &mut buf) as usize;
    String::from_utf16_lossy(&buf[..n]).trim().parse().unwrap_or(old)
}

/// Sets the controls of `page` (every page for None) from `p`.
unsafe fn load(st: &mut State, p: &Profile, page: Option<usize>) {
    let want = |pg: usize| page.is_none_or(|x| x == pg);
    if want(0) {
        let combo = st.hw[at(ID_START)];
        SendMessageW(combo, CB_RESETCONTENT, None, None);
        let mut entries = vec![loc("fo.start_home").to_string(), loc("side.this_pc").to_string()];
        if let Some(o) = &st.start_other {
            entries.push(o.clone());
        }
        for e in &entries {
            SendMessageW(
                combo,
                CB_ADDSTRING,
                None,
                Some(LPARAM(HSTRING::from(e.as_str()).as_ptr() as isize)),
            );
        }
        let sel = if p.start.eq_ignore_ascii_case(HOME_START) {
            0
        } else if p.start.eq_ignore_ascii_case(THIS_PC) {
            1
        } else {
            entries.len() - 1
        };
        SendMessageW(combo, CB_SETCURSEL, Some(WPARAM(sel)), None);
        let dpi = dpi_of(combo) as isize;
        SendMessageW(
            combo,
            CB_SETITEMHEIGHT,
            Some(WPARAM(usize::MAX)),
            Some(LPARAM(20 * dpi / 96)),
        );
        SendMessageW(
            combo,
            CB_SETITEMHEIGHT,
            Some(WPARAM(0)),
            Some(LPARAM(COMBO_ROW as isize * dpi / 96)),
        );
        let always = p.underline_titles == "always";
        for (id, on) in [
            (ID_SINGLE, p.single_click),
            (ID_DOUBLE, !p.single_click),
            (ID_UL_ALWAYS, always),
            (ID_UL_HOVER, !always),
            (ID_RECENT, p.show_recent),
            (ID_FREQ, p.show_frequent),
            (ID_CLOUD, p.show_cloud_files),
            (ID_RESTORE_TABS, p.restore_tabs),
            (ID_WIN_E_WINDOW, p.win_e_window),
            (ID_UPDATES, p.check_updates),
        ] {
            set_on(st, id, on);
        }
    }
    if want(1) {
        for (id, on) in [
            (ID_HIDDEN_SHOW, p.show_hidden),
            (ID_HIDDEN_HIDE, !p.show_hidden),
            (ID_EXT, !p.show_extensions),
            (ID_STATUS, p.show_status),
            (ID_PREVIEW, p.preview_handlers),
            (ID_CHECKS, p.item_checkboxes),
            (ID_PROTECTED, !p.show_protected),
            (ID_NO_THUMBS, p.never_thumbnails),
            (ID_COMPACT, p.compact_view),
            (ID_FULL_PATH, p.full_path_title),
            (ID_TIPS, p.item_tips),
            (ID_VERIFY, p.verify_copies),
            (ID_EXPAND, expand_to_folder(p)),
        ] {
            set_on(st, id, on);
        }
        if let Some(l) = st.list.as_mut() {
            let checked = if p.show_hidden {
                ID_HIDDEN_SHOW
            } else {
                ID_HIDDEN_HIDE
            };
            l.focus = l.rows.iter().position(|r| r.id == checked).unwrap_or(l.focus);
        }
        for (id, ms) in [(ID_SEARCH_DELAY, p.search_delay_ms), (ID_HOVER_DELAY, p.hover_preview_ms)]
        {
            let _ = SetWindowTextW(st.hw[at(id)], &HSTRING::from(ms.to_string()));
        }
    }
    if want(2) {
        set_on(st, ID_SYSTEM, p.search_system);
        set_on(st, ID_ARCHIVES, p.search_archives);
        set_on(st, ID_CONTENTS, p.search_contents);
    }
}

/// The profile the controls describe, on top of the current one.
unsafe fn profile_of(st: &State, base: &Profile) -> Profile {
    let sel = SendMessageW(st.hw[at(ID_START)], CB_GETCURSEL, None, None).0;
    let start = match sel {
        0 => HOME_START.to_string(),
        1 => THIS_PC.to_string(),
        _ => st.start_other.clone().unwrap_or_else(|| base.start.clone()),
    };
    let delay = |id: i32, old: u32, lo: u32, hi: u32| {
        let ms = number(st.hw[at(id)], old).clamp(lo, hi);
        let _ = SetWindowTextW(st.hw[at(id)], &HSTRING::from(ms.to_string()));
        ms
    };
    Profile {
        start,
        single_click: get_on(st, ID_SINGLE),
        underline_titles: if get_on(st, ID_UL_ALWAYS) {
            "always"
        } else {
            "hover"
        }
        .into(),
        show_recent: get_on(st, ID_RECENT),
        show_frequent: get_on(st, ID_FREQ),
        show_cloud_files: get_on(st, ID_CLOUD),
        restore_tabs: get_on(st, ID_RESTORE_TABS),
        win_e_window: get_on(st, ID_WIN_E_WINDOW),
        check_updates: get_on(st, ID_UPDATES),
        show_hidden: get_on(st, ID_HIDDEN_SHOW),
        show_extensions: !get_on(st, ID_EXT),
        show_status: get_on(st, ID_STATUS),
        preview_handlers: get_on(st, ID_PREVIEW),
        item_checkboxes: get_on(st, ID_CHECKS),
        show_protected: !get_on(st, ID_PROTECTED),
        never_thumbnails: get_on(st, ID_NO_THUMBS),
        compact_view: get_on(st, ID_COMPACT),
        density: base.density.clone(),
        full_path_title: get_on(st, ID_FULL_PATH),
        item_tips: get_on(st, ID_TIPS),
        verify_copies: get_on(st, ID_VERIFY),
        expand_to_folder: expand_choice(
            base.expand_to_folder,
            st.expand_restored,
            rexplorer_core::import_explorer::expand_to_open_folder(),
            get_on(st, ID_EXPAND),
        ),
        search_delay_ms: delay(ID_SEARCH_DELAY, base.search_delay_ms, 50, 5000),
        hover_preview_ms: delay(ID_HOVER_DELAY, base.hover_preview_ms, 200, 10000),
        search_system: get_on(st, ID_SYSTEM),
        search_archives: get_on(st, ID_ARCHIVES),
        search_contents: get_on(st, ID_CONTENTS),
        ..base.clone()
    }
}

/// Whether the folder tree expands to the open folder: the profile's choice, else Explorer's.
fn expand_to_folder(p: &Profile) -> bool {
    p.expand_to_folder
        .unwrap_or_else(rexplorer_core::import_explorer::expand_to_open_folder)
}

/// The profile's `expand_to_folder` once the box reads `on`: unset follows Explorer's own setting (`explorer`), and
/// stays unset while the box agrees with it. `restored`: Restore defaults was pressed, which unsets it.
fn expand_choice(old: Option<bool>, restored: bool, explorer: bool, on: bool) -> Option<bool> {
    if (old.is_none() || restored) && on == explorer {
        None
    } else {
        Some(on)
    }
}

/// The underline choices only matter while single click is on.
unsafe fn sync_enabled(st: &State) {
    let single = get_on(st, ID_SINGLE);
    for id in [ID_UL_ALWAYS, ID_UL_HOVER] {
        let h = st.hw[at(id)];
        let _ = EnableWindow(h, single);
        let _ = InvalidateRect(Some(h), None, false);
    }
}

unsafe fn mark_dirty(st: &mut State) {
    if st.ready && !st.dirty {
        st.dirty = true;
        let _ = EnableWindow(st.apply, true);
        let _ = InvalidateRect(Some(st.apply), None, false);
    }
}

unsafe fn apply(st: &mut State) {
    let new = profile_of(st, &(*st.app).profile);
    apply_profile(st.app, new);
    st.dirty = false;
    let _ = EnableWindow(st.apply, false);
    let _ = InvalidateRect(Some(st.apply), None, false);
}

/// Dialog accent pills: OK is the accent, the rest sit on a background-colored field with a frame.
unsafe fn draw_push(st: &State, di: &DRAWITEMSTRUCT) {
    let t = &st.theme;
    let id = di.CtlID as i32;
    let dpi = dpi_of(di.hwndItem);
    let primary = id == IDOK.0;
    let disabled = di.itemState.0 & ODS_DISABLED.0 != 0;
    let outside = if CTLS[at(id)].id == id {
        t.surface
    } else {
        t.background
    };
    let pressed = di.itemState.0 & ODS_SELECTED.0 != 0;
    // The keyboard focus shows once the keyboard is in use (ODS_NOFOCUSRECT clear).
    let focus =
        di.itemState.0 & ODS_FOCUS.0 != 0 && di.itemState.0 & 0x0200 /* ODS_NOFOCUSRECT */ == 0;
    let radius = 6 * dpi / 96;
    let (border, fill) = if primary && !disabled {
        let a = theme::primary_fill(t, false, pressed);
        (a, a)
    } else {
        (
            if disabled {
                theme::disabled_ink(t)
            } else {
                theme::field_edge(t)
            },
            if pressed {
                theme::pressed(t)
            } else {
                t.background
            },
        )
    };
    let dc = di.hDC;
    solid(dc, &di.rcItem, outside);
    let mut buf = [0u16; 64];
    let n = GetWindowTextW(di.hwndItem, &mut buf) as usize;
    let label = String::from_utf16_lossy(&buf[..n]);
    let mut r = di.rcItem;
    // One pixel in: the outline includes its right and bottom edge.
    let inner = RECT {
        right: r.right - 1,
        bottom: r.bottom - 1,
        ..r
    };
    if let Some(c) = theme::contrast_button(dc, &inner, t, pressed, focus, disabled, radius) {
        text(
            dc,
            st.fonts.ui,
            c,
            &label,
            &mut r,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
        );
        return;
    }
    field(dc, &di.rcItem, border, fill, radius);
    if focus && primary && !disabled {
        let k = (2 * dpi / 96).max(1);
        theme::outline_round(
            dc,
            &RECT {
                left: inner.left + k,
                top: inner.top + k,
                right: inner.right - k,
                bottom: inner.bottom - k,
            },
            theme::on_accent(t),
            (radius - k).max(0),
            k,
        );
    } else if focus {
        theme::focus_ring(dc, &inner, t, fill, radius, dpi as u32);
    }
    let color = if primary && !disabled {
        theme::on_accent(t)
    } else if disabled {
        theme::disabled_ink(t)
    } else {
        t.text
    };
    text(
        dc,
        st.fonts.ui,
        color,
        &label,
        &mut r,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE,
    );
}

/// The start combo's field and its drop-down rows; a long custom path is shortened in the middle.
unsafe fn draw_combo(st: &State, di: &DRAWITEMSTRUCT) {
    let t = &st.theme;
    let dpi = dpi_of(di.hwndItem);
    let row = di.itemState.0 & ODS_COMBOBOXEDIT.0 == 0;
    let hot = row && di.itemState.0 & ODS_SELECTED.0 != 0;
    let focused = !row && di.itemState.0 & ODS_FOCUS.0 != 0;
    solid(
        di.hDC,
        &di.rcItem,
        if hot || focused {
            t.selection
        } else {
            t.background
        },
    );
    if di.itemID == u32::MAX {
        return;
    }
    let n = SendMessageW(
        di.hwndItem,
        CB_GETLBTEXTLEN,
        Some(WPARAM(di.itemID as usize)),
        None,
    )
    .0
    .max(0) as usize;
    let mut buf = vec![0u16; n + 1];
    SendMessageW(
        di.hwndItem,
        CB_GETLBTEXT,
        Some(WPARAM(di.itemID as usize)),
        Some(LPARAM(buf.as_mut_ptr() as isize)),
    );
    let label = String::from_utf16_lossy(&buf[..n]);
    let pad = if row { 10 } else { 4 } * dpi / 96;
    let mut r = RECT {
        left: di.rcItem.left + pad,
        right: di.rcItem.right - 4 * dpi / 96,
        ..di.rcItem
    };
    let ink = if hot || focused {
        theme::on_selection(t, t.text)
    } else {
        t.text
    };
    text(
        di.hDC,
        st.fonts.ui,
        ink,
        &label,
        &mut r,
        DT_VCENTER | DT_SINGLELINE | DT_PATH_ELLIPSIS,
    );
}

unsafe fn draw_item(st: &State, di: &DRAWITEMSTRUCT) {
    if di.CtlType == ODT_COMBOBOX {
        draw_combo(st, di);
    } else {
        draw_push(st, di);
    }
}

/// Paints the check box or radio button of control `i` whole, in place of the system's drawing.
unsafe fn draw_check(st: &State, i: usize, cd: &NMCUSTOMDRAW) {
    let h = cd.hdr.hwndFrom;
    solid(cd.hdc, &cd.rc, st.theme.surface);
    let mut buf = [0u16; 128];
    let n = GetWindowTextW(h, &mut buf) as usize;
    let label = String::from_utf16_lossy(&buf[..n]);
    let (enabled, focus) = (
        cd.uItemState.0 & CDIS_DISABLED.0 == 0,
        cd.uItemState.0 & CDIS_FOCUS.0 != 0,
    );
    draw_option(
        cd.hdc,
        &cd.rc,
        CTLS[i].kind,
        st.on[i],
        enabled,
        focus,
        &label,
        &st.theme,
        &st.fonts,
        dpi_of(h),
        st.theme.surface,
    );
}

fn tab_rect(i: usize, dpi: i32) -> RECT {
    pos((TAB.0 + i as i32 * TAB.2, TAB.1, TAB.2, TAB.3), dpi)
}

unsafe fn paint_background(hwnd: HWND, dc: HDC, st: &State) {
    let (t, dpi) = (&st.theme, dpi_of(hwnd));
    let (cw, ch) = extent(hwnd, dpi);
    let rc = RECT {
        left: 0,
        top: 0,
        right: cw,
        bottom: ch,
    };
    solid(dc, &rc, t.background);
    let line = line_color(t);
    let mut page = pos(PAGE, dpi);
    let f = frame(hwnd, st);
    let mut client = RECT::default();
    let _ = GetClientRect(hwnd, &mut client);
    if f.top != 0 {
        page.bottom = client.bottom - f.bottom;
    }
    solid(dc, &page, line);
    solid(
        dc,
        &RECT {
            left: page.left + 1,
            top: page.top + 1,
            right: page.right - 1,
            bottom: page.bottom - 1,
        },
        t.surface,
    );
    for (i, name) in PAGES.iter().enumerate() {
        let r = tab_rect(i, dpi);
        let mut tr = r;
        if i == st.page {
            let body = RECT {
                bottom: r.bottom + 1,
                ..r
            };
            solid(dc, &body, line);
            solid(
                dc,
                &RECT {
                    left: r.left + 1,
                    top: r.top + 1,
                    right: r.right - 1,
                    bottom: r.bottom + 1,
                },
                t.surface,
            );
            solid(
                dc,
                &RECT {
                    left: r.left,
                    top: r.top,
                    right: r.right,
                    bottom: r.top + 2 * dpi / 96,
                },
                t.accent,
            );
            text(
                dc,
                st.fonts.ui,
                t.text,
                loc(name),
                &mut tr,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE,
            );
        } else {
            text(
                dc,
                st.fonts.ui,
                t.secondary_text,
                loc(name),
                &mut tr,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE,
            );
        }
    }
    let (ox, oy) = page_origin(dpi);
    let oy = oy - if f.top == 0 { 0 } else { st.scroll.y };
    let _ = IntersectClipRect(
        dc,
        page.left + 1,
        page.top + 1,
        page.right - 1,
        page.bottom - 1,
    );
    for ctl in CTLS.iter().filter(|c| c.page == st.page) {
        let mut r = pos(ctl.r, dpi);
        r = RECT {
            left: r.left + ox,
            top: r.top + oy,
            right: r.right + ox,
            bottom: r.bottom + oy,
        };
        match ctl.kind {
            Kind::Header => {
                let mut tr = r;
                text(
                    dc,
                    st.fonts.ui,
                    t.text,
                    loc(ctl.text),
                    &mut tr,
                    DT_VCENTER | DT_SINGLELINE,
                );
                let x = r.left + text_width(dc, st.fonts.ui, loc(ctl.text)) + 8 * dpi / 96;
                solid(
                    dc,
                    &RECT {
                        left: x,
                        top: (r.top + r.bottom) / 2,
                        right: r.right,
                        bottom: (r.top + r.bottom) / 2 + 1,
                    },
                    line,
                );
            }
            Kind::Label => {
                let mut tr = r;
                text(
                    dc,
                    st.fonts.ui,
                    t.text,
                    loc(ctl.text),
                    &mut tr,
                    DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
                );
            }
            Kind::Hint => {
                let mut tr = r;
                let flags = if r.bottom - r.top > 30 * dpi / 96 {
                    DT_WORDBREAK
                } else {
                    DT_VCENTER | DT_SINGLELINE
                };
                text(
                    dc,
                    st.fonts.ui,
                    t.secondary_text,
                    loc(ctl.text),
                    &mut tr,
                    flags,
                );
            }
            Kind::Edit => {
                let (border, fill) = field_colors(t);
                field(dc, &r, border, fill, 4 * dpi / 96);
            }
            _ => {}
        }
    }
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
            if !st.ok.0.is_null() {
                fit_page(hwnd, st);
                place(hwnd, st);
            }
            LRESULT(0)
        }
        WM_VSCROLL | WM_HSCROLL | WM_MOUSEWHEEL => {
            if st.scroll.on_message(hwnd, msg, wparam, ROW * dpi_of(hwnd) / 96) {
                place(hwnd, st);
                let _ = InvalidateRect(Some(hwnd), None, true);
            }
            LRESULT(0)
        }
        // Moved to a monitor of another scale: sized for it again, inside its work area (WM_SIZE lays the controls
        // out again).
        WM_DPICHANGED => {
            // The fonts were sized for the previous monitor: make both again for this one.
            let dpi = (wparam.0 & 0xFFFF) as u32;
            let (ui, glyphs) = (
                theme::ui_font(&st.theme, dpi),
                theme::icon_font(theme::text_dpi(dpi), 16),
            );
            for &h in st.hw.iter().chain([&st.ok, &st.cancel, &st.apply]).filter(|h| !h.0.is_null())
            {
                SendMessageW(h, WM_SETFONT, Some(WPARAM(ui.0 as usize)), Some(LPARAM(1)));
            }
            if !st.list.is_null() {
                (*st.list).fonts = Fonts { ui, glyphs };
            }
            for old in [st.own_ui, st.fonts.glyphs].into_iter().filter(|f| !f.is_invalid()) {
                let _ = DeleteObject(old.into());
            }
            (st.own_ui, st.fonts) = (ui, Fonts { ui, glyphs });
            let text_dpi = theme::text_dpi(dpi) as i32;
            let r = crate::fit::window_rect(
                (CLIENT.0 * text_dpi / 96, CLIENT.1 * text_dpi / 96),
                STYLE,
                dpi,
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
            // The whole content is painted, and the part scrolled to is copied.
            // shortcut: a bitmap the size of the content on every erase (29 MB at 250 % scale and Text size 225 %),
            // paint only the client area through a shifted origin if scrolling ever stutters.
            let dc = HDC(wparam.0 as *mut c_void);
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            let (cw, ch) = extent(hwnd, dpi_of(hwnd));
            let mem = CreateCompatibleDC(Some(dc));
            let bmp = CreateCompatibleBitmap(dc, cw, ch);
            let old = SelectObject(mem, bmp.into());
            crate::rtl::match_dc(mem, dc);
            paint_background(hwnd, mem, st);
            let sy = if frame(hwnd, st).top == 0 {
                st.scroll.y
            } else {
                0
            };
            let _ = BitBlt(
                dc,
                0,
                0,
                rc.right,
                rc.bottom,
                Some(mem),
                st.scroll.x,
                sy,
                SRCCOPY,
            );
            SelectObject(mem, old);
            let _ = DeleteObject(bmp.into());
            let _ = DeleteDC(mem);
            LRESULT(1)
        }
        WM_LBUTTONDOWN => {
            let (x, y) = (
                lparam.0 as i16 as i32 + st.scroll.x,
                (lparam.0 >> 16) as i16 as i32
                    + if frame(hwnd, st).top == 0 {
                        st.scroll.y
                    } else {
                        0
                    },
            );
            let dpi = dpi_of(hwnd);
            if let Some(i) = (0..PAGES.len()).find(|&i| {
                let r = tab_rect(i, dpi);
                x >= r.left && x < r.right && y >= r.top && y < r.bottom
            }) && i != st.page
            {
                show_page(st, i);
            }
            LRESULT(0)
        }
        WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX | WM_CTLCOLORSTATIC => {
            let hdc = HDC(wparam.0 as *mut c_void);
            SetTextColor(hdc, COLORREF(st.theme.text));
            SetBkColor(hdc, COLORREF(st.theme.background));
            LRESULT(st.field.0 as isize)
        }
        WM_DRAWITEM => {
            draw_item(st, &*(lparam.0 as *const DRAWITEMSTRUCT));
            LRESULT(1)
        }
        WM_NOTIFY => {
            let hdr = &*(lparam.0 as *const NMHDR);
            let option = st
                .hw
                .iter()
                .position(|&h| h == hdr.hwndFrom && !h.0.is_null())
                .filter(|&i| matches!(CTLS[i].kind, Kind::Check | Kind::Radio(_)));
            if let Some(i) = option.filter(|_| hdr.code == NM_CUSTOMDRAW) {
                let cd = &*(lparam.0 as *const NMCUSTOMDRAW);
                if cd.dwDrawStage == CDDS_PREPAINT {
                    draw_check(st, i, cd);
                    return LRESULT(CDRF_SKIPDEFAULT as isize);
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        // IsDialogMessageW asks this to find the Enter button; without it Enter does nothing in a plain window.
        DM_GETDEFID => LRESULT((DC_HASDEFID << 16) | IDOK.0 as isize),
        WM_COMMAND => {
            let (id, code) = (
                (wparam.0 & 0xFFFF) as i32,
                ((wparam.0 >> 16) & 0xFFFF) as u32,
            );
            let i = at(id);
            match id {
                x if x == IDOK.0 => {
                    if st.dirty {
                        apply(st);
                    }
                    st.done = true;
                }
                x if x == IDCANCEL.0 => st.done = true,
                ID_APPLY => apply(st),
                ID_LIST => {
                    sync_enabled(st);
                    mark_dirty(st);
                }
                ID_CLEAR => {
                    (*st.app).recent.clear();
                    (*st.app).recent.save();
                    (*st.app).searches.clear();
                    (*st.app).searches.save();
                    home::clear_hidden();
                    // The rows Delete took off Home come back now.
                    if nav::listing(st.app).is_some_and(nav::is_home) {
                        nav::refresh(st.app);
                    }
                    // A disabled window cannot keep the focus: hand it on first or the dialog loses its keyboard.
                    // WM_NEXTDLGCTL would do nothing: this is a plain window, not DefDlgProc's.
                    if let Ok(next) = GetNextDlgTabItem(hwnd, Some(st.hw[i]), false) {
                        let _ = SetFocus(Some(next));
                    }
                    let _ = EnableWindow(st.hw[i], false);
                    let _ = InvalidateRect(Some(st.hw[i]), None, false);
                }
                ID_APPLY_FOLDERS | ID_RESET_FOLDERS => {
                    // Read at the press: the box's message loop comes back into this procedure (`st` is not touched
                    // after it), and the active folder may change while it is open.
                    let (app, apply) = (st.app, id == ID_APPLY_FOLDERS);
                    let view = if apply { folder_view(app) } else { None };
                    if apply && view.is_none() {
                        return LRESULT(0);
                    }
                    let q = HSTRING::from(if apply { loc("dlg.folders_apply") } else { loc("dlg.folders_reset") });
                    if MessageBoxW(Some(hwnd), &q, w!("rexplorer"), crate::rtl::message_box() | MB_YESNO | MB_ICONQUESTION) == IDYES {
                        match view {
                            Some((kind, fv)) => apply_to_folders(app, kind, fv),
                            None => reset_folders(app),
                        }
                    }
                }
                x if (ID_RESTORE..ID_RESTORE + 3).contains(&x) => {
                    load(st, &Profile::default_profile(), Some((x - ID_RESTORE) as usize));
                    st.expand_restored |= x - ID_RESTORE == 1;
                    sync_enabled(st);
                    mark_dirty(st);
                    let _ = InvalidateRect(Some(hwnd), None, true);
                }
                ID_START if code == 1 /* CBN_SELCHANGE */ => mark_dirty(st),
                ID_SEARCH_DELAY | ID_HOVER_DELAY if code == 0x0300 /* EN_CHANGE */ => mark_dirty(st),
                // Owner-drawn buttons report the second click of a double click as BN_DOUBLECLICKED (5).
                _ if CTLS[i].id == id && (code == 0 || code == 5) => {
                    match CTLS[i].kind {
                        Kind::Check => {
                            st.on[i] = !st.on[i];
                            sync_check(st, i);
                        }
                        Kind::Radio(g) => {
                            #[allow(clippy::needless_range_loop)] // j also indexes st.on and st.hw
                            for j in 0..CTLS.len() {
                                if CTLS[j].kind == Kind::Radio(g) {
                                    st.on[j] = j == i;
                                    sync_check(st, j);
                                    let _ = InvalidateRect(Some(st.hw[j]), None, false);
                                }
                            }
                        }
                        _ => return LRESULT(0),
                    }
                    let _ = InvalidateRect(Some(st.hw[i]), None, false);
                    sync_enabled(st);
                    mark_dirty(st);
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
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0); // dialog() owns and drops the State
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn register() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| unsafe {
        let hinst = GetModuleHandleW(None).map(Into::into).unwrap_or_default();
        let cursor = LoadCursorW(None, IDC_ARROW).unwrap_or_default();
        // The app icon (resource 1, as the main window's class) for the caption and Alt+Tab.
        let icon =
            LoadIconW(Some(hinst), PCWSTR(std::ptr::without_provenance(1))).unwrap_or_default();
        let class =
            |name: PCWSTR,
             proc: unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT| {
                RegisterClassW(&WNDCLASSW {
                    hInstance: hinst,
                    hCursor: cursor,
                    hIcon: icon,
                    lpfnWndProc: Some(proc),
                    lpszClassName: name,
                    ..Default::default()
                });
            };
        class(w!("RexFolderOptions"), wndproc);
        class(w!("RexOptList"), list_proc);
    });
}

/// Keys the modal loop handles before IsDialogMessageW: Ctrl+Tab and Ctrl+PageDown/Up switch tabs, arrows move
/// inside a radio group, Enter presses the focused action button, else OK.
unsafe fn pre_translate(hwnd: HWND, st: &mut State, msg: &MSG) -> bool {
    if msg.message != WM_KEYDOWN {
        return false;
    }
    let vk = VIRTUAL_KEY(msg.wParam.0 as u16);
    let ctrl = GetKeyState(VK_CONTROL.0 as i32) < 0;
    let shift = GetKeyState(VK_SHIFT.0 as i32) < 0;
    let n = PAGES.len();
    if ctrl && matches!(vk, VK_TAB | VK_NEXT | VK_PRIOR) {
        let back = vk == VK_PRIOR || (vk == VK_TAB && shift);
        show_page(
            st,
            if back {
                (st.page + n - 1) % n
            } else {
                (st.page + 1) % n
            },
        );
        return true;
    }
    let focus = GetFocus();
    let Some(i) = st.hw.iter().position(|&h| h == focus && !h.0.is_null()) else {
        return false;
    };
    match (CTLS[i].kind, vk) {
        (Kind::Radio(g), VK_UP | VK_DOWN | VK_LEFT | VK_RIGHT) => {
            let group: Vec<usize> = (0..CTLS.len())
                .filter(|&j| CTLS[j].kind == Kind::Radio(g) && IsWindowEnabled(st.hw[j]).as_bool())
                .collect();
            let k = group.iter().position(|&j| j == i).unwrap_or(0);
            let next = if matches!(vk, VK_UP | VK_LEFT) {
                group[(k + group.len() - 1) % group.len()]
            } else {
                group[(k + 1) % group.len()]
            };
            let _ = SetFocus(Some(st.hw[next]));
            SendMessageW(
                hwnd,
                WM_COMMAND,
                Some(WPARAM(CTLS[next].id as usize)),
                Some(LPARAM(st.hw[next].0 as isize)),
            );
            true
        }
        (Kind::Push, VK_RETURN) => {
            SendMessageW(focus, BM_CLICK, None, None);
            true
        }
        (Kind::Combo, VK_RETURN) if SendMessageW(focus, CB_GETDROPPEDSTATE, None, None).0 != 0 => {
            false
        }
        (_, VK_RETURN) => {
            SendMessageW(hwnd, WM_COMMAND, Some(WPARAM(IDOK.0 as usize)), None);
            true
        }
        _ => false,
    }
}

/// Shows the dialog over the main window; edits and Apply act on the app as they happen.
unsafe fn dialog(app: *mut App) {
    register();
    let (parent, t, p) = ((*app).hwnd, &(*app).theme, (*app).profile.clone());
    let dpi = dpi_of(parent);
    // Its own font: the main window replaces (and deletes) its font on a text size change while this is open.
    let ui = theme::ui_font(t, GetDpiForWindow(parent));
    let glyphs = theme::icon_font(dpi as u32, 16);
    let start_other = (!p.start.eq_ignore_ascii_case(HOME_START)
        && !p.start.eq_ignore_ascii_case(THIS_PC))
    .then(|| p.start.clone());
    let mut st = Box::new(State {
        app,
        theme: t.clone(),
        fonts: Fonts { ui, glyphs },
        own_ui: ui,
        bg: CreateSolidBrush(COLORREF(t.background)),
        field: CreateSolidBrush(COLORREF(t.background)),
        hw: vec![HWND::default(); CTLS.len()],
        on: vec![false; CTLS.len()],
        list: std::ptr::null_mut(),
        start_other,
        page: 0,
        ok: HWND::default(),
        cancel: HWND::default(),
        apply: HWND::default(),
        dirty: false,
        ready: false,
        done: false,
        expand_restored: false,
        scroll: Default::default(),
    });
    let mut pr = RECT::default();
    let _ = GetWindowRect(parent, &mut pr);
    // Over the main window, inside its monitor's work area; the frame itself follows the display scale only.
    let wr = crate::fit::window_rect(
        (CLIENT.0 * dpi / 96, CLIENT.1 * dpi / 96),
        STYLE,
        GetDpiForWindow(parent),
        &pr,
    );
    let hinst = GetModuleHandleW(None).map(Into::into).unwrap_or_default();
    let created = CreateWindowExW(
        crate::rtl::layout(),
        w!("RexFolderOptions"),
        &HSTRING::from(loc("fo.title")),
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
    if let Ok(hwnd) = created {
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
            for attr in [DWMWA_CAPTION_COLOR, DWMWA_BORDER_COLOR] {
                let _ = DwmSetWindowAttribute(
                    hwnd,
                    attr,
                    &t.background as *const u32 as *const c_void,
                    4,
                );
            }
        }
        create_children(hwnd, &mut st);
        load(&mut st, &p, None);
        sync_enabled(&st);
        // The WM_SIZE of creation came before the controls: the scroll range and the first layout are set here.
        show_page(&mut st, 0);
        st.ready = true;
        let _ = EnableWindow(parent, false);
        let _ = ShowWindow(hwnd, SW_SHOW);
        let mut msg = MSG::default();
        while !st.done {
            if !GetMessageW(&mut msg, None, 0, 0).as_bool() {
                PostQuitMessage(msg.wParam.0 as i32); // hand WM_QUIT back to the main loop
                break;
            }
            if !pre_translate(hwnd, &mut st, &msg) && !IsDialogMessageW(hwnd, &msg).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            // Tab can move the focus to a control scrolled out of view.
            let frame = frame(hwnd, &st);
            if msg.message == WM_KEYDOWN
                && (frame.top == 0 || st.hw.contains(&GetFocus()))
                && st.scroll.reveal_page(hwnd, GetFocus(), frame.top, frame.bottom)
            {
                place(hwnd, &st);
                let _ = InvalidateRect(Some(hwnd), None, true);
            }
        }
        let _ = EnableWindow(parent, true); // before destroy, so activation returns to the parent
        let _ = DestroyWindow(hwnd);
    }
    let _ = DeleteObject(st.bg.into());
    let _ = DeleteObject(st.field.into());
    for f in [st.fonts.glyphs, st.own_ui].into_iter().filter(|f| !f.is_invalid()) {
        let _ = DeleteObject(f.into());
    }
}

/// The statics the rest of the app reads for the profile's keys (startup and after the dialog).
pub(crate) fn sync(p: &Profile) {
    source::SHOW_EXT.store(p.show_extensions, Ordering::Relaxed);
    home::SHOW_RECENT.store(p.show_recent, Ordering::Relaxed);
    home::SHOW_FREQUENT.store(p.show_frequent, Ordering::Relaxed);
    home::SHOW_CLOUD.store(p.show_cloud_files, Ordering::Relaxed);
    preview_pane::HANDLERS.store(p.preview_handlers, Ordering::Relaxed);
    views::COMPACT.store(p.compact_view, Ordering::Relaxed);
    rexplorer_core::diag::set_enabled(p.diag_log);
}

/// Makes `new` the profile: saves the keys that changed to settings.ini and applies them live.
unsafe fn apply_profile(app: *mut App, new: Profile) {
    let old = std::mem::replace(&mut (*app).profile, new.clone());
    let b = |v: bool| v.to_string();
    let keys = [
        ("start", old.start.clone(), new.start.clone()),
        ("show_hidden", b(old.show_hidden), b(new.show_hidden)),
        (
            "show_extensions",
            b(old.show_extensions),
            b(new.show_extensions),
        ),
        ("single_click", b(old.single_click), b(new.single_click)),
        (
            "underline_titles",
            old.underline_titles.clone(),
            new.underline_titles.clone(),
        ),
        ("show_recent", b(old.show_recent), b(new.show_recent)),
        ("show_frequent", b(old.show_frequent), b(new.show_frequent)),
        (
            "show_cloud_files",
            b(old.show_cloud_files),
            b(new.show_cloud_files),
        ),
        ("restore_tabs", b(old.restore_tabs), b(new.restore_tabs)),
        ("win_e_window", b(old.win_e_window), b(new.win_e_window)),
        ("check_updates", b(old.check_updates), b(new.check_updates)),
        ("show_status", b(old.show_status), b(new.show_status)),
        (
            "preview_handlers",
            b(old.preview_handlers),
            b(new.preview_handlers),
        ),
        (
            "item_checkboxes",
            b(old.item_checkboxes),
            b(new.item_checkboxes),
        ),
        (
            "show_protected",
            b(old.show_protected),
            b(new.show_protected),
        ),
        ("compact_view", b(old.compact_view), b(new.compact_view)),
        (
            "never_thumbnails",
            b(old.never_thumbnails),
            b(new.never_thumbnails),
        ),
        (
            "full_path_title",
            b(old.full_path_title),
            b(new.full_path_title),
        ),
        ("item_tips", b(old.item_tips), b(new.item_tips)),
        ("verify_copies", b(old.verify_copies), b(new.verify_copies)),
        (
            "expand_to_folder",
            old.expand_to_folder.map_or(String::new(), b),
            new.expand_to_folder.map_or(String::new(), b),
        ),
        ("search_system", b(old.search_system), b(new.search_system)),
        (
            "search_archives",
            b(old.search_archives),
            b(new.search_archives),
        ),
        (
            "search_contents",
            b(old.search_contents),
            b(new.search_contents),
        ),
        (
            "search_delay_ms",
            old.search_delay_ms.to_string(),
            new.search_delay_ms.to_string(),
        ),
        (
            "hover_preview_ms",
            old.hover_preview_ms.to_string(),
            new.hover_preview_ms.to_string(),
        ),
    ];
    for (key, a, v) in keys {
        if a != v {
            views::save_profile_key(&new.name, key, &v);
        }
    }
    sync(&new);
    if new.check_updates && !old.check_updates {
        check_updates((*app).hwnd);
    }
    for tab in &mut (*app).tabs {
        // Show hidden files (and protected ones) changes what a listing holds: the other tabs reload when shown.
        tab.dirty |= old.show_hidden != new.show_hidden || old.show_protected != new.show_protected;
        // Show file extensions changes the Name column's text; the listings cached it.
        if old.show_extensions != new.show_extensions
            && let Some(Source::Shell(l)) = &mut tab.source
        {
            l.cells.fill(Default::default());
        }
    }
    ui::sync_list_style(app);
    if old.compact_view != new.compact_view {
        views::rebuild_tall(app);
        let _ = InvalidateRect(Some((*app).sidebar), None, false);
    }
    if old.never_thumbnails != new.never_thumbnails {
        views::forget_all(app);
    }
    let _ = InvalidateRect(Some((*app).list), None, true);
    ui::layout(app);
    panes::schedule_preview(app);
    nav::refresh(app);
}

/// A View menu pick: `change` edits a copy of the profile, which is then saved and applied as the dialog's OK does.
pub(crate) unsafe fn flip(app: *mut App, change: impl FnOnce(&mut Profile)) {
    let mut p = (*app).profile.clone();
    change(&mut p);
    apply_profile(app, p);
}

/// The active folder's type and its view, sort, grouping and columns: what "Apply to Folders" makes the default of
/// that type. None where the button does not apply (`nav::view_kind`).
unsafe fn folder_view(app: *mut App) -> Option<(nav::FolderKind, session::FolderView)> {
    let (Some(kind), Some(Source::Shell(l))) = (nav::view_kind(app), nav::source(app)) else {
        return None;
    };
    Some((
        kind,
        session::FolderView {
            view: (*app).views.view.name().to_string(),
            sort: (l.sort_col, l.sort_desc),
            group: l.group,
            cols: l.layout.clone(),
            density: String::new(),
        },
    ))
}

/// "Apply to Folders": `fv`, read from the folder active when the button was pressed (`folder_view`), becomes the
/// default of folders of type `kind` (pictures or general), and what the folders of that type remember is forgotten.
unsafe fn apply_to_folders(app: *mut App, kind: nav::FolderKind, fv: session::FolderView) {
    let roots = nav::pictures_roots();
    (*app).session.forget(|k| {
        !k.starts_with('*')
            && !nav::is_downloads(k)
            && ui::is_fs_path(k)
            && nav::kind_of(k, &roots) == kind
    });
    (*app).session.remember(kind.key(), fv);
    nav::session_changed(app);
}

/// "Reset Folders": every remembered folder view and both defaults are forgotten; the active folder opens by the built-in
/// rules again.
unsafe fn reset_folders(app: *mut App) {
    (*app).session.reset_folders();
    nav::session_changed(app);
    nav::cur(app).forget_view = true;
    nav::refresh(app);
}

/// Flips show_recent (or show_frequent) from Home's menu, saved and applied as the dialog's OK does.
pub(crate) unsafe fn toggle(app: *mut App, recent: bool) {
    let mut p = (*app).profile.clone();
    if recent {
        p.show_recent = !p.show_recent;
    } else {
        p.show_frequent = !p.show_frequent;
    }
    apply_profile(app, p);
}

/// CMD_FOLDER_OPTIONS.
pub(crate) unsafe fn run(app: *mut App) {
    dialog(app);
}

#[cfg(test)]
mod tests {
    use rexplorer_core::i18n::{AR, ES, Table};
    use rexplorer_core::settings::Theme;

    use super::*;

    /// Every text of the dialog shows whole at 100 % and 225 % text size, in English, Spanish and Arabic: each control inside the
    /// page, each label, option, button and hint in its box, and each row of the advanced list in the list's width.
    #[test]
    fn every_text_of_the_dialog_fits_its_place_at_both_text_sizes_in_every_language() {
        unsafe {
            let dc = CreateCompatibleDC(None);
            let scrollbar = GetSystemMetrics(SM_CXVSCROLL);
            let mut cut = Vec::new();
            // 96, 120 and 144 are the usual display scales; 216 is 225 % text size on a 100 % display.
            for raw in [96, 120, 144, 168, 216] {
                let font = theme::ui_font(&Theme::light(), raw);
                let dpi = theme::text_dpi(raw) as i32;
                for (name, lang) in [("en", None), ("es", Some(ES)), ("ar", Some(AR))] {
                    let table = Table::new(lang);
                    let mut check = |what: &str, need: i32, have: i32| {
                        if need > have {
                            cut.push(format!("{name} at {raw}: {what} needs {need} of {have}"));
                        }
                    };
                    let (page_w, page_h) = (PAGE.2 * dpi / 96, PAGE.3 * dpi / 96);
                    for ctl in &CTLS {
                        let r = pos(ctl.r, dpi);
                        check(
                            &format!("{} inside the page (right)", ctl.text),
                            r.right,
                            page_w,
                        );
                        check(
                            &format!("{} inside the page (bottom)", ctl.text),
                            r.bottom,
                            page_h,
                        );
                        let label = table.get(ctl.text).to_string();
                        let width = r.right - r.left;
                        match ctl.kind {
                            Kind::Push => check(
                                ctl.text,
                                text_width(dc, font, &label) + 16 * dpi / 96,
                                width,
                            ),
                            Kind::Label => check(ctl.text, text_width(dc, font, &label), width),
                            Kind::Hint if r.bottom - r.top > 30 * dpi / 96 => {
                                let mut calc = RECT { bottom: 0, ..r };
                                text_calc(dc, font, &label, &mut calc);
                                check(ctl.text, calc.bottom - calc.top, r.bottom - r.top);
                            }
                            Kind::Hint => check(ctl.text, text_width(dc, font, &label), width),
                            Kind::Check | Kind::Radio(_) => {
                                let room = RECT {
                                    left: r.left + 24 * dpi / 96,
                                    ..r
                                };
                                let (_, w, _) = label_layout(dc, font, &label, room, dpi);
                                check(ctl.text, w, room.right - room.left);
                            }
                            _ => {}
                        }
                    }
                    // The advanced list: its text starts after the row's indent and box, and ends before the scroll bar.
                    let list = pos(CTLS[at(ID_LIST)].r, dpi);
                    for row in list_rows().iter().filter(|r| r.kind != Kind::Header) {
                        let room = (list.right - list.left)
                            - scrollbar * raw as i32 / 96
                            - 16 * dpi / 96
                            - row.level * 18 * dpi / 96
                            - 24 * dpi / 96;
                        // A 4 % margin: the same text measures a little differently at each display scale.
                        check(
                            row.text,
                            text_width(dc, font, table.get(row.text)) * 104 / 100,
                            room,
                        );
                    }
                }
                let _ = DeleteObject(font.into());
            }
            let _ = DeleteDC(dc);
            assert!(cut.is_empty(), "{cut:#?}");
        }
    }

    /// `r`'s bottom set to what `label` needs wrapped to its width.
    unsafe fn text_calc(dc: HDC, font: HFONT, label: &str, r: &mut RECT) {
        let old = SelectObject(dc, font.into());
        theme::draw_text(dc, label, r, DT_CALCRECT | DT_WORDBREAK | DT_NOPREFIX);
        SelectObject(dc, old);
    }

    #[test]
    fn expand_to_folder_is_written_only_when_it_differs_from_explorer() {
        assert_eq!(expand_choice(None, false, false, false), None);
        assert_eq!(expand_choice(None, false, true, true), None);
        assert_eq!(expand_choice(None, false, false, true), Some(true));
        assert_eq!(expand_choice(None, false, true, false), Some(false));
        assert_eq!(
            expand_choice(Some(true), false, true, true),
            Some(true),
            "once chosen, kept"
        );
        assert_eq!(expand_choice(Some(true), false, false, false), Some(false));
        // Restore defaults: the box shows Explorer's setting, and the key goes, so it follows Explorer's again.
        assert_eq!(expand_choice(Some(true), true, false, false), None);
        assert_eq!(expand_choice(Some(false), true, true, true), None);
        assert_eq!(
            expand_choice(Some(true), true, false, true),
            Some(true),
            "then ticked again: chosen"
        );
    }

    #[test]
    fn folder_options_search_contents_label_shows_whole() {
        // The dialog's own layout and font, at 100 % and at 225 % text size, in every built-in language.
        unsafe {
            let dc = CreateCompatibleDC(None);
            for raw in [96, 216] {
                let font = theme::ui_font(&Theme::light(), raw);
                let dpi = theme::text_dpi(raw) as i32;
                for lang in [None, Some(ES), Some(AR)] {
                    let label = Table::new(lang).get("fo.search_contents").to_string();
                    let r = pos(CTLS[at(ID_CONTENTS)].r, dpi);
                    let room = RECT {
                        left: r.left + 24 * dpi / 96,
                        ..r
                    };
                    let (tr, width, flags) = label_layout(dc, font, &label, room, dpi);
                    // What the label's drawing needs, in the place and with the flags it is drawn with.
                    let mut need = tr;
                    let old = SelectObject(dc, font.into());
                    theme::draw_text(dc, &label, &mut need, flags | DT_CALCRECT | DT_NOPREFIX);
                    SelectObject(dc, old);
                    let at = format!("{lang:?} at {raw}: need {need:?} in {tr:?} of {r:?}");
                    assert!(
                        need.right - need.left <= tr.right - tr.left
                            && need.bottom - need.top <= tr.bottom - tr.top,
                        "cut: {at}"
                    );
                    assert!(
                        tr.top >= r.top && tr.bottom <= r.bottom && width <= room.right - room.left,
                        "outside its box: {at}"
                    );
                }
                let _ = DeleteObject(font.into());
            }
            let _ = DeleteDC(dc);
        }
    }
}

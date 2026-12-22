//! Themed status bar: centered text (item counts, Finder style), right text (view/profile hints), no border.
#![allow(dead_code)]

use std::ffi::c_void;
use std::sync::Once;

use rexplorer_core::access;
use rexplorer_core::i18n::{tr, trf, trn};
use rexplorer_core::settings::Theme;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Accessibility::{
    ROLE_SYSTEM_PUSHBUTTON,
    ROLE_SYSTEM_STATICTEXT,
    ROLE_SYSTEM_STATUSBAR,
};
use windows::Win32::UI::Controls::{
    STATE_SYSTEM_PRESSED,
    TOOLTIPS_CLASSW,
    TTF_SUBCLASS,
    TTM_ADDTOOLW,
    TTM_NEWTOOLRECTW,
    TTS_ALWAYSTIP,
    TTS_NOPREFIX,
    TTTOOLINFOW,
    WM_MOUSELEAVE,
};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, PWSTR, Result, w};

const BASE_HEIGHT: i32 = 28;
const PAD: i32 = 8;
/// The view buttons at the right end: Details and Large icons (Segoe Fluent Icons glyphs), with the commands they run
/// and the chords the View menu shows for them.
const BUTTONS: [(&str, u16, &str, u16); 2] = [
    (
        "menu.view.details",
        crate::CMD_VIEW1,
        "Ctrl+Shift+6",
        0xE8FD,
    ),
    (
        "menu.view.large",
        crate::CMD_VIEW1 + 1,
        "Ctrl+Shift+2",
        0xF0E2,
    ),
];

struct State {
    theme: Theme,
    font: HFONT,
    left: String,
    right: String,
    acc: Option<access::Server>,
    /// The two view buttons are shown (not on Home), and which of them is the view in force.
    buttons: bool,
    active: Option<usize>,
    hot: Option<usize>,
    tracking: bool,
    tip: HWND,
    /// The tooltips' texts; the tooltip control reads them where they are.
    tips: [Vec<u16>; 2],
}

fn scale(v: i32, dpi: u32) -> i32 {
    (v * dpi as i32 + 48) / 96
}

/// The bar's height at display `dpi`: the layout solver's status band.
/// Band height from injected measurements: pure, mockable in tests (see `views::row_px_with`).
pub fn height_with(dpi: u32, font_em: f32, measured_line: i32) -> i32 {
    let s = crate::layout::spacing(0, font_em, measured_line, crate::layout::Density::Balanced);
    crate::layout::chrome(800, font_em, &s).status * dpi as i32 / 96
}

pub fn height(dpi: u32) -> i32 {
    height_with(
        dpi,
        crate::theme::font_em(),
        crate::theme::line(dpi) * 96 / dpi.max(1) as i32,
    )
}

/// The two buttons' rectangles (client coordinates) in a bar `w` by `h`: squares at the right end, Details first.
fn button_rects(w: i32, h: i32, dpi: u32) -> [RECT; 2] {
    let (side, gap, pad) = (side(h, dpi), scale(2, dpi), scale(PAD, dpi));
    let top = (h - side) / 2;
    let right = |i: i32| w - pad - i * (side + gap);
    [1, 0].map(|i| RECT {
        left: right(i) - side,
        top,
        right: right(i),
        bottom: top + side,
    })
}

/// The room the buttons take at the right end beside the margin, so the texts stay clear of them.
fn buttons_room(h: i32, dpi: u32) -> i32 {
    2 * side(h, dpi) + scale(2, dpi) + scale(PAD, dpi)
}

/// A view button's square side in a bar `h` high: 6 px shorter than the bar, from 22 to 36 px.
fn side(h: i32, dpi: u32) -> i32 {
    scale(36, dpi).min(scale(22, dpi).max(h - scale(6, dpi))).min(h).max(1)
}

pub fn format_size(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut v = bytes as f64 / 1024.0;
    let mut unit = 0;
    while v >= 1024.0 && unit < 3 {
        v /= 1024.0;
        unit += 1;
    }
    format!(
        "{} {}",
        format!("{v:.1}").replace('.', tr("num.decimal")),
        ["KB", "MB", "GB", "TB"][unit]
    )
}

/// "12 items, 3 selected, 4.5 MB"; with `held` items kept back by a filter, "4 of 12 items" leads.
pub fn summary(count: usize, held: usize, selected: usize, selected_bytes: Option<u64>) -> String {
    let mut s = if held > 0 {
        trf(
            "status.filtered",
            &[("shown", &count), ("total", &(count + held))],
        )
    } else {
        trn("status.items", count as u64)
    };
    if selected > 0 {
        // Arabic writes its comma as "،".
        let comma = tr("status.comma");
        s += &format!("{comma} {}", trn("status.selected", selected as u64));
        if let Some(b) = selected_bytes {
            s += &format!("{comma} {}", format_size(b));
        }
    }
    s
}

pub fn create(parent: HWND, id: usize) -> Result<HWND> {
    static REGISTER: Once = Once::new();
    unsafe {
        let hinst = GetModuleHandleW(None)?.into();
        REGISTER.call_once(|| {
            let wc = WNDCLASSW {
                lpfnWndProc: Some(wndproc),
                hInstance: hinst,
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                hbrBackground: HBRUSH((5 + 1) as usize as *mut c_void),
                lpszClassName: w!("RexStatus"),
                ..Default::default()
            };
            RegisterClassW(&wc);
        });
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("RexStatus"),
            None,
            WS_CHILD | WS_VISIBLE | WS_CLIPSIBLINGS,
            0,
            0,
            0,
            0,
            Some(parent),
            Some(HMENU(id as *mut c_void)),
            Some(hinst),
            None,
        )
    }
}

unsafe fn state(hwnd: HWND) -> *mut State {
    GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut State
}

pub fn set_theme(hwnd: HWND, t: &Theme) {
    unsafe {
        let st = state(hwnd);
        if !st.is_null() {
            (*st).theme = t.clone();
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
    }
}

pub fn set_text(hwnd: HWND, left: &str, right: &str) {
    unsafe {
        let st = state(hwnd);
        if !st.is_null() && ((*st).left != left || (*st).right != right) {
            let (new_left, new_right) = ((*st).left != left, (*st).right != right);
            (*st).left = left.to_string();
            (*st).right = right.to_string();
            // The window text carries the left text too: screen readers and UI Automation read it.
            let t = windows::core::HSTRING::from(left);
            let _ = SetWindowTextW(hwnd, windows::core::PCWSTR(t.as_ptr()));
            let _ = InvalidateRect(Some(hwnd), None, false);
            access::event(EVENT_OBJECT_NAMECHANGE, hwnd, None);
            if new_left {
                access::event(EVENT_OBJECT_NAMECHANGE, hwnd, Some(0));
            }
            if new_right {
                access::event(EVENT_OBJECT_NAMECHANGE, hwnd, Some(1));
            }
        }
    }
}

/// The button under client point (`x`, `y`), when they are shown.
unsafe fn button_at(hwnd: HWND, st: &State, x: i32, y: i32) -> Option<usize> {
    if !st.buttons {
        return None;
    }
    let mut rc = RECT::default();
    let _ = GetClientRect(hwnd, &mut rc);
    button_rects(rc.right, rc.bottom, GetDpiForWindow(hwnd).max(96))
        .iter()
        .position(|r| x >= r.left && x < r.right && y >= r.top && y < r.bottom)
}

/// Runs button `i`'s command in the window above.
unsafe fn press(hwnd: HWND, i: usize) {
    if let Ok(parent) = GetParent(hwnd) {
        SendMessageW(
            parent,
            WM_COMMAND,
            Some(WPARAM(BUTTONS[i].1 as usize)),
            Some(LPARAM(0)),
        );
    }
}

unsafe fn set_hot(hwnd: HWND, st: &mut State, hot: Option<usize>) {
    if st.hot != hot {
        st.hot = hot;
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}

/// Points the tooltip's two tools at the buttons now (an empty rectangle while they are hidden).
unsafe fn sync_tips(hwnd: HWND, st: &State) {
    if st.tip.is_invalid() {
        return;
    }
    let mut rc = RECT::default();
    let _ = GetClientRect(hwnd, &mut rc);
    let rects = button_rects(rc.right, rc.bottom, GetDpiForWindow(hwnd).max(96));
    for (i, r) in rects.iter().enumerate() {
        let ti = TTTOOLINFOW {
            cbSize: size_of::<TTTOOLINFOW>() as u32,
            hwnd,
            uId: i,
            rect: if st.buttons { *r } else { RECT::default() },
            ..Default::default()
        };
        SendMessageW(
            st.tip,
            TTM_NEWTOOLRECTW,
            None,
            Some(LPARAM(&ti as *const _ as isize)),
        );
    }
}

/// Shows or hides the two view buttons (hidden on Home) and marks the one for the view in force (0 Details, 1 Large
/// icons; None for any other view).
pub fn set_view_buttons(hwnd: HWND, shown: bool, active: Option<usize>) {
    unsafe {
        let st = state(hwnd);
        if st.is_null() || ((*st).buttons == shown && (*st).active == active) {
            return;
        }
        let st = &mut *st;
        st.buttons = shown;
        st.active = active;
        if shown && st.tip.is_invalid() {
            let style = WS_POPUP | WINDOW_STYLE(TTS_ALWAYSTIP | TTS_NOPREFIX);
            if let Ok(tip) = CreateWindowExW(
                WS_EX_TOPMOST | crate::rtl::layout(),
                TOOLTIPS_CLASSW,
                PCWSTR::null(),
                style,
                0,
                0,
                0,
                0,
                Some(hwnd),
                None,
                None,
                None,
            ) {
                st.tip = tip;
                if !st.font.is_invalid() {
                    SendMessageW(
                        tip,
                        WM_SETFONT,
                        Some(WPARAM(st.font.0 as usize)),
                        Some(LPARAM(1)),
                    );
                }
                for (i, &(name, _, chord, _)) in BUTTONS.iter().enumerate() {
                    st.tips[i] = format!("{} ({chord})\0", tr(name)).encode_utf16().collect();
                    let ti = TTTOOLINFOW {
                        cbSize: size_of::<TTTOOLINFOW>() as u32,
                        uFlags: TTF_SUBCLASS,
                        hwnd,
                        uId: i,
                        lpszText: PWSTR(st.tips[i].as_mut_ptr()),
                        ..Default::default()
                    };
                    SendMessageW(
                        tip,
                        TTM_ADDTOOLW,
                        None,
                        Some(LPARAM(&ti as *const _ as isize)),
                    );
                }
            }
        }
        sync_tips(hwnd, st);
        let _ = InvalidateRect(Some(hwnd), None, false);
        access::event(EVENT_OBJECT_REORDER, hwnd, None);
    }
}

/// The left text's area and the right text's rect, as painted.
unsafe fn text_rects(dc: HDC, st: &State, w: i32, h: i32, dpi: u32) -> (RECT, RECT) {
    let pad = scale(PAD, dpi);
    let flags = DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS;
    // The right text ends where the view buttons begin.
    let edge = w - if st.buttons {
        buttons_room(h, dpi) + pad
    } else {
        pad
    };
    let mut rr = RECT {
        left: pad,
        top: 0,
        right: edge,
        bottom: h,
    };
    crate::theme::draw_text(dc, &st.right, &mut rr, flags | DT_RIGHT | DT_CALCRECT);
    let rw = rr.right - rr.left;
    let rr = RECT {
        left: (edge - rw).max(pad),
        top: 0,
        right: edge,
        bottom: h,
    };
    // Centered in the width the right text (and the buttons) leave free on both sides.
    let side = pad + rw + (w - edge);
    let mut lr = RECT {
        left: side.min(w / 2),
        top: 0,
        right: (w - side).max(w / 2),
        bottom: h,
    };
    // A text too wide for that gets all the room the right text leaves (then cut with an ellipsis), not a sliver.
    let mut need = RECT {
        left: 0,
        top: 0,
        right: w,
        bottom: h,
    };
    crate::theme::draw_text(
        dc,
        &st.left,
        &mut need,
        flags & !DT_END_ELLIPSIS | DT_CALCRECT,
    );
    if need.right - need.left > lr.right - lr.left {
        lr = RECT {
            left: pad,
            top: 0,
            right: (rr.left - pad).max(pad),
            bottom: h,
        };
    }
    (lr, rr)
}

/// [`text_rects`] in the window's own DC and font.
unsafe fn window_text_rects(hwnd: HWND, st: &State) -> (RECT, RECT) {
    let mut rc = RECT::default();
    let _ = GetClientRect(hwnd, &mut rc);
    let dpi = GetDpiForWindow(hwnd).max(96);
    let dc = GetDC(Some(hwnd));
    let font = if st.font.is_invalid() {
        GetStockObject(DEFAULT_GUI_FONT)
    } else {
        st.font.into()
    };
    let old = SelectObject(dc, font);
    let rects = text_rects(dc, st, rc.right, rc.bottom, dpi);
    SelectObject(dc, old);
    ReleaseDC(Some(hwnd), dc);
    rects
}

unsafe fn acc_tree(hwnd: HWND, st: &State, t: &mut access::Tree) {
    use windows::Win32::UI::Controls::{STATE_SYSTEM_FOCUSABLE, STATE_SYSTEM_INVISIBLE};
    let (l, r) = window_text_rects(hwnd, st);
    t.name = if st.left.is_empty() {
        tr("status.window_name").into()
    } else {
        st.left.clone()
    };
    t.role = ROLE_SYSTEM_STATUSBAR;
    for (text, rect) in [(&st.left, l), (&st.right, r)] {
        t.items.push(access::Item {
            name: text.clone(),
            role: ROLE_SYSTEM_STATICTEXT,
            state: STATE_SYSTEM_READONLY
                | if text.is_empty() {
                    STATE_SYSTEM_INVISIBLE.0
                } else {
                    0
                },
            rect,
            ..Default::default()
        });
    }
    if st.buttons {
        let mut rc = RECT::default();
        let _ = GetClientRect(hwnd, &mut rc);
        let rects = button_rects(rc.right, rc.bottom, GetDpiForWindow(hwnd).max(96));
        for (i, (&(name, _, chord, _), rect)) in BUTTONS.iter().zip(rects).enumerate() {
            t.items.push(access::Item {
                name: tr(name).to_string(),
                role: ROLE_SYSTEM_PUSHBUTTON,
                state: STATE_SYSTEM_FOCUSABLE.0
                    | if st.active == Some(i) {
                        STATE_SYSTEM_PRESSED.0
                    } else {
                        0
                    },
                rect,
                action: tr("tb.action_press"),
                shortcut: chord.to_string(),
                ..Default::default()
            });
        }
    }
}

unsafe fn paint(hwnd: HWND, st: &State) {
    let mut ps = PAINTSTRUCT::default();
    let hdc = BeginPaint(hwnd, &mut ps);
    let mut rc = RECT::default();
    let _ = GetClientRect(hwnd, &mut rc);
    let (w, h) = (rc.right, rc.bottom);
    let dpi = GetDpiForWindow(hwnd).max(96);

    let mem = CreateCompatibleDC(Some(hdc));
    let bmp = CreateCompatibleBitmap(hdc, w.max(1), h.max(1));
    let old_bmp = SelectObject(mem, bmp.into());
    crate::rtl::match_dc(mem, hdc);
    let font = if st.font.is_invalid() {
        GetStockObject(DEFAULT_GUI_FONT)
    } else {
        st.font.into()
    };
    let old_font = SelectObject(mem, font);

    let bg = CreateSolidBrush(COLORREF(st.theme.background));
    FillRect(mem, &rc, bg);
    let _ = DeleteObject(bg.into());

    SetBkMode(mem, TRANSPARENT);
    SetTextColor(mem, COLORREF(st.theme.secondary_text));
    let flags = DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS;
    let (mut lr, mut rr) = text_rects(mem, st, w, h, dpi);
    crate::theme::draw_text(mem, &st.right, &mut rr, flags | DT_RIGHT);
    crate::theme::draw_text(mem, &st.left, &mut lr, flags | DT_CENTER);
    if st.buttons {
        // The command glyph size less 2 (theme::glyph_px): they grow a little with the text, never past it.
        let glyphs = crate::theme::icon_font(dpi, crate::theme::glyph_px() - 2);
        SelectObject(mem, glyphs.into());
        for (i, (r, &(_, _, _, glyph))) in button_rects(w, h, dpi).iter().zip(&BUTTONS).enumerate()
        {
            let on = st.active == Some(i);
            if on || st.hot == Some(i) {
                crate::theme::fill_round(
                    mem,
                    r,
                    if on {
                        st.theme.selection
                    } else {
                        crate::theme::pressed(&st.theme)
                    },
                    scale(4, dpi),
                );
            }
            // The active view's mark beside its fill: a 2 px accent line along the lower edge.
            if on {
                let inset = scale(12, dpi).min((r.right - r.left) / 5);
                let bar = RECT {
                    left: r.left + inset,
                    top: r.bottom - scale(2, dpi).max(1),
                    right: r.right - inset,
                    bottom: r.bottom,
                };
                crate::theme::fill_round(
                    mem,
                    &bar,
                    crate::theme::on_selection(&st.theme, st.theme.accent),
                    0,
                );
            }
            SetTextColor(
                mem,
                COLORREF(if on {
                    crate::theme::on_selection(&st.theme, st.theme.text)
                } else {
                    st.theme.secondary_text
                }),
            );
            let mut gr = *r;
            let g = String::from_utf16_lossy(&[glyph]);
            crate::theme::draw_text(
                mem,
                &g,
                &mut gr,
                DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_NOPREFIX,
            );
        }
        SelectObject(mem, font);
        let _ = DeleteObject(glyphs.into());
    }

    let _ = BitBlt(hdc, 0, 0, w, h, Some(mem), 0, 0, SRCCOPY);
    SelectObject(mem, old_font);
    SelectObject(mem, old_bmp);
    let _ = DeleteObject(bmp.into());
    let _ = DeleteDC(mem);
    let _ = EndPaint(hwnd, &ps);
}

#[allow(clippy::needless_borrow)] // the explicit borrow of a raw-pointer field silences rustc's dangerous_implicit_autorefs
unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_NCCREATE => {
            let st = Box::new(State {
                theme: Theme::light(),
                font: HFONT::default(),
                left: String::new(),
                right: String::new(),
                acc: None,
                buttons: false,
                active: None,
                hot: None,
                tracking: false,
                tip: HWND::default(),
                tips: Default::default(),
            });
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(st) as isize);
        }
        WM_NCDESTROY => {
            let st = state(hwnd);
            if !st.is_null() {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                drop(Box::from_raw(st)); // the font belongs to the parent
            }
        }
        WM_SETFONT => {
            let st = state(hwnd);
            if !st.is_null() {
                (*st).font = HFONT(wparam.0 as *mut c_void);
                if lparam.0 != 0 {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            }
            return LRESULT(0);
        }
        WM_ERASEBKGND => return LRESULT(1),
        WM_GETOBJECT if access::is_client(lparam) => {
            let st = state(hwnd);
            if !st.is_null() {
                return (*st).acc.get_or_insert_with(|| access::Server::new(hwnd)).answer(wparam);
            }
        }
        access::WM_ACC_ITEMS if access::own_send(hwnd, msg, lparam) => {
            let st = state(hwnd);
            if !st.is_null() {
                acc_tree(hwnd, &*st, &mut *(lparam.0 as *mut access::Tree));
                return LRESULT(1);
            }
        }
        WM_PAINT => {
            let st = state(hwnd);
            if !st.is_null() {
                paint(hwnd, &*st);
                return LRESULT(0);
            }
        }
        WM_MOUSEMOVE => {
            let st = state(hwnd);
            if !st.is_null() {
                let hot = button_at(
                    hwnd,
                    &*st,
                    lparam.0 as i16 as i32,
                    (lparam.0 >> 16) as i16 as i32,
                );
                if !(*st).tracking {
                    let mut t = TRACKMOUSEEVENT {
                        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    (*st).tracking = TrackMouseEvent(&mut t).is_ok();
                }
                set_hot(hwnd, &mut *st, hot);
            }
        }
        WM_MOUSELEAVE => {
            let st = state(hwnd);
            if !st.is_null() {
                (*st).tracking = false;
                set_hot(hwnd, &mut *st, None);
            }
        }
        WM_SIZE => {
            let st = state(hwnd);
            if !st.is_null() {
                sync_tips(hwnd, &*st);
            }
        }
        access::WM_ACC_INVOKE => {
            let st = state(hwnd);
            if !st.is_null() && (*st).buttons && (2..2 + BUTTONS.len()).contains(&wparam.0) {
                press(hwnd, wparam.0 - 2);
            }
            return LRESULT(0);
        }
        // A click on a view button runs its command; one on the right text goes to the parent as WM_COMMAND from this
        // control (the update notice is there).
        WM_LBUTTONUP => {
            let st = state(hwnd);
            if !st.is_null()
                && let Some(i) = button_at(
                    hwnd,
                    &*st,
                    lparam.0 as i16 as i32,
                    (lparam.0 >> 16) as i16 as i32,
                )
            {
                press(hwnd, i);
                return LRESULT(0);
            }
            if !st.is_null() && !(&(*st).right).is_empty() {
                let (_, r) = window_text_rects(hwnd, &*st);
                let (x, y) = (lparam.0 as i16 as i32, (lparam.0 >> 16) as i16 as i32);
                if x >= r.left
                    && x < r.right
                    && y >= r.top
                    && y < r.bottom
                    && let Ok(parent) = GetParent(hwnd)
                {
                    SendMessageW(
                        parent,
                        WM_COMMAND,
                        Some(WPARAM(GetDlgCtrlID(hwnd) as usize)),
                        Some(LPARAM(hwnd.0 as isize)),
                    );
                }
            }
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

#[cfg(test)]
mod tests {
    use windows::core::PCWSTR;

    use super::*;

    fn pump() {
        unsafe {
            let mut m = MSG::default();
            while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&m);
                DispatchMessageW(&m);
            }
        }
    }

    #[test]
    fn sizes() {
        let t = [
            (0, "0 B"),
            (999, "999 B"),
            (1024, "1.0 KB"),
            (1536 * 1024, "1.5 MB"),
            ((2.3 * 1024.0 * 1024.0 * 1024.0) as u64, "2.3 GB"),
            ((1.1 * 1024f64.powi(4)) as u64, "1.1 TB"),
        ];
        for (b, s) in t {
            assert_eq!(format_size(b), s);
        }
    }

    #[test]
    fn summaries() {
        assert_eq!(summary(0, 0, 0, None), "0 items");
        assert_eq!(summary(1, 0, 0, None), "1 item");
        assert_eq!(summary(12, 0, 0, None), "12 items");
        assert_eq!(summary(12, 0, 3, None), "12 items, 3 selected");
        assert_eq!(
            summary(12, 0, 3, Some(4_718_592)),
            "12 items, 3 selected, 4.5 MB"
        );
        assert_eq!(
            summary(4, 8, 1, None),
            "4 of 12 items, 1 selected",
            "a filter holds eight back"
        );
    }

    #[test]
    fn summary_comma_is_translated() {
        use rexplorer_core::i18n::{AR, ES, Table};
        let comma = |t: Option<&str>| Table::new(t).get("status.comma").to_string();
        assert_eq!(
            (comma(None), comma(Some(ES)), comma(Some(AR))),
            (",".into(), ",".into(), "\u{60C}".into())
        );
    }

    #[test]
    fn window_roundtrip() {
        unsafe {
            let parent = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                PCWSTR::null(),
                WS_OVERLAPPEDWINDOW,
                0,
                0,
                800,
                600,
                None,
                None,
                None,
                None,
            )
            .unwrap();
            let sb = create(parent, 7).unwrap();
            assert_eq!(height(96), 24);
            assert_eq!(height(192), 48);
            set_theme(sb, &Theme::dark());
            set_text(sb, "3 items", "Details");
            set_text(sb, "3 items", "Details");
            let _ = MoveWindow(sb, 0, 0, 400, height(96), true);
            let _ = UpdateWindow(sb);
            pump();
            assert_eq!((*state(sb)).left, "3 items");
            let mut buf = [0u16; 16];
            let n = GetWindowTextW(sb, &mut buf) as usize;
            assert_eq!(
                String::from_utf16_lossy(&buf[..n]),
                "3 items",
                "the window text carries the left text"
            );
            let _ = DestroyWindow(parent);
            pump();
        }
    }

    static LAST_COMMAND: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

    unsafe extern "system" fn record_command(
        h: HWND,
        msg: u32,
        w: WPARAM,
        l: LPARAM,
        _id: usize,
        _data: usize,
    ) -> LRESULT {
        if msg == WM_COMMAND {
            LAST_COMMAND.store(w.0, std::sync::atomic::Ordering::SeqCst);
            return LRESULT(0);
        }
        windows::Win32::UI::Shell::DefSubclassProc(h, msg, w, l)
    }

    #[test]
    fn view_buttons_stay_clear_of_the_texts_run_their_view_and_are_accessible() {
        use std::sync::atomic::Ordering;

        use rexplorer_core::com::ComInit;
        use windows::Win32::System::Variant::VARIANT;
        use windows::Win32::UI::Accessibility::IAccessible;

        use crate::acc_test::*;
        let _com = ComInit::sta();
        unsafe {
            let parent = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                PCWSTR::null(),
                WS_POPUP,
                0,
                0,
                800,
                600,
                None,
                None,
                None,
                None,
            )
            .unwrap();
            let _ =
                windows::Win32::UI::Shell::SetWindowSubclass(parent, Some(record_command), 1, 0);
            let sb = create(parent, 9).unwrap();
            let dpi = GetDpiForWindow(sb).max(96);
            // At 320 px wide the bar is crowded: the texts end before the first button, whatever they hold.
            for width in [320, 480, 1200] {
                let _ = MoveWindow(sb, 0, 0, width, height(dpi), true);
                set_text(
                    sb,
                    "12 items, 3 selected, 4.5 MB",
                    "default  \u{b7}  rexplorer 1.0.0 is out",
                );
                set_view_buttons(sb, true, Some(0));
                let st = &*state(sb);
                let (l, r) = window_text_rects(sb, st);
                let [b0, b1] = button_rects(width, height(dpi), dpi);
                assert!(
                    l.right <= r.left && l.right - l.left > 60,
                    "left text {l:?} right text {r:?}"
                );
                assert!(
                    l.right <= b0.left && r.right <= b0.left,
                    "{width}: texts {l:?} {r:?} clear of the buttons {b0:?}"
                );
                assert!(b0.right <= b1.left && b1.right < width, "{b0:?} {b1:?}");
            }
            let _ = MoveWindow(sb, 0, 0, 400, height(dpi), true);
            set_view_buttons(sb, true, Some(1));
            let [_, b1] = button_rects(400, height(dpi), dpi);
            let (cx, cy) = ((b1.left + b1.right) / 2, (b1.top + b1.bottom) / 2);
            assert_eq!(button_at(sb, &*state(sb), cx, cy), Some(1));
            assert_eq!(button_at(sb, &*state(sb), 5, cy), None);
            SendMessageW(
                sb,
                WM_LBUTTONUP,
                None,
                Some(LPARAM(((cy << 16) | cx) as isize)),
            );
            assert_eq!(
                LAST_COMMAND.swap(0, Ordering::SeqCst),
                (crate::CMD_VIEW1 + 1) as usize,
                "Large icons runs its command"
            );

            let acc = object(sb);
            let k = kids(&acc);
            assert_eq!(k.len(), 4, "the two texts, then the two buttons");
            assert_eq!(
                (k[2].name.as_str(), k[3].name.as_str()),
                (tr("menu.view.details"), tr("menu.view.large"))
            );
            assert!(k[2..].iter().all(|b| b.role == ROLE_SYSTEM_PUSHBUTTON));
            assert_eq!(
                (
                    k[2].state & STATE_SYSTEM_PRESSED.0,
                    k[3].state & STATE_SYSTEM_PRESSED.0
                ),
                (0, STATE_SYSTEM_PRESSED.0),
                "the view in force is pressed"
            );
            let press_details =
                |acc: &IAccessible| acc.accDoDefaultAction(&VARIANT::from(3)).unwrap();
            press_details(&acc);
            pump();
            assert_eq!(
                LAST_COMMAND.swap(0, Ordering::SeqCst),
                crate::CMD_VIEW1 as usize,
                "a screen reader presses Details"
            );
            set_view_buttons(sb, false, None);
            assert_eq!(kids(&acc).len(), 2, "no buttons on Home");
            assert_eq!(button_at(sb, &*state(sb), cx, cy), None);
            let _ = DestroyWindow(parent);
            pump();
        }
    }

    #[test]
    fn accessible_status_text() {
        use rexplorer_core::com::ComInit;
        use windows::Win32::UI::Accessibility::*;
        use windows::Win32::UI::Controls::STATE_SYSTEM_INVISIBLE;
        use windows::Win32::UI::WindowsAndMessaging::{
            EVENT_OBJECT_NAMECHANGE,
            STATE_SYSTEM_READONLY,
        };

        use crate::acc_test::*;
        let _com = ComInit::sta();
        unsafe {
            let parent = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                PCWSTR::null(),
                WS_POPUP,
                0,
                0,
                800,
                600,
                None,
                None,
                None,
                None,
            )
            .unwrap();
            let sb = create(parent, 8).unwrap();
            let _ = MoveWindow(sb, 0, 0, 400, height(96), true);
            set_text(sb, "3 items", "Details");
            let acc = object(sb);
            let r = root(&acc);
            assert_eq!(r.name, "3 items");
            assert_eq!(r.role, ROLE_SYSTEM_STATUSBAR);
            let k = kids(&acc);
            assert_eq!(
                [k[0].name.as_str(), k[1].name.as_str()],
                ["3 items", "Details"]
            );
            assert!(
                k.iter()
                    .all(|k| k.role == ROLE_SYSTEM_STATICTEXT
                        && k.state & STATE_SYSTEM_READONLY != 0)
            );
            assert!(
                acc.get_accDefaultAction(&windows::Win32::System::Variant::VARIANT::from(1))
                    .is_err()
            );
            let dpi = GetDpiForWindow(sb).max(96);
            let want = screen(
                sb,
                RECT {
                    left: 0,
                    top: 0,
                    right: 400 - scale(PAD, dpi),
                    bottom: 0,
                },
            )
            .right;
            assert_eq!(k[1].rect.right, want);
            let hk = hook();
            set_text(sb, "4 items", "Details");
            let ev = hk.take();
            assert!(ev.contains(&(EVENT_OBJECT_NAMECHANGE, sb, 1)), "{ev:?}");
            assert!(ev.contains(&(EVENT_OBJECT_NAMECHANGE, sb, 0)), "{ev:?}");
            assert!(
                !ev.contains(&(EVENT_OBJECT_NAMECHANGE, sb, 2)),
                "right text did not change: {ev:?}"
            );
            set_text(sb, "4 items", "Other");
            assert!(hk.take().contains(&(EVENT_OBJECT_NAMECHANGE, sb, 2)));
            set_text(sb, "", "Details");
            assert_ne!(kid(&acc, 1).state & STATE_SYSTEM_INVISIBLE.0, 0);
            assert_eq!(root(&acc).name, "Status bar", "never an empty name");
            drop(hk);
            let _ = DestroyWindow(parent);
            pump();
            assert_eq!(
                acc.accChildCount().unwrap_err().code(),
                windows::Win32::Foundation::CO_E_OBJNOTCONNECTED
            );
        }
    }
}

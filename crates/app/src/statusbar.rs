//! Themed status bar: centered text (item counts, Finder style), right text (view/profile hints), no border.

use std::ffi::c_void;
use std::sync::Once;

use fm_core::access;
use fm_core::i18n::{tr, trf, trn};
use fm_core::settings::Theme;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Accessibility::{
    ROLE_SYSTEM_BUTTONMENU,
    ROLE_SYSTEM_PUSHBUTTON,
    ROLE_SYSTEM_STATICTEXT,
    ROLE_SYSTEM_STATUSBAR,
    STATE_SYSTEM_HASPOPUP,
};
use windows::Win32::UI::Controls::{
    STATE_SYSTEM_PRESSED,
    STATE_SYSTEM_UNAVAILABLE,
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

/// In a split/column workspace the same two squares open the complete
/// Sort and View menus instead of offering two narrow view shortcuts.
const MENUS: [(&str, u16, &str, u16); 2] = [
    ("tb.sort", crate::CMD_SORT, "", 0xE8CB),
    ("tb.view", crate::CMD_VIEW_MENU, "", 0xE8A9),
];

struct State {
    theme: Theme,
    font: HFONT,
    left: String,
    right: String,
    acc: Option<access::Server>,
    /// The two view buttons are shown (not on Home), and which of them is the view in force.
    buttons: bool,
    menus: bool,
    sort_enabled: bool,
    active: Option<usize>,
    hot: Option<usize>,
    tracking: bool,
    tip: HWND,
    /// The tooltips' texts; the tooltip control reads them where they are.
    tips: [Vec<u16>; 2],
}

impl State {
    fn definitions(&self) -> &[(&'static str, u16, &'static str, u16); 2] {
        if self.menus { &MENUS } else { &BUTTONS }
    }

    fn enabled(&self, i: usize) -> bool {
        self.buttons && (!self.menus || i != 0 || self.sort_enabled)
    }
}

fn scale(v: i32, dpi: u32) -> i32 {
    (v * dpi as i32 + 48) / 96
}

/// The two buttons' rectangles (client coordinates) in a bar `w` by `h`: squares at the right end, Details first.
fn button_rects(w: i32, h: i32, dpi: u32) -> [RECT; 2] {
    // The window plan can temporarily hide the whole band. No synthetic
    // one-pixel target should survive while its client has no area.
    if w <= 0 || h <= 0 {
        return [RECT::default(); 2];
    }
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
                lpszClassName: w!("FileboxStatus"),
                ..Default::default()
            };
            RegisterClassW(&wc);
        });
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("FileboxStatus"),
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
        .enumerate()
        .find(|(i, r)| st.enabled(*i) && x >= r.left && x < r.right && y >= r.top && y < r.bottom)
        .map(|(i, _)| i)
}

/// Runs button `i`'s command in the window above.
unsafe fn press(hwnd: HWND, i: usize) {
    let st = state(hwnd);
    if st.is_null() || i >= BUTTONS.len() || !(*st).enabled(i) {
        return;
    }
    let mut rc = RECT::default();
    if GetClientRect(hwnd, &mut rc).is_err() || rc.right <= 0 || rc.bottom <= 0 {
        return;
    }
    let cmd = (*st).definitions()[i].1;
    let origin = if (*st).menus { hwnd.0 as isize } else { 0 };
    if let Ok(parent) = GetParent(hwnd) {
        SendMessageW(
            parent,
            WM_COMMAND,
            Some(WPARAM(cmd as usize)),
            Some(LPARAM(origin)),
        );
    }
}

/// Screen anchor at the upper edge of a displayed menu square; the popup
/// opens upwards so the status bar itself remains visible.
pub(crate) unsafe fn menu_anchor(hwnd: HWND, cmd: u16) -> Option<(i32, i32)> {
    let st = state(hwnd);
    if st.is_null() || !(*st).menus {
        return None;
    }
    let i = MENUS.iter().position(|(_, id, _, _)| *id == cmd)?;
    if !(*st).enabled(i) {
        return None;
    }
    let mut rc = RECT::default();
    GetClientRect(hwnd, &mut rc).ok()?;
    if rc.right <= 0 || rc.bottom <= 0 {
        return None;
    }
    let r = button_rects(rc.right, rc.bottom, GetDpiForWindow(hwnd).max(96))[i];
    let mut pts = [
        POINT {
            x: r.left,
            y: r.top,
        },
        POINT {
            x: r.right,
            y: r.bottom,
        },
    ];
    MapWindowPoints(Some(hwnd), None, &mut pts);
    let r = RECT {
        left: pts[0].x,
        top: pts[0].y,
        right: pts[1].x,
        bottom: pts[1].y,
    };
    Some((crate::rtl::menu_x(&r), r.top))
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
    set_buttons(hwnd, shown, false, active, false);
}

pub(crate) fn set_menu_buttons(hwnd: HWND, sort_enabled: bool) {
    set_buttons(hwnd, true, true, None, sort_enabled);
}

fn set_buttons(hwnd: HWND, shown: bool, menus: bool, active: Option<usize>, sort_enabled: bool) {
    unsafe {
        let st = state(hwnd);
        if st.is_null()
            || ((*st).buttons == shown
                && (*st).active == active
                && (*st).menus == menus
                && (*st).sort_enabled == sort_enabled)
        {
            return;
        }
        let st = &mut *st;
        // The tooltip stores pointers into the label buffers; retire the old
        // control before replacing strings when the button meaning changes.
        if st.menus != menus && !st.tip.is_invalid() {
            let _ = DestroyWindow(st.tip);
            st.tip = HWND::default();
        }
        st.buttons = shown;
        st.menus = menus;
        st.sort_enabled = sort_enabled;
        st.active = active;
        st.hot = None;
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
                for (i, &(name, _, chord, _)) in
                    (if menus { &MENUS } else { &BUTTONS }).iter().enumerate()
                {
                    let label = if chord.is_empty() {
                        tr(name).to_string()
                    } else {
                        format!("{} ({chord})", tr(name))
                    };
                    st.tips[i] = label.encode_utf16().chain([0]).collect();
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
    if w <= 0 || h <= 0 {
        return (RECT::default(), RECT::default());
    }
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
                | if text.is_empty() || rect.bottom <= rect.top {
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
        for (i, (&(name, _, chord, _), rect)) in st.definitions().iter().zip(rects).enumerate() {
            t.items.push(access::Item {
                name: tr(name).to_string(),
                role: if st.menus {
                    ROLE_SYSTEM_BUTTONMENU
                } else {
                    ROLE_SYSTEM_PUSHBUTTON
                },
                state: (if st.menus { STATE_SYSTEM_HASPOPUP } else { 0 })
                    | (if rect.bottom <= rect.top {
                        STATE_SYSTEM_INVISIBLE.0 | STATE_SYSTEM_UNAVAILABLE.0
                    } else if st.enabled(i) {
                        STATE_SYSTEM_FOCUSABLE.0
                    } else {
                        STATE_SYSTEM_UNAVAILABLE.0
                    })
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
        for (i, (r, &(_, _, _, glyph))) in
            button_rects(w, h, dpi).iter().zip(st.definitions()).enumerate()
        {
            let on = st.active == Some(i);
            if on || st.hot == Some(i) {
                crate::theme::fill_round(
                    mem,
                    r,
                    if on {
                        st.theme.selection
                    } else {
                        crate::theme::hover(&st.theme)
                    },
                    crate::theme::chrome_radius(dpi),
                );
            }
            // The active view uses the same one-DIP mark as the command bar.
            if on {
                let inset = scale(12, dpi).min((r.right - r.left) / 5);
                let bar = RECT {
                    left: r.left + inset,
                    top: r.bottom - scale(1, dpi).max(1),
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
            let ink = if !st.enabled(i) {
                crate::theme::disabled_ink(&st.theme)
            } else if on {
                crate::theme::checked_ink(&st.theme)
            } else {
                st.theme.secondary_text
            };
            SetTextColor(mem, COLORREF(ink));
            let mut gr = *r;
            if st.theme.contrast.is_some()
                || !crate::line_icons::draw(
                    mem,
                    glyph as u32,
                    &gr,
                    scale(crate::theme::glyph_px() - 2, dpi),
                    ink,
                )
            {
                let g = String::from_utf16_lossy(&[glyph]);
                crate::theme::draw_text(
                    mem,
                    &g,
                    &mut gr,
                    DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_NOPREFIX,
                );
            }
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
                menus: false,
                sort_enabled: false,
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
#[path = "statusbar_tests.rs"]
mod tests;

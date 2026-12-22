//! Breadcrumb path bar, window class "RexCrumbs": a borderless rounded field of pill-shaped crumbs.
//!
//! The parent owns the text Edit and overlays it when it receives `CN_EDIT`.

use std::ffi::c_void;
use std::mem::size_of;
use std::sync::Once;

use rexplorer_core::access;
use rexplorer_core::i18n::tr;
use rexplorer_core::settings::{Contrast, Theme};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Accessibility::{ROLE_SYSTEM_PUSHBUTTON, ROLE_SYSTEM_TOOLBAR};
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SetFocus,
    TME_LEAVE,
    TRACKMOUSEEVENT,
    TrackMouseEvent,
    VIRTUAL_KEY,
    VK_DOWN,
    VK_END,
    VK_ESCAPE,
    VK_HOME,
    VK_LEFT,
    VK_RETURN,
    VK_RIGHT,
    VK_SPACE,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{Result, w};

use crate::theme::fill_round;

/// The user clicked crumb `index`.
pub const CN_CRUMB: u32 = 0x9011;
/// The user clicked the empty area and wants to type a path.
pub const CN_EDIT: u32 = 0x9012;
/// The user clicked the chevron after crumb `index` (the "..." crumb reports index 0).
pub const CN_DROPDOWN: u32 = 0x9013;

/// A dropdown asked by keyboard for crumb `index`; place it with `menu_point`.
pub const CN_DROPDOWN_KEY: u32 = 0x9014;

/// The user right-clicked the bar: its Copy address and Edit address menu, at the cursor.
pub const CN_CONTEXT: u32 = 0x9015;

/// The same asked by keyboard (Shift+F10, the Menu key) with crumb `index` focused; place it with `menu_point`.
pub const CN_CONTEXT_KEY: u32 = 0x9016;

/// The `CN_DROPDOWN` index of the folder icon left of the crumbs: the desktop's places (Explorer's root chevron).
pub const ROOT: usize = usize::MAX;

#[repr(C)]
pub struct NmCrumb {
    pub hdr: NMHDR,
    pub index: usize,
}

pub fn height(dpi: u32) -> i32 {
    32 * dpi as i32 / 96
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Hit {
    Crumb(usize),
    Chevron(usize),
    Overflow,
    Empty,
}

/// Rects are horizontal only (top and bottom are 0) and start at x = 0; the painter supplies the vertical extent.
pub struct CrumbLayout {
    pub first_visible: usize,
    pub items: Vec<(RECT, RECT)>,
}

impl CrumbLayout {
    pub fn hit(&self, x: i32) -> Hit {
        let inside = |r: &RECT| x >= r.left && x < r.right;
        if self.first_visible > 0 && x >= 0 && self.items.first().is_some_and(|(c, _)| x < c.left) {
            return Hit::Overflow;
        }
        for (k, (c, ch)) in self.items.iter().enumerate() {
            if inside(c) {
                return Hit::Crumb(self.first_visible + k);
            }
            if inside(ch) {
                return Hit::Chevron(self.first_visible + k);
            }
        }
        Hit::Empty
    }
}

/// `widths` are measured text widths. A crumb is its text plus `pad` on both sides, followed by a chevron slot of
/// `chevron + pad`. Every crumb but the last gets at most `max_text` of text (the painter ends a longer one with an
/// ellipsis). When not everything fits, crumbs drop from the left and an overflow slot of `chevron + 2*pad` leads, until
/// the last crumb shows whole; when it cannot even alone, they drop only until it has `max_text` of room, and it gets
/// whatever is left, cut.
pub fn layout(widths: &[i32], chevron: i32, pad: i32, avail: i32, max_text: i32) -> CrumbLayout {
    let n = widths.len();
    let full = |i: usize| widths[i] + 2 * pad;
    let crumb_w = |i: usize| widths[i].min(max_text) + 2 * pad;
    let slot = chevron + 2 * pad;
    // The first crumb shown when the last one claims `last` of width.
    let first_fitting = |last: i32| {
        (0..n).find(|&s| {
            let ancestors: i32 = (s..n.saturating_sub(1)).map(|i| crumb_w(i) + chevron + pad).sum();
            ancestors + last + chevron + pad + if s > 0 { slot } else { 0 } <= avail
        })
    };
    let first = match n.checked_sub(1) {
        Some(l) => first_fitting(full(l)).or_else(|| first_fitting(crumb_w(l))).unwrap_or(l),
        None => 0,
    };
    let mut x = if first > 0 { slot } else { 0 };
    let mut items = Vec::new();
    for i in first..n {
        let w = if i + 1 == n {
            full(i).min(avail - x - chevron - pad).max(2 * pad)
        } else {
            crumb_w(i)
        };
        let c = RECT {
            left: x,
            top: 0,
            right: x + w,
            bottom: 0,
        };
        let ch = RECT {
            left: c.right,
            top: 0,
            right: c.right + chevron + pad,
            bottom: 0,
        };
        x = ch.right;
        items.push((c, ch));
    }
    CrumbLayout {
        first_visible: first,
        items,
    }
}

fn blend(a: u32, b: u32, t: f32) -> u32 {
    let mix = |s: u32| {
        ((((a >> s) & 0xFF) as f32) * (1.0 - t) + (((b >> s) & 0xFF) as f32) * t).round() as u32
    };
    mix(0) | (mix(8) << 8) | (mix(16) << 16)
}

struct State {
    /// Behind the field's rounded corners (the header).
    background: u32,
    /// The field itself.
    surface: u32,
    text: u32,
    secondary: u32,
    selection: u32,
    hover_fill: u32,
    accent: u32,
    /// Some while a Windows contrast theme is on.
    contrast: Option<Contrast>,
    /// The whole theme, for the field's edge and the focus stroke.
    theme: Theme,
    font: HFONT,
    /// `font` at 600 weight, for the current folder; made from it on WM_SETFONT.
    bold: HFONT,
    /// The address Edit over the field has the keyboard focus (`set_edit_focus`).
    edit_focus: bool,
    icon: Option<HICON>,
    crumbs: Vec<String>,
    layout: CrumbLayout,
    origin: i32,
    hover: Hit,
    tracking: bool,
    /// The crumb the keyboard is on, while the control has the focus.
    focus: usize,
    focused: bool,
    acc: Option<access::Server>,
    /// The tooltip showing a trimmed crumb's full name, made with the first one; its tools are `tips` (crumb index,
    /// client rect).
    tip: HWND,
    tips: Vec<(usize, RECT)>,
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

unsafe fn state<'a>(hwnd: HWND) -> Option<&'a mut State> {
    unsafe { (GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut State).as_mut() }
}

pub fn create(parent: HWND, id: usize) -> Result<HWND> {
    static REGISTER: Once = Once::new();
    unsafe {
        let hinst = GetModuleHandleW(None)?.into();
        REGISTER.call_once(|| {
            let wc = WNDCLASSW {
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(wndproc),
                hInstance: hinst,
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                lpszClassName: w!("RexCrumbs"),
                ..Default::default()
            };
            RegisterClassW(&wc);
        });
        let t = Theme::light();
        let st = Box::into_raw(Box::new(State {
            background: t.background,
            surface: t.surface,
            text: t.text,
            secondary: t.secondary_text,
            selection: t.selection,
            hover_fill: crate::theme::hover(&t),
            accent: t.accent,
            contrast: t.contrast,
            theme: t.clone(),
            font: HFONT::default(),
            bold: HFONT::default(),
            edit_focus: false,
            icon: None,
            crumbs: Vec::new(),
            layout: CrumbLayout {
                first_visible: 0,
                items: Vec::new(),
            },
            origin: 0,
            hover: Hit::Empty,
            tracking: false,
            focus: 0,
            focused: false,
            acc: None,
            tip: HWND::default(),
            tips: Vec::new(),
        }));
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("RexCrumbs"),
            None,
            WS_CHILD | WS_VISIBLE,
            0,
            0,
            0,
            0,
            Some(parent),
            Some(HMENU(id as *mut c_void)),
            Some(hinst),
            Some(st as *const c_void),
        )
    }
}

pub fn set_theme(hwnd: HWND, t: &Theme) {
    unsafe {
        if let Some(s) = state(hwnd) {
            s.background = t.background;
            s.surface = t.surface;
            s.text = t.text;
            s.secondary = t.secondary_text;
            s.selection = t.selection;
            s.hover_fill = crate::theme::hover(t);
            s.accent = t.accent;
            s.contrast = t.contrast;
            s.theme = t.clone();
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
    }
}

/// The address Edit over the field took (true) or lost the keyboard focus: the field's edge shows it.
pub fn set_edit_focus(hwnd: HWND, on: bool) {
    unsafe {
        if let Some(s) = state(hwnd).filter(|s| s.edit_focus != on) {
            s.edit_focus = on;
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
    }
}

/// Returns whether the crumbs changed with the keyboard on them (Enter on a crumb went there): the focus is then on the
/// last crumb, the place shown, for `read_focus` once that place has loaded.
pub fn set_crumbs(hwnd: HWND, crumbs: &[String]) -> bool {
    unsafe {
        let Some(s) = state(hwnd) else { return false };
        let moved = s.focused && !crumbs.is_empty() && s.crumbs != crumbs;
        s.crumbs = crumbs.to_vec();
        // The tools hold the old names; the next paint adds them again (same index and rect would be kept).
        sync_tips(hwnd, s, Vec::new());
        let last = s.crumbs.len().saturating_sub(1);
        s.focus = if moved { last } else { s.focus.min(last) };
        s.hover = Hit::Empty;
        let _ = InvalidateRect(Some(hwnd), None, false);
        access::event(EVENT_OBJECT_REORDER, hwnd, None);
        moved
    }
}

/// Has a screen reader read the focused crumb again.
pub fn read_focus(hwnd: HWND) {
    let focus = unsafe { state(hwnd) }
        .filter(|s| s.focused && !s.crumbs.is_empty())
        .map(|s| s.focus);
    if focus.is_some() {
        access::reread(hwnd, focus);
    }
}

/// Not owned: the caller keeps the icon alive while it is set.
pub fn set_icon(hwnd: HWND, icon: Option<HICON>) {
    unsafe {
        if let Some(s) = state(hwnd) {
            s.icon = icon;
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
    }
}

/// Where the keyboard focus goes from crumb `cur` among the crumbs `first..first + shown` the layout shows; hidden
/// crumbs are skipped, and nothing wraps.
fn step(cur: usize, first: usize, shown: usize, key: VIRTUAL_KEY) -> usize {
    if shown == 0 {
        return cur;
    }
    let last = first + shown - 1;
    let cur = cur.clamp(first, last);
    match key {
        VK_LEFT => cur.saturating_sub(1).max(first),
        VK_RIGHT => (cur + 1).min(last),
        VK_HOME => first,
        VK_END => last,
        _ => cur,
    }
}

/// Screen point under crumb `index` (its left, bottom edge) for a keyboard-opened dropdown.
pub fn menu_point(hwnd: HWND, index: usize) -> POINT {
    unsafe {
        let mut p = POINT::default();
        if let Some(st) = state(hwnd) {
            let k = index.checked_sub(st.layout.first_visible).and_then(|k| st.layout.items.get(k));
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            p = POINT {
                x: st.origin + k.map_or(0, |(c, _)| c.left),
                y: rc.bottom,
            };
        }
        let _ = ClientToScreen(hwnd, &mut p);
        p
    }
}

/// Marks the crumb under screen point `pt` (None: none) as where a drag would drop, drawn as the hover: no mouse message
/// reaches the bar during a drag.
pub fn drag_mark(hwnd: HWND, pt: Option<POINT>) {
    let crumb = pt.and_then(|p| crumb_at_screen(hwnd, p.x, p.y));
    unsafe {
        if let Some(st) = state(hwnd) {
            set_hover(hwnd, st, crumb.map_or(Hit::Empty, Hit::Crumb));
        }
    }
}

/// Crumb under screen point (x, y); not a chevron, the overflow or the empty field.
pub fn crumb_at_screen(hwnd: HWND, x: i32, y: i32) -> Option<usize> {
    unsafe {
        let st = state(hwnd)?;
        let mut p = POINT { x, y };
        let _ = ScreenToClient(hwnd, &mut p);
        match st.layout.hit(p.x - st.origin) {
            Hit::Crumb(i) => Some(i),
            _ => None,
        }
    }
}

unsafe fn notify(hwnd: HWND, code: u32, index: usize) {
    unsafe {
        let id = GetWindowLongPtrW(hwnd, GWLP_ID) as usize;
        let nm = NmCrumb {
            hdr: NMHDR {
                hwndFrom: hwnd,
                idFrom: id,
                code,
            },
            index,
        };
        if let Ok(parent) = GetParent(hwnd) {
            access::send_own(
                parent,
                WM_NOTIFY,
                WPARAM(id),
                LPARAM(&nm as *const _ as isize),
            );
        }
    }
}

unsafe fn acc_tree(hwnd: HWND, st: &State, t: &mut access::Tree) {
    unsafe {
        let mut rc = RECT::default();
        let _ = GetClientRect(hwnd, &mut rc);
        t.name = tr("tb.address_name").into();
        t.role = ROLE_SYSTEM_TOOLBAR;
        t.focusable = true;
        t.focus = (st.focused && !st.crumbs.is_empty()).then_some(st.focus);
        for (i, text) in st.crumbs.iter().enumerate() {
            // The layout is only computed in paint and can be stale: a crumb it does not cover is reported hidden.
            let shown = i.checked_sub(st.layout.first_visible).and_then(|k| st.layout.items.get(k));
            let (state, rect) = match shown {
                Some((c, _)) => (
                    0,
                    RECT {
                        left: st.origin + c.left,
                        top: 0,
                        right: st.origin + c.right,
                        bottom: rc.bottom,
                    },
                ),
                None => (STATE_SYSTEM_INVISIBLE.0, RECT::default()),
            };
            t.items.push(access::Item {
                name: text.clone(),
                role: ROLE_SYSTEM_PUSHBUTTON,
                state,
                rect,
                action: tr("tb.action_open"),
                ..Default::default()
            });
        }
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        if msg == WM_NCCREATE {
            let cs = &*(lparam.0 as *const CREATESTRUCTW);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
            return LRESULT(1);
        }
        if msg == WM_NCDESTROY {
            let p = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) as *mut State;
            if !p.is_null() {
                if !(*p).bold.is_invalid() {
                    let _ = DeleteObject((*p).bold.into());
                }
                drop(Box::from_raw(p));
            }
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        let Some(st) = state(hwnd) else {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        };
        match msg {
            WM_ERASEBKGND => return LRESULT(1),
            WM_GETOBJECT if access::is_client(lparam) => {
                return st.acc.get_or_insert_with(|| access::Server::new(hwnd)).answer(wparam);
            }
            access::WM_ACC_ITEMS if access::own_send(hwnd, msg, lparam) => {
                acc_tree(hwnd, st, &mut *(lparam.0 as *mut access::Tree));
                return LRESULT(1);
            }
            access::WM_ACC_INVOKE => {
                if wparam.0 < st.crumbs.len() {
                    notify(hwnd, CN_CRUMB, wparam.0);
                }
            }
            WM_SETFONT => {
                st.font = HFONT(wparam.0 as *mut c_void);
                if !st.bold.is_invalid() {
                    let _ = DeleteObject(st.bold.into());
                }
                let mut lf = LOGFONTW::default();
                let got = GetObjectW(
                    st.font.into(),
                    size_of::<LOGFONTW>() as i32,
                    Some(&mut lf as *mut _ as *mut c_void),
                ) > 0;
                lf.lfWeight = 600;
                st.bold = if got {
                    CreateFontIndirectW(&lf)
                } else {
                    HFONT::default()
                };
                // The tooltip is text too: without a font of its own it stays at the system's size at every text size.
                if !st.tip.is_invalid() {
                    SendMessageW(st.tip, WM_SETFONT, Some(wparam), Some(LPARAM(1)));
                }
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            WM_PAINT => paint(hwnd, st),
            WM_SETFOCUS | WM_KILLFOCUS => {
                st.focused = msg == WM_SETFOCUS;
                if st.focused {
                    st.focus = st.crumbs.len().saturating_sub(1);
                    if !st.crumbs.is_empty() {
                        access::event(EVENT_OBJECT_FOCUS, hwnd, Some(st.focus));
                    }
                }
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            WM_KEYDOWN | WM_SYSKEYDOWN => {
                let key = crate::rtl::key(VIRTUAL_KEY(wparam.0 as u16));
                match key {
                    // Left past the first shown crumb, with crumbs hidden behind the "...", opens that overflow menu.
                    VK_LEFT
                        if msg == WM_KEYDOWN
                            && st.layout.first_visible > 0
                            && st.focus <= st.layout.first_visible =>
                    {
                        notify(hwnd, CN_DROPDOWN_KEY, 0)
                    }
                    VK_LEFT | VK_RIGHT | VK_HOME | VK_END if msg == WM_KEYDOWN => {
                        // The layout is from the last paint: never step past the crumbs there are now.
                        let shown = st
                            .layout
                            .items
                            .len()
                            .min(st.crumbs.len().saturating_sub(st.layout.first_visible));
                        let to = step(st.focus, st.layout.first_visible, shown, key);
                        if to != st.focus {
                            st.focus = to;
                            let _ = InvalidateRect(Some(hwnd), None, false);
                            access::event(EVENT_OBJECT_FOCUS, hwnd, Some(to));
                        }
                    }
                    VK_RETURN if msg == WM_KEYDOWN && st.focus < st.crumbs.len() => {
                        notify(hwnd, CN_CRUMB, st.focus)
                    }
                    // Down and Alt+Down (a system key), and Space; Alt+Space and Alt+F4 stay the window's.
                    VK_DOWN if st.focus < st.crumbs.len() => {
                        notify(hwnd, CN_DROPDOWN_KEY, st.focus)
                    }
                    VK_SPACE if msg == WM_KEYDOWN && st.focus < st.crumbs.len() => {
                        notify(hwnd, CN_DROPDOWN_KEY, st.focus)
                    }
                    VK_ESCAPE if msg == WM_KEYDOWN => {
                        // The main window hands the focus on to the view.
                        if let Ok(parent) = GetParent(hwnd) {
                            let _ = SetFocus(Some(parent));
                        }
                    }
                    _ => return DefWindowProcW(hwnd, msg, wparam, lparam),
                }
            }
            // The keyboard's menu comes with (-1, -1) in the low 32 bits only.
            WM_CONTEXTMENU => {
                let code = if lparam.0 as i32 == -1 {
                    CN_CONTEXT_KEY
                } else {
                    CN_CONTEXT
                };
                notify(hwnd, code, st.focus.min(st.crumbs.len().saturating_sub(1)));
            }
            WM_MOUSEMOVE => {
                if !st.tracking {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    st.tracking = TrackMouseEvent(&mut tme).is_ok();
                }
                let x = (lparam.0 & 0xFFFF) as i16 as i32;
                set_hover(hwnd, st, st.layout.hit(x - st.origin));
            }
            WM_MOUSELEAVE => {
                st.tracking = false;
                set_hover(hwnd, st, Hit::Empty);
            }
            WM_LBUTTONDOWN => {
                let x = (lparam.0 & 0xFFFF) as i16 as i32;
                match st.layout.hit(x - st.origin) {
                    // The icon, when it shows (not on an archive or search page).
                    Hit::Empty if x < st.origin && st.icon.is_some() => {
                        notify(hwnd, CN_DROPDOWN, ROOT)
                    }
                    Hit::Crumb(i) => notify(hwnd, CN_CRUMB, i),
                    Hit::Chevron(i) => notify(hwnd, CN_DROPDOWN, i),
                    Hit::Overflow => notify(hwnd, CN_DROPDOWN, 0),
                    Hit::Empty => notify(hwnd, CN_EDIT, 0),
                }
            }
            _ => return DefWindowProcW(hwnd, msg, wparam, lparam),
        }
        LRESULT(0)
    }
}

/// Makes the tooltip's tools the crumbs in `want` (crumb index, client rect), each with its whole name.
unsafe fn sync_tips(hwnd: HWND, st: &mut State, want: Vec<(usize, RECT)>) {
    if st.tips == want {
        return;
    }
    unsafe {
        if st.tip.is_invalid() {
            let style = WS_POPUP | WINDOW_STYLE(TTS_ALWAYSTIP | TTS_NOPREFIX);
            let Ok(tip) = CreateWindowExW(
                WS_EX_TOPMOST | crate::rtl::layout(),
                TOOLTIPS_CLASSW,
                None,
                style,
                0,
                0,
                0,
                0,
                Some(hwnd),
                None,
                None,
                None,
            ) else {
                return;
            };
            st.tip = tip;
            if !st.font.is_invalid() {
                SendMessageW(
                    tip,
                    WM_SETFONT,
                    Some(WPARAM(st.font.0 as usize)),
                    Some(LPARAM(1)),
                );
            }
        }
        let info = |i: usize, rect: RECT, text: *mut u16| TTTOOLINFOW {
            cbSize: size_of::<TTTOOLINFOW>() as u32,
            uFlags: TTF_SUBCLASS,
            hwnd,
            uId: i,
            rect,
            lpszText: windows::core::PWSTR(text),
            ..Default::default()
        };
        for &(i, r) in &st.tips {
            SendMessageW(
                st.tip,
                TTM_DELTOOLW,
                None,
                Some(LPARAM(
                    &info(i, r, std::ptr::null_mut()) as *const _ as isize
                )),
            );
        }
        for &(i, r) in &want {
            // The tooltip keeps its own copy of the text.
            let mut text: Vec<u16> = st.crumbs.get(i).map_or_else(Vec::new, |c| wide(c));
            text.push(0);
            SendMessageW(
                st.tip,
                TTM_ADDTOOLW,
                None,
                Some(LPARAM(&info(i, r, text.as_mut_ptr()) as *const _ as isize)),
            );
        }
        st.tips = want;
    }
}

unsafe fn set_hover(hwnd: HWND, st: &mut State, h: Hit) {
    if st.hover != h {
        st.hover = h;
        unsafe {
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
    }
}

/// Glyph font at `height` pixels: Segoe Fluent Icons, or Segoe MDL2 Assets when that face is missing.
unsafe fn glyph_font(hdc: HDC, height: i32) -> HFONT {
    unsafe {
        let make = |face| {
            CreateFontW(
                -height,
                0,
                0,
                0,
                FW_NORMAL.0 as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                CLEARTYPE_QUALITY,
                DEFAULT_PITCH.0 as u32,
                face,
            )
        };
        let f = make(w!("Segoe Fluent Icons"));
        let old = SelectObject(hdc, f.into());
        let mut buf = [0u16; 64];
        let n = GetTextFaceW(hdc, Some(&mut buf)).clamp(0, 63) as usize;
        SelectObject(hdc, old);
        if String::from_utf16_lossy(&buf[..n]).trim_end_matches('\0') == "Segoe Fluent Icons" {
            return f;
        }
        let _ = DeleteObject(f.into());
        make(w!("Segoe MDL2 Assets"))
    }
}

unsafe fn text_width(hdc: HDC, s: &[u16]) -> i32 {
    // An empty text's buffer pointer is dangling: GDI must not be handed one.
    if s.is_empty() {
        return 0;
    }
    let mut sz = SIZE::default();
    unsafe {
        let _ = GetTextExtentPoint32W(hdc, s, &mut sz);
    }
    sz.cx
}

unsafe fn paint(hwnd: HWND, st: &mut State) {
    unsafe {
        let mut ps = PAINTSTRUCT::default();
        let hdc = BeginPaint(hwnd, &mut ps);
        let mut rc = RECT::default();
        let _ = GetClientRect(hwnd, &mut rc);
        let (cw, ch) = (rc.right, rc.bottom);
        let dpi = GetDpiForWindow(hwnd).max(96) as i32;
        let s = |v: i32| v * dpi / 96;

        let mem = CreateCompatibleDC(Some(hdc));
        let bmp = CreateCompatibleBitmap(hdc, cw.max(1), ch.max(1));
        let old_bmp = SelectObject(mem, bmp.into());
        crate::rtl::match_dc(mem, hdc);

        // The field: a surface pill with a 1 px edge, the secondary text under the pointer, a 2 px focus stroke while
        // the address Edit over it has the focus. outline_round includes right and bottom: one pixel in keeps them in.
        let bg = CreateSolidBrush(COLORREF(st.background));
        FillRect(mem, &rc, bg);
        fill_round(mem, &rc, st.surface, s(8));
        let edge = RECT {
            right: cw - 1,
            bottom: ch - 1,
            ..rc
        };
        if st.edit_focus {
            crate::theme::outline_round(
                mem,
                &edge,
                crate::theme::focus_color(&st.theme, st.surface),
                s(8),
                s(2).max(1),
            );
        } else {
            let hot = if st.tracking {
                st.contrast.map_or(st.secondary, |c| c.hot)
            } else {
                crate::theme::field_edge(&st.theme)
            };
            crate::theme::outline_round(mem, &edge, hot, s(8), 1);
        }

        let text_font = if st.font.is_invalid() {
            HFONT(GetStockObject(DEFAULT_GUI_FONT).0)
        } else {
            st.font
        };
        let glyph = glyph_font(mem, s(12));
        SetBkMode(mem, TRANSPARENT);

        let (ix, iy) = (s(8), (ch - s(16)) / 2);
        match st.icon {
            Some(icon) => {
                let _ = DrawIconEx(
                    mem,
                    ix,
                    iy,
                    icon,
                    s(16),
                    s(16),
                    0,
                    None,
                    DI_NORMAL | DI_NOMIRROR,
                );
            }
            None => {
                let accent = CreateSolidBrush(COLORREF(st.accent));
                FillRect(
                    mem,
                    &RECT {
                        left: ix,
                        top: iy,
                        right: ix + s(16),
                        bottom: iy + s(16),
                    },
                    accent,
                );
                let _ = DeleteObject(accent.into());
            }
        }
        st.origin = ix + s(16) + s(4);

        let bold_font = if st.bold.is_invalid() {
            text_font
        } else {
            st.bold
        };
        let old_font = SelectObject(mem, text_font.into());
        // The current folder is measured in the weight it is drawn in.
        let widths: Vec<i32> = st
            .crumbs
            .iter()
            .enumerate()
            .map(|(i, c)| {
                SelectObject(
                    mem,
                    if i + 1 == st.crumbs.len() {
                        bold_font
                    } else {
                        text_font
                    }
                    .into(),
                );
                text_width(mem, &wide(c))
            })
            .collect();
        SelectObject(mem, glyph.into());
        let chevron = crate::rtl::glyph('\u{E76C}').to_string();
        // Each chevron opens a menu: at least a 20 px target.
        let chevron_w = text_width(mem, &wide(&chevron)).max(s(20) - s(8));
        // A long folder name gets at most 160 px (at 96 dpi and 100 % text) unless it is the current folder.
        let max_text = s(160) * crate::theme::text_scale() as i32 / 100;
        st.layout = layout(&widths, chevron_w, s(8), cw - st.origin - s(4), max_text);
        if !st.layout.items.is_empty() {
            st.focus = st.focus.clamp(
                st.layout.first_visible,
                st.layout.first_visible + st.layout.items.len() - 1,
            );
        }
        // A trimmed crumb shows its whole name in a tooltip (its accessible name is always the whole name).
        let trimmed: Vec<(usize, RECT)> = (st.layout.items.iter().enumerate())
            .filter(|(k, (c, _))| c.right - c.left - 2 * s(8) < widths[st.layout.first_visible + k])
            .map(|(k, (c, _))| {
                (
                    st.layout.first_visible + k,
                    RECT {
                        left: c.left + st.origin,
                        top: 0,
                        right: c.right + st.origin,
                        bottom: ch,
                    },
                )
            })
            .collect();
        sync_tips(hwnd, st, trimmed);

        // Each crumb is its own pill, 28 px in the 32 px field (both grow with the text size): hover fill, the
        // current folder (last crumb) in the selection color.
        let top = (ch - ch * 28 / 32) / 2;
        let (bottom, origin) = (top + ch * 28 / 32, st.origin);
        let at = |r: &RECT| RECT {
            left: r.left + origin,
            top,
            right: r.right + origin,
            bottom,
        };
        let first = st.layout.first_visible;
        let last = st.crumbs.len().checked_sub(1);
        // The current folder is the semibold crumb; a contrast theme keeps its selection fill.
        if let (Some((c, _)), true) = (st.layout.items.last(), st.contrast.is_some()) {
            fill_round(mem, &at(c), st.selection, s(6));
        }
        let hover_rect = match st.hover {
            Hit::Crumb(i) if i >= first && Some(i) != last => {
                st.layout.items.get(i - first).map(|(c, _)| at(c))
            }
            Hit::Chevron(i) if i >= first => st.layout.items.get(i - first).map(|(_, k)| at(k)),
            Hit::Overflow => st.layout.items.first().map(|(c, _)| {
                at(&RECT {
                    left: 0,
                    top: 0,
                    right: c.left,
                    bottom: 0,
                })
            }),
            _ => None,
        };
        if let Some(r) = hover_rect {
            fill_round(mem, &r, st.hover_fill, s(6));
            if let Some(c) = st.contrast {
                crate::theme::outline_round(mem, &r, c.hot, s(6), (dpi / 96).max(1));
            }
        }

        let flags = DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_NOPREFIX;
        let chevron_color = if st.contrast.is_some() {
            st.text
        } else {
            st.secondary
        };
        if first > 0
            && let Some((c, _)) = st.layout.items.first()
        {
            let mut r = at(&RECT {
                left: 0,
                top: 0,
                right: c.left,
                bottom: 0,
            });
            SelectObject(mem, text_font.into());
            SetTextColor(mem, COLORREF(st.text));
            DrawTextW(mem, &mut wide("\u{2026}"), &mut r, flags);
        }
        for (k, (c, chev)) in st.layout.items.iter().enumerate() {
            let (mut cr, mut kr) = (at(c), at(chev));
            let is_last = k + 1 == st.layout.items.len();
            SelectObject(mem, if is_last { bold_font } else { text_font }.into());
            let current = st.contrast.filter(|_| is_last);
            SetTextColor(mem, COLORREF(current.map_or(st.text, |c| c.highlight_text)));
            // Inside the padding, so a trimmed name ends with an ellipsis instead of running into the chevron.
            cr.left += s(8);
            cr.right -= s(8);
            // A crumb can be empty while a folder's name is still unknown (a start on Home crashed here, 2026-11-13).
            crate::theme::draw_text(mem, &st.crumbs[first + k], &mut cr, flags | DT_END_ELLIPSIS);
            SelectObject(mem, glyph.into());
            SetTextColor(mem, COLORREF(chevron_color));
            DrawTextW(mem, &mut wide(&chevron), &mut kr, flags);
        }

        if st.focused
            && let Some((c, _)) = st.focus.checked_sub(first).and_then(|k| st.layout.items.get(k))
        {
            let fill = if st.contrast.is_some() && st.focus + 1 == st.crumbs.len() {
                st.selection
            } else {
                st.surface
            };
            crate::theme::focus_ring(mem, &at(c), &st.theme, fill, s(6), dpi as u32);
        }

        SelectObject(mem, old_font);
        let _ = BitBlt(hdc, 0, 0, cw, ch, Some(mem), 0, 0, SRCCOPY);
        SelectObject(mem, old_bmp);
        let _ = DeleteObject(glyph.into());
        let _ = DeleteObject(bg.into());
        let _ = DeleteObject(bmp.into());
        let _ = DeleteDC(mem);
        let _ = EndPaint(hwnd, &ps);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crumb_at_screen_only_crumbs() {
        unsafe {
            let parent = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                windows::core::PCWSTR::null(),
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
            let h = create(parent, 7).unwrap();
            let _ = MoveWindow(h, 0, 0, 600, 32, false);
            let l = layout(&[40, 50], 10, 8, 500, i32::MAX);
            let (c1, chevron0) = (l.items[1].0, l.items[0].1);
            state(h).unwrap().layout = l;
            state(h).unwrap().origin = 30;
            let screen = |x: i32| {
                let mut p = windows::Win32::Foundation::POINT { x, y: 5 };
                let _ = ClientToScreen(h, &mut p);
                p
            };
            let p = screen(30 + c1.left + 1);
            assert_eq!(crumb_at_screen(h, p.x, p.y), Some(1));
            let p = screen(30 + chevron0.left + 1);
            assert_eq!(crumb_at_screen(h, p.x, p.y), None, "a chevron");
            // A trimmed crumb's tooltip: new crumbs drop the tools holding the old names, even at the same index and rect.
            let want = vec![(
                0,
                RECT {
                    left: 30,
                    top: 0,
                    right: 70,
                    bottom: 32,
                },
            )];
            sync_tips(h, state(h).unwrap(), want.clone());
            assert_eq!(state(h).unwrap().tips, want);
            set_crumbs(h, &["Other".into(), "Folder".into()]);
            assert!(state(h).unwrap().tips.is_empty());
            let _ = DestroyWindow(parent);
        }
    }

    #[test]
    fn layout_all_fit() {
        let l = layout(&[40, 30, 50], 10, 5, 1000, i32::MAX);
        assert_eq!(l.first_visible, 0);
        assert_eq!(l.items.len(), 3);
        assert!(l.items.windows(2).all(|p| p[1].0.left > p[0].0.left));
        assert!(l.items.iter().all(|(c, k)| k.left == c.right && k.right > k.left));
    }

    #[test]
    fn layout_too_narrow_drops_left() {
        let l = layout(&[50; 5], 10, 5, 150, i32::MAX);
        assert!(l.first_visible > 0);
        assert!(l.items.len() < 5);
        assert_eq!(l.first_visible + l.items.len(), 5);
        assert_eq!(l.hit(1), Hit::Overflow);
        // Even when nothing fits, the last crumb stays.
        assert_eq!(layout(&[500, 500], 10, 5, 10, i32::MAX).items.len(), 1);
    }

    #[test]
    fn long_names_are_trimmed() {
        let width = |r: &RECT| r.right - r.left;
        // Ancestors get at most 100 of text (+ 2 * 5 padding); the current folder keeps its whole name when it fits.
        let l = layout(&[400, 30, 300], 10, 5, 1000, 100);
        assert_eq!(l.first_visible, 0);
        assert_eq!(
            l.items.iter().map(|(c, _)| width(c)).collect::<Vec<_>>(),
            [110, 40, 310]
        );
        // A current folder too long for the bar: the ancestor stays, the last crumb gets the rest and is cut.
        let l = layout(&[50, 2000], 10, 5, 500, 100);
        assert_eq!(
            l.first_visible, 0,
            "the ancestor fits beside 100 of the long name"
        );
        let (c, k) = l.items[1];
        assert_eq!((c.left, width(&c)), (75, 410));
        assert_eq!(k.right, 500, "the chevron ends at the edge");
        // A current folder that can show whole does, ancestors dropping for it.
        let l = layout(&[50, 50, 50, 300], 10, 5, 400, 100);
        assert_eq!((l.first_visible, width(&l.items[0].0)), (3, 310));
        // Less room: ancestors drop until the last crumb has its 100.
        let l = layout(&[50, 50, 2000], 10, 5, 200, 100);
        assert_eq!(l.first_visible, 2);
        assert_eq!((l.items[0].0.left, l.items[0].1.right), (20, 200));
        // Room for the ancestors once they are trimmed: none drops.
        let l = layout(&[400, 400, 60], 10, 5, 400, 100);
        assert_eq!(l.first_visible, 0);
        assert_eq!(l.items.last().map(|(_, k)| k.right <= 400), Some(true));
        // Nothing at all fits: the last crumb keeps at least its padding.
        let l = layout(&[500], 10, 5, 10, 100);
        assert_eq!((l.items.len(), width(&l.items[0].0)), (1, 10));
    }

    #[test]
    fn hit_regions() {
        let l = layout(&[40, 30], 10, 5, 1000, i32::MAX);
        let (c0, k0) = l.items[0];
        assert_eq!(l.hit((c0.left + c0.right) / 2), Hit::Crumb(0));
        assert_eq!(l.hit(k0.left), Hit::Chevron(0));
        assert_eq!(l.hit(l.items[1].0.left + 1), Hit::Crumb(1));
        assert_eq!(l.hit(l.items[1].1.right + 50), Hit::Empty);
        assert_eq!(l.hit(-1), Hit::Empty);
    }

    #[test]
    fn blend_ends() {
        assert_eq!(blend(0, 0xFFFFFF, 0.0), 0);
        assert_eq!(blend(0, 0xFFFFFF, 1.0), 0xFFFFFF);
    }

    fn pump() {
        unsafe {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }

    #[test]
    fn create_and_set_crumbs() {
        unsafe {
            let parent = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                windows::core::PCWSTR::null(),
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
            let bc = create(parent, 7).unwrap();
            let _ = MoveWindow(bc, 0, 0, 600, height(96), true);
            set_theme(bc, &Theme::light());
            set_crumbs(
                bc,
                &["Este equipo".to_string(), "C:".to_string(), "Users".to_string()],
            );
            set_icon(bc, None);
            let _ = UpdateWindow(bc);
            pump();
            assert_eq!(state(bc).unwrap().crumbs.len(), 3);
            let _ = DestroyWindow(parent);
            pump();
        }
    }

    thread_local! {
        static NOTES: std::cell::RefCell<Vec<(u32, usize)>> = const { std::cell::RefCell::new(Vec::new()) };
    }

    unsafe extern "system" fn rec_parent(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if msg == WM_NOTIFY {
            let nm = &*(lparam.0 as *const NmCrumb);
            NOTES.with(|n| n.borrow_mut().push((nm.hdr.code, nm.index)));
            return LRESULT(0);
        }
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }

    #[test]
    fn step_skips_hidden_and_clamps() {
        // Crumbs 2..5 shown.
        assert_eq!(
            (
                step(3, 2, 3, VK_LEFT),
                step(2, 2, 3, VK_LEFT),
                step(4, 2, 3, VK_RIGHT)
            ),
            (2, 2, 4)
        );
        assert_eq!(
            (
                step(3, 2, 3, VK_HOME),
                step(3, 2, 3, VK_END),
                step(0, 2, 3, VK_RIGHT)
            ),
            (2, 4, 3)
        );
        assert_eq!(
            step(7, 2, 3, VK_LEFT),
            3,
            "a stale focus is pulled into the shown crumbs first"
        );
        assert_eq!(step(1, 0, 0, VK_RIGHT), 1, "nothing shown: nothing moves");
    }

    #[test]
    fn keyboard_moves_and_navigates() {
        unsafe {
            let hinst = GetModuleHandleW(None).unwrap().into();
            let wc = WNDCLASSW {
                lpfnWndProc: Some(rec_parent),
                hInstance: hinst,
                lpszClassName: w!("RexCrumbsKeyParent"),
                ..Default::default()
            };
            RegisterClassW(&wc);
            let parent = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("RexCrumbsKeyParent"),
                windows::core::PCWSTR::null(),
                WS_OVERLAPPEDWINDOW,
                0,
                0,
                800,
                600,
                None,
                None,
                Some(hinst),
                None,
            )
            .unwrap();
            let bc = create(parent, 7).unwrap();
            let _ = MoveWindow(bc, 0, 0, 600, 32, false);
            set_crumbs(
                bc,
                &["This PC".to_string(), "C:".to_string(), "Users".to_string()],
            );
            state(bc).unwrap().layout = layout(&[40, 50, 60], 10, 8, 1000, i32::MAX);
            let key =
                |k: VIRTUAL_KEY| SendMessageW(bc, WM_KEYDOWN, Some(WPARAM(k.0 as usize)), None);
            let at = || state(bc).unwrap().focus;
            SendMessageW(bc, WM_SETFOCUS, None, None);
            assert_eq!(at(), 2, "the current folder");
            key(VK_LEFT);
            key(VK_LEFT);
            assert_eq!(at(), 0);
            key(VK_LEFT);
            assert_eq!(at(), 0, "no wrap");
            key(VK_RIGHT);
            assert_eq!(at(), 1);
            key(VK_HOME);
            assert_eq!(at(), 0);
            key(VK_END);
            key(VK_RIGHT);
            assert_eq!(at(), 2);
            key(VK_LEFT);
            NOTES.with(|n| n.borrow_mut().clear());
            key(VK_RETURN);
            key(VK_DOWN);
            key(VK_SPACE);
            // Alt+F4 and Alt+Space belong to the window (close, system menu): never a dropdown.
            SendMessageW(
                bc,
                WM_SYSKEYDOWN,
                Some(WPARAM(
                    windows::Win32::UI::Input::KeyboardAndMouse::VK_F4.0 as usize,
                )),
                None,
            );
            SendMessageW(bc, WM_SYSKEYDOWN, Some(WPARAM(VK_SPACE.0 as usize)), None);
            // Alt+Down arrives as a system key.
            SendMessageW(bc, WM_SYSKEYDOWN, Some(WPARAM(VK_DOWN.0 as usize)), None);
            assert_eq!(
                NOTES.with(|n| n.borrow().clone()),
                [(CN_CRUMB, 1), (CN_DROPDOWN_KEY, 1), (CN_DROPDOWN_KEY, 1), (CN_DROPDOWN_KEY, 1)]
            );
            let click_x = state(bc).unwrap().origin + state(bc).unwrap().layout.items[1].0.left + 1;
            NOTES.with(|n| n.borrow_mut().clear());
            SendMessageW(
                bc,
                WM_LBUTTONDOWN,
                Some(WPARAM(1)),
                Some(LPARAM(click_x as isize | (5 << 16))),
            );
            assert_eq!(
                NOTES.with(|n| n.borrow().clone()),
                [(CN_CRUMB, 1)],
                "Enter sends what a click on that crumb sends"
            );
            // The context menu: a right click's message (the cursor places it) and the keyboard's (-1, -1 in the low 32 bits,
            // placed under the focused crumb).
            NOTES.with(|n| n.borrow_mut().clear());
            SendMessageW(
                bc,
                WM_CONTEXTMENU,
                Some(WPARAM(bc.0 as usize)),
                Some(LPARAM(100 | (50 << 16))),
            );
            SendMessageW(
                bc,
                WM_CONTEXTMENU,
                Some(WPARAM(bc.0 as usize)),
                Some(LPARAM(-1)),
            );
            SendMessageW(
                bc,
                WM_CONTEXTMENU,
                Some(WPARAM(bc.0 as usize)),
                Some(LPARAM(0xFFFF_FFFF)),
            );
            assert_eq!(
                NOTES.with(|n| n.borrow().clone()),
                [(CN_CONTEXT, 1), (CN_CONTEXT_KEY, 1), (CN_CONTEXT_KEY, 1)]
            );
            assert!(set_crumbs(bc, &["a".to_string()]));
            assert_eq!(at(), 0, "clamped when the crumbs shrink");
            // #116: Enter on a crumb went there with the keyboard on the crumbs: the focus is on the place reached.
            state(bc).unwrap().focus = 0;
            assert!(set_crumbs(bc, &["a".to_string(), "b".to_string()]));
            assert_eq!(at(), 1);
            assert!(
                !set_crumbs(bc, &["a".to_string(), "b".to_string()]),
                "the same crumbs again are no move"
            );
            NOTES.with(|n| n.borrow_mut().clear());
            // Crumbs hidden behind the "...": Left from the first shown crumb opens the overflow dropdown (index 0, as a click does).
            set_crumbs(bc, &["a".to_string(), "b".to_string(), "c".to_string()]);
            state(bc).unwrap().layout.first_visible = 1;
            state(bc).unwrap().focus = 1;
            key(VK_LEFT);
            assert_eq!(NOTES.with(|n| n.borrow().clone()), [(CN_DROPDOWN_KEY, 0)]);
            NOTES.with(|n| n.borrow_mut().clear());
            key(VK_ESCAPE);
            assert!(
                NOTES.with(|n| n.borrow().is_empty()),
                "Esc hands the focus back, notifying nothing"
            );
            let _ = DestroyWindow(parent);
        }
    }

    #[test]
    fn accessible_crumbs() {
        use rexplorer_core::com::ComInit;

        use crate::acc_test::*;
        let _com = ComInit::sta();
        unsafe {
            let hinst = GetModuleHandleW(None).unwrap().into();
            let wc = WNDCLASSW {
                lpfnWndProc: Some(rec_parent),
                hInstance: hinst,
                lpszClassName: w!("RexCrumbsAccParent"),
                ..Default::default()
            };
            RegisterClassW(&wc);
            let parent = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("RexCrumbsAccParent"),
                windows::core::PCWSTR::null(),
                WS_OVERLAPPEDWINDOW,
                0,
                0,
                800,
                600,
                None,
                None,
                Some(hinst),
                None,
            )
            .unwrap();
            let bc = create(parent, 7).unwrap();
            let _ = MoveWindow(bc, 0, 0, 600, 32, false);
            let names = ["This PC".to_string(), "C:".to_string(), "Users".to_string()];
            set_crumbs(bc, &names);
            // Set before any pump: a paint would recompute the layout.
            state(bc).unwrap().layout = layout(&[40, 50, 60], 10, 8, 210, i32::MAX);
            state(bc).unwrap().origin = 30;
            let acc = object(bc);
            let k = kids(&acc);
            assert_eq!(
                k.iter().map(|k| k.name.as_str()).collect::<Vec<_>>(),
                ["This PC", "C:", "Users"]
            );
            assert!(k.iter().all(|k| k.role == ROLE_SYSTEM_PUSHBUTTON));
            assert_ne!(k[0].state & STATE_SYSTEM_INVISIBLE.0, 0);
            let c = state(bc).unwrap().layout.items[0].0;
            let r = screen(
                bc,
                RECT {
                    left: 30 + c.left,
                    top: 0,
                    right: 30 + c.right,
                    bottom: 32,
                },
            );
            assert_eq!(
                (
                    k[1].rect.left,
                    k[1].rect.top,
                    k[1].rect.right,
                    k[1].rect.bottom
                ),
                (r.left, r.top, r.right, r.bottom)
            );
            let r0 = root(&acc);
            assert_eq!(
                (r0.name.as_str(), r0.role),
                ("Address", ROLE_SYSTEM_TOOLBAR)
            );
            // A screen reader's "1 of 2": the crumb folded out of sight is not counted.
            let u = uia_kids(bc);
            assert_eq!(
                u.iter()
                    .filter(|k| k.0 != "This PC")
                    .map(|k| (k.0.as_str(), k.1, k.2))
                    .collect::<Vec<_>>(),
                [("C:", 1, 2), ("Users", 2, 2)]
            );
            NOTES.with(|n| n.borrow_mut().clear());
            invoke(&acc, 3).unwrap();
            assert_eq!(NOTES.with(|n| n.borrow().clone()), [(CN_CRUMB, 2)]);
            let click_x = 30 + state(bc).unwrap().layout.items[1].0.left + 1;
            NOTES.with(|n| n.borrow_mut().clear());
            SendMessageW(
                bc,
                WM_LBUTTONDOWN,
                Some(WPARAM(1)),
                Some(LPARAM(click_x as isize | (5 << 16))),
            );
            assert_eq!(
                NOTES.with(|n| n.borrow().clone()),
                [(CN_CRUMB, 2)],
                "the same record as a click"
            );
            let tree = || {
                let mut t = access::Tree::default();
                acc_tree(bc, state(bc).unwrap(), &mut t);
                (t.focusable, t.focus)
            };
            assert_eq!(
                tree(),
                (true, None),
                "focusable, no focused crumb without the focus"
            );
            let hk = hook();
            SendMessageW(bc, WM_SETFOCUS, None, None);
            assert!(hk.take().contains(&(EVENT_OBJECT_FOCUS, bc, 3)));
            assert_eq!(tree(), (true, Some(2)));
            SendMessageW(bc, WM_KEYDOWN, Some(WPARAM(VK_LEFT.0 as usize)), None);
            assert!(hk.take().contains(&(EVENT_OBJECT_FOCUS, bc, 2)));
            SendMessageW(bc, WM_KILLFOCUS, None, None);
            assert_eq!(tree(), (true, None));
            set_crumbs(bc, &names);
            assert!(hk.take().contains(&(EVENT_OBJECT_REORDER, bc, 0)));
            drop(hk);
            let _ = DestroyWindow(parent);
            assert_eq!(
                acc.accChildCount().unwrap_err().code(),
                windows::Win32::Foundation::CO_E_OBJNOTCONNECTED
            );
        }
    }
}

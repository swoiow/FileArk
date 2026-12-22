//! Custom-drawn tab strip of pill-shaped tabs, window class "RexTabs".
//! The parent receives WM_NOTIFY with an `NmTab` (TN_SELECT / TN_CLOSE / TN_NEW); it owns adding and removing tabs.

use std::ffi::c_void;
use std::mem::size_of;
use std::sync::Once;

use rexplorer_core::access;
use rexplorer_core::i18n::{tr, trf};
use rexplorer_core::settings::Theme;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Accessibility::{
    ROLE_SYSTEM_PAGETAB,
    ROLE_SYSTEM_PAGETABLIST,
    ROLE_SYSTEM_PUSHBUTTON,
};
use windows::Win32::UI::Controls::NMHDR;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState,
    GetFocus,
    ReleaseCapture,
    SetCapture,
    SetFocus,
    TME_LEAVE,
    TRACKMOUSEEVENT,
    TrackMouseEvent,
    VIRTUAL_KEY,
    VK_END,
    VK_ESCAPE,
    VK_HOME,
    VK_LBUTTON,
    VK_LEFT,
    VK_RBUTTON,
    VK_RETURN,
    VK_RIGHT,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, Result, w};

use crate::theme;

pub const TN_SELECT: u32 = 0x9001;
pub const TN_CLOSE: u32 = 0x9002;
pub const TN_NEW: u32 = 0x9003;
/// A tab was dragged from `index` to `to`; the strip has already moved its title.
pub const TN_MOVE: u32 = 0x9004;
/// Right-click on tab `index`.
pub const TN_CONTEXT: u32 = 0x9005;
/// Tab `index` was released outside the window.
pub const TN_TEAR: u32 = 0x9006;
/// A context menu asked by keyboard (Shift+F10, Menu key) for the active tab `index`; place it with `menu_point`.
pub const TN_CONTEXT_KEY: u32 = 0x9007;

#[repr(C)]
pub struct NmTab {
    pub hdr: NMHDR,
    pub index: usize,
    pub to: usize,
}

const WM_MOUSELEAVE: u32 = 0x02A3;
const HOVER_TIMER: usize = 1;
/// A drag resting on a tab this long switches to it.
const HOVER_MS: u32 = 700;
const CLASS: PCWSTR = w!("RexTabs");

// ---- pure model -----------------------------------------------------------------------------

fn scale(px: i32, dpi: u32) -> i32 {
    (px as i64 * dpi as i64 / 96) as i32
}

/// The strip's height at display `dpi`: the layout solver's tabs band.
/// Band height from injected measurements: pure, mockable in tests (see `views::row_px_with`).
pub fn height_with(dpi: u32, font_em: f32, measured_line: i32) -> i32 {
    let s = crate::layout::spacing(0, font_em, measured_line, crate::layout::Density::Balanced);
    crate::layout::chrome(800, font_em, &s).tabs * dpi as i32 / 96
}

pub fn height(dpi: u32) -> i32 {
    height_with(
        dpi,
        crate::theme::font_em(),
        crate::theme::line(dpi) * 96 / dpi.max(1) as i32,
    )
}

#[derive(Debug, PartialEq)]
pub enum Hit {
    Tab(usize),
    Close(usize),
    New,
    /// The button listing every tab, shown while not all of them fit.
    All,
    None,
}

/// Where the tabs and the strip's buttons go. Only `shown` tabs from `first` are on the strip (the active one
/// always among them); the others are listed by the All button.
pub struct TabLayout {
    first: usize,
    shown: usize,
    tab_w: i32,
    /// Pixels left over from equal widths: the first `extra` shown tabs are one wider.
    extra: i32,
    h: i32,
    close: i32,
    pad: i32,
    new_w: i32,
    all: bool,
}

/// The strip's layout at display `dpi` and `pct` percent text size: the + button (36) after the tabs, tab widths
/// equal from 80 up to 180 (220 at large text), and when `count` tabs do not fit at 80 the All button (36) before +
/// and as many whole tabs as fit, `first` moved the least that shows `active`.
pub fn layout_at(
    count: usize,
    width: i32,
    dpi: u32,
    pct: u32,
    active: usize,
    first: usize,
) -> TabLayout {
    let new_w = scale(36, dpi);
    let grow = 32 * (pct as i32 - 100) / 100;
    let (max_w, min_w) = (scale((180 + grow).clamp(180, 220), dpi), scale(80, dpi));
    let all = count > 0 && width - new_w < count as i32 * min_w;
    let room = (width - new_w - if all { new_w } else { 0 }).max(0);
    let shown = if all {
        ((room / min_w) as usize).clamp(1, count)
    } else {
        count
    };
    let (tab_w, extra) = match shown {
        0 => (max_w, 0),
        n if room / n as i32 >= max_w => (max_w, 0),
        n => ((room / n as i32).max(1), room % n as i32),
    };
    let active = active.min(count.saturating_sub(1));
    let first = first
        .min(count.saturating_sub(shown))
        .clamp(active.saturating_sub(shown.saturating_sub(1)), active);
    TabLayout {
        first,
        shown,
        tab_w,
        extra,
        h: height(dpi),
        close: scale(24, dpi),
        pad: scale(6, dpi),
        new_w,
        all,
    }
}

#[cfg(test)]
pub fn layout(count: usize, width: i32, dpi: u32) -> TabLayout {
    layout_at(count, width, dpi, 100, 0, 0)
}

/// Where index `active` ends up after the tab at `from` moves to `to`.
pub fn moved(active: usize, from: usize, to: usize) -> usize {
    if active == from {
        to
    } else if from < to && active > from && active <= to {
        active - 1
    } else if to < from && active >= to && active < from {
        active + 1
    } else {
        active
    }
}

/// A tab released at screen point (x, y) left window rect `win`.
fn torn_out(win: RECT, x: i32, y: i32) -> bool {
    x < win.left || x >= win.right || y < win.top || y >= win.bottom
}

impl TabLayout {
    /// Whether tab `i` is on the strip.
    pub fn is_shown(&self, i: usize) -> bool {
        i >= self.first && i < self.first + self.shown
    }

    /// The first tab on the strip.
    pub fn first(&self) -> usize {
        self.first
    }

    /// Left edge of the k-th shown tab.
    fn left(&self, k: i32) -> i32 {
        k * self.tab_w + k.min(self.extra)
    }

    /// The tab under client x, clamped to the shown tabs (a drag's target).
    pub fn slot(&self, x: i32) -> usize {
        if self.shown == 0 {
            return 0;
        }
        let k = (0..self.shown as i32).rev().find(|&k| x >= self.left(k)).unwrap_or(0);
        self.first + k as usize
    }

    /// Tab `i`'s rectangle; empty for a tab not on the strip.
    pub fn rect(&self, i: usize) -> RECT {
        if !self.is_shown(i) {
            return RECT::default();
        }
        let k = (i - self.first) as i32;
        let left = self.left(k);
        RECT {
            left,
            top: 0,
            right: left + self.tab_w + i32::from(k < self.extra),
            bottom: self.h,
        }
    }

    /// The close button: a square 6 px from the tab's trailing edge.
    pub fn close_rect(&self, i: usize) -> RECT {
        let r = self.rect(i);
        if r.right == r.left {
            return r;
        }
        let top = (self.h - self.close) / 2;
        RECT {
            left: r.right - self.pad - self.close,
            top,
            right: r.right - self.pad,
            bottom: top + self.close,
        }
    }

    /// The All button, while some tabs do not fit; empty otherwise.
    pub fn all_rect(&self) -> RECT {
        if !self.all {
            return RECT::default();
        }
        let left = self.left(self.shown as i32);
        RECT {
            left,
            top: 0,
            right: left + self.new_w,
            bottom: self.h,
        }
    }

    pub fn new_rect(&self) -> RECT {
        let left = self.left(self.shown as i32) + if self.all { self.new_w } else { 0 };
        RECT {
            left,
            top: 0,
            right: left + self.new_w,
            bottom: self.h,
        }
    }

    pub fn hit(&self, x: i32, y: i32) -> Hit {
        let inside = |r: RECT| x >= r.left && x < r.right && y >= r.top && y < r.bottom;
        if inside(self.new_rect()) {
            return Hit::New;
        }
        if inside(self.all_rect()) {
            return Hit::All;
        }
        if y < 0 || y >= self.h || x < 0 || self.shown == 0 || x >= self.left(self.shown as i32) {
            return Hit::None;
        }
        let i = self.slot(x);
        if inside(self.close_rect(i)) {
            Hit::Close(i)
        } else {
            Hit::Tab(i)
        }
    }
}

// ---- window ---------------------------------------------------------------------------------

struct State {
    titles: Vec<String>,
    active: usize,
    /// Dual pane: the tab the other pane shows (`set_partner`).
    partner: Option<usize>,
    hover: Hit,
    tracking: bool,
    /// The tab a drag rests on, while HOVER_TIMER runs.
    drag_hover: Option<usize>,
    /// The tab under the left button (and the client point of the press), until release or capture loss.
    press: Option<(usize, i32, i32)>,
    dragging: bool,
    focused: bool,
    theme: Theme,
    font: HFONT,
    /// `font` at 600 weight, for the active title; made from it on WM_SETFONT.
    bold: HFONT,
    /// The first tab on the strip while not all fit (`TabLayout::first`).
    first: usize,
    acc: Option<access::Server>,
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
                lpszClassName: CLASS,
                ..Default::default()
            };
            RegisterClassW(&wc);
        });
        // Freed by WM_NCDESTROY (leaks only if creation fails before WM_NCCREATE).
        let state = Box::into_raw(Box::new(State {
            titles: Vec::new(),
            active: 0,
            partner: None,
            hover: Hit::None,
            tracking: false,
            drag_hover: None,
            press: None,
            dragging: false,
            focused: false,
            theme: Theme::light(),
            font: HFONT::default(),
            bold: HFONT::default(),
            first: 0,
            acc: None,
        }));
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            CLASS,
            PCWSTR::null(),
            WS_CHILD | WS_VISIBLE | WS_CLIPSIBLINGS,
            0,
            0,
            0,
            0,
            Some(parent),
            Some(HMENU(id as *mut c_void)),
            Some(hinst),
            Some(state as *const c_void),
        )
    }
}

unsafe fn state(hwnd: HWND) -> *mut State {
    GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut State
}

/// Run `f` on the state and repaint; no-op for a foreign window.
fn with(hwnd: HWND, f: impl FnOnce(&mut State)) {
    unsafe {
        let s = state(hwnd);
        if !s.is_null() {
            f(&mut *s);
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
    }
}

pub fn set_theme(hwnd: HWND, t: &Theme) {
    with(hwnd, |s| s.theme = t.clone());
}

pub fn add(hwnd: HWND, title: &str) -> usize {
    let mut n = 0;
    with(hwnd, |s| {
        s.titles.push(title.to_string());
        n = s.titles.len() - 1;
    });
    access::event(EVENT_OBJECT_REORDER, hwnd, None);
    n
}

pub fn remove(hwnd: HWND, index: usize) {
    let mut removed = false;
    with(hwnd, |s| {
        if index >= s.titles.len() {
            return;
        }
        removed = true;
        s.titles.remove(index);
        if s.active > index {
            s.active -= 1;
        }
        s.active = s.active.min(s.titles.len().saturating_sub(1));
        s.hover = Hit::None;
        s.press = None;
        s.dragging = false;
    });
    if removed {
        access::event(EVENT_OBJECT_REORDER, hwnd, None);
    }
}

/// Moves the title at `from` to `to`, the active index following; the parent moves its tab on TN_MOVE.
pub fn move_tab(hwnd: HWND, from: usize, to: usize) {
    let mut done = false;
    with(hwnd, |s| {
        if from >= s.titles.len() || to >= s.titles.len() || from == to {
            return;
        }
        done = true;
        let t = s.titles.remove(from);
        s.titles.insert(to, t);
        s.active = moved(s.active, from, to);
        s.hover = Hit::None;
    });
    if done {
        access::event(EVENT_OBJECT_REORDER, hwnd, None);
    }
}

pub fn set_title(hwnd: HWND, index: usize, title: &str) {
    let mut done = false;
    with(hwnd, |s| {
        if let Some(t) = s.titles.get_mut(index) {
            *t = title.to_string();
            done = true;
        }
    });
    if done {
        access::event(EVENT_OBJECT_NAMECHANGE, hwnd, Some(index));
    }
}

pub fn set_active(hwnd: HWND, index: usize) {
    let mut done = false;
    with(hwnd, |s| {
        if index < s.titles.len() && index != s.active {
            s.active = index;
            done = true;
        }
    });
    if done {
        access::event(EVENT_OBJECT_SELECTION, hwnd, Some(index));
        // Ctrl+Tab and the like switch with the keyboard elsewhere: the tab is named where the focus lands.
        if unsafe { windows::Win32::UI::Input::KeyboardAndMouse::GetFocus() } != hwnd {
            access::say(hwnd, Some(index));
        }
    }
}

/// Dual pane: marks tab `index` as the one the other pane shows (None: no such tab). It is outlined, and its accessible
/// name says so, so the mark never rests on colour alone.
pub fn set_partner(hwnd: HWND, index: Option<usize>) {
    let mut done = false;
    with(hwnd, |s| {
        if s.partner != index {
            s.partner = index;
            done = true;
        }
    });
    if done {
        access::event(EVENT_OBJECT_NAMECHANGE, hwnd, index);
        unsafe {
            let _ = windows::Win32::Graphics::Gdi::InvalidateRect(Some(hwnd), None, false);
        }
    }
}

pub fn active(hwnd: HWND) -> usize {
    unsafe { state(hwnd).as_ref().map_or(0, |s| s.active) }
}

pub fn count(hwnd: HWND) -> usize {
    unsafe { state(hwnd).as_ref().map_or(0, |s| s.titles.len()) }
}

/// The strip's layout now: every paint, hit test, menu position and accessible rectangle comes from here. Keeps the
/// first shown tab where the active one stays in view.
unsafe fn current(hwnd: HWND) -> TabLayout {
    let s = state(hwnd);
    let Some(st) = s.as_ref() else {
        return layout_at(0, 0, GetDpiForWindow(hwnd), 100, 0, 0);
    };
    let lay = lay_of(hwnd, st);
    (*s).first = lay.first();
    lay
}

/// `current` without keeping the first shown tab (for readers holding the state).
unsafe fn lay_of(hwnd: HWND, s: &State) -> TabLayout {
    let mut rc = RECT::default();
    let _ = GetClientRect(hwnd, &mut rc);
    layout_at(
        s.titles.len(),
        rc.right,
        GetDpiForWindow(hwnd),
        theme::text_scale(),
        s.active,
        s.first,
    )
}

/// The All button's menu: every title in order, the active one checked; picking one selects it.
unsafe fn all_tabs_menu(hwnd: HWND) {
    let Ok(menu) = CreatePopupMenu() else { return };
    let (titles, active) =
        state(hwnd).as_ref().map_or((Vec::new(), 0), |s| (s.titles.clone(), s.active));
    for (i, t) in titles.iter().enumerate() {
        let h = windows::core::HSTRING::from(t.replace('&', "&&"));
        let _ = AppendMenuW(
            menu,
            MF_STRING
                | if i == active {
                    MF_CHECKED
                } else {
                    MF_UNCHECKED
                },
            i + 1,
            PCWSTR(h.as_ptr()),
        );
    }
    let mut r = current(hwnd).all_rect();
    let _ = MapWindowPoints(
        Some(hwnd),
        None,
        std::slice::from_raw_parts_mut(&mut r as *mut RECT as *mut POINT, 2),
    );
    let pick = TrackPopupMenu(
        menu,
        TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NOANIMATION | crate::rtl::menu(),
        crate::rtl::menu_x(&r),
        r.bottom,
        Some(0),
        hwnd,
        None,
    );
    let _ = DestroyMenu(menu);
    if pick.0 > 0 && (pick.0 as usize) <= titles.len() {
        let i = pick.0 as usize - 1;
        set_active(hwnd, i);
        notify(hwnd, TN_SELECT, i, 0);
    }
}

unsafe fn notify(hwnd: HWND, code: u32, index: usize, to: usize) {
    let id = GetDlgCtrlID(hwnd) as usize;
    let nm = NmTab {
        hdr: NMHDR {
            hwndFrom: hwnd,
            idFrom: id,
            code,
        },
        index,
        to,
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

/// Reads only. The active tab is the keyboard-focused element.
unsafe fn acc_tree(hwnd: HWND, s: &State, t: &mut access::Tree) {
    let lay = lay_of(hwnd, s);
    t.name = tr("tabs.name").into();
    t.role = ROLE_SYSTEM_PAGETABLIST;
    t.focusable = true;
    t.focus = (!s.titles.is_empty()).then_some(s.active);
    for (i, title) in s.titles.iter().enumerate() {
        t.items.push(access::Item {
            name: if s.partner == Some(i) {
                trf("tabs.in_other_pane", &[("title", title)])
            } else {
                title.clone()
            },
            role: ROLE_SYSTEM_PAGETAB,
            state: STATE_SYSTEM_SELECTABLE
                | if i == s.active {
                    STATE_SYSTEM_SELECTED
                } else {
                    0
                }
                | if lay.is_shown(i) {
                    0
                } else {
                    0x0001_0000 /* STATE_SYSTEM_OFFSCREEN */
                },
            rect: lay.rect(i),
            action: tr("tb.action_switch"),
            ..Default::default()
        });
    }
    t.items.push(access::Item {
        name: tr("tabs.new_tab").into(),
        role: ROLE_SYSTEM_PUSHBUTTON,
        rect: lay.new_rect(),
        action: tr("tb.action_press"),
        ..Default::default()
    });
    if lay.all_rect().right > lay.all_rect().left {
        t.items.push(access::Item {
            name: tr("tabs.all").into(),
            role: ROLE_SYSTEM_PUSHBUTTON,
            rect: lay.all_rect(),
            action: tr("tb.action_press"),
            ..Default::default()
        });
    }
}

/// Screen point under tab `index` (its left, bottom edge) for a keyboard-opened menu.
pub fn menu_point(hwnd: HWND, index: usize) -> POINT {
    unsafe {
        let r = current(hwnd).rect(index);
        let mut p = POINT {
            x: r.left,
            y: r.bottom,
        };
        let _ = ClientToScreen(hwnd, &mut p);
        p
    }
}

unsafe fn hit_at(hwnd: HWND, lparam: LPARAM) -> Hit {
    let (x, y) = (lparam.0 as i16 as i32, (lparam.0 >> 16) as i16 as i32);
    if state(hwnd).is_null() {
        return Hit::None;
    }
    current(hwnd).hit(x, y)
}

/// The tab a drag-hover timer switches to: the one it was armed for, still under the cursor with a button
/// held, and not already active.
fn hover_switch(
    armed: Option<usize>,
    under: Option<usize>,
    active: usize,
    down: bool,
) -> Option<usize> {
    armed.filter(|&i| down && under == Some(i) && i != active)
}

/// Tab (or its close button) under screen point (x, y).
pub fn tab_at_screen(hwnd: HWND, x: i32, y: i32) -> Option<usize> {
    unsafe {
        let mut p = POINT { x, y };
        if state(hwnd).is_null() || !ScreenToClient(hwnd, &mut p).as_bool() {
            return None;
        }
        match current(hwnd).hit(p.x, p.y) {
            Hit::Tab(i) | Hit::Close(i) => Some(i),
            _ => None,
        }
    }
}

/// A drag is over tab `i` (None: over no tab): (re)arms or stops HOVER_TIMER; no repaint.
pub fn drag_hover(hwnd: HWND, i: Option<usize>) {
    unsafe {
        let s = state(hwnd);
        if s.is_null() || (*s).drag_hover == i {
            return;
        }
        (*s).drag_hover = i;
        if i.is_some() {
            SetTimer(Some(hwnd), HOVER_TIMER, HOVER_MS, None);
        } else {
            let _ = KillTimer(Some(hwnd), HOVER_TIMER);
        }
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_NCCREATE => {
            let cs = &*(lparam.0 as *const CREATESTRUCTW);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
        }
        WM_NCDESTROY => {
            let s = state(hwnd);
            if !s.is_null() {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                if !(*s).bold.is_invalid() {
                    let _ = DeleteObject((*s).bold.into());
                }
                drop(Box::from_raw(s));
            }
        }
        WM_ERASEBKGND => return LRESULT(1),
        WM_GETOBJECT if access::is_client(lparam) => {
            let s = state(hwnd);
            if !s.is_null() {
                return (*s).acc.get_or_insert_with(|| access::Server::new(hwnd)).answer(wparam);
            }
        }
        access::WM_ACC_ITEMS if access::own_send(hwnd, msg, lparam) => {
            let s = state(hwnd);
            if !s.is_null() {
                acc_tree(hwnd, &*s, &mut *(lparam.0 as *mut access::Tree));
                return LRESULT(1);
            }
        }
        // What a click on the tab (or the New button) does.
        access::WM_ACC_INVOKE => {
            let n = count(hwnd);
            if wparam.0 < n {
                set_active(hwnd, wparam.0);
                notify(hwnd, TN_SELECT, wparam.0, 0);
            } else if wparam.0 == n {
                notify(hwnd, TN_NEW, 0, 0);
            } else if wparam.0 == n + 1 {
                all_tabs_menu(hwnd);
            }
            return LRESULT(0);
        }
        WM_SETFONT => with(hwnd, |s| {
            s.font = HFONT(wparam.0 as *mut c_void);
            if !s.bold.is_invalid() {
                let _ = DeleteObject(s.bold.into());
            }
            let mut lf = LOGFONTW::default();
            let got = GetObjectW(
                s.font.into(),
                size_of::<LOGFONTW>() as i32,
                Some(&mut lf as *mut _ as *mut c_void),
            ) > 0;
            lf.lfWeight = 600;
            s.bold = if got {
                CreateFontIndirectW(&lf)
            } else {
                HFONT::default()
            };
        }),
        WM_PAINT => {
            paint(hwnd);
            return LRESULT(0);
        }
        WM_MOUSEMOVE => {
            let h = hit_at(hwnd, lparam);
            let s = state(hwnd);
            if !s.is_null() {
                if !(*s).tracking {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    (*s).tracking = TrackMouseEvent(&mut tme).is_ok();
                }
                if (*s).hover != h {
                    (*s).hover = h;
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
                // Gated on the message's button flag and the stored press only, never the real button or cursor.
                if let (true, Some((from, px, py))) = (wparam.0 & 1 != 0, (*s).press) {
                    let (x, y) = (lparam.0 as i16 as i32, (lparam.0 >> 16) as i16 as i32);
                    if !(*s).dragging {
                        (*s).dragging = (x - px).abs() > GetSystemMetrics(SM_CXDRAG)
                            || (y - py).abs() > GetSystemMetrics(SM_CYDRAG);
                    }
                    if (*s).dragging {
                        let len = (*s).titles.len();
                        let to = current(hwnd).slot(x);
                        if from < len && to != from {
                            move_tab(hwnd, from, to);
                            (*s).press = Some((to, px, py));
                            notify(hwnd, TN_MOVE, from, to);
                        }
                    }
                }
            }
        }
        WM_MOUSELEAVE => with(hwnd, |s| {
            s.tracking = false;
            s.hover = Hit::None;
        }),
        // The parent may remove tabs from inside the notification, so no state reference is held across it.
        WM_LBUTTONDOWN => match hit_at(hwnd, lparam) {
            Hit::Tab(i) => {
                let s = state(hwnd);
                if !s.is_null() {
                    (*s).press = Some((i, lparam.0 as i16 as i32, (lparam.0 >> 16) as i16 as i32));
                    (*s).dragging = false;
                    SetCapture(hwnd);
                }
                set_active(hwnd, i);
                notify(hwnd, TN_SELECT, i, 0);
            }
            Hit::Close(i) => notify(hwnd, TN_CLOSE, i, 0),
            Hit::New => notify(hwnd, TN_NEW, 0, 0),
            Hit::All => all_tabs_menu(hwnd),
            Hit::None => {}
        },
        WM_LBUTTONUP => {
            // Taken before ReleaseCapture, whose WM_CAPTURECHANGED clears the press.
            let s = state(hwnd);
            let (p, dragged) = if s.is_null() {
                (None, false)
            } else {
                ((*s).press.take(), std::mem::take(&mut (*s).dragging))
            };
            let _ = ReleaseCapture();
            if let (true, Some((i, ..))) = (dragged, p) {
                let mut pt = POINT {
                    x: lparam.0 as i16 as i32,
                    y: (lparam.0 >> 16) as i16 as i32,
                };
                let mut wr = RECT::default();
                // The parent is the main window, not the strip: a reorder ending just under the strip stays put.
                if let Ok(parent) = GetParent(hwnd)
                    && ClientToScreen(hwnd, &mut pt).as_bool()
                    && GetWindowRect(parent, &mut wr).is_ok()
                    && torn_out(wr, pt.x, pt.y)
                {
                    notify(hwnd, TN_TEAR, i, 0);
                }
            }
        }
        WM_CAPTURECHANGED => with(hwnd, |s| {
            s.press = None;
            s.dragging = false;
        }),
        WM_TIMER if wparam.0 == HOVER_TIMER => {
            let _ = KillTimer(Some(hwnd), HOVER_TIMER);
            let s = state(hwnd);
            if !s.is_null() {
                let armed = (*s).drag_hover.take();
                let mut pt = POINT::default();
                let _ = GetCursorPos(&mut pt);
                let down = GetAsyncKeyState(VK_LBUTTON.0 as i32) < 0
                    || GetAsyncKeyState(VK_RBUTTON.0 as i32) < 0;
                if let Some(i) =
                    hover_switch(armed, tab_at_screen(hwnd, pt.x, pt.y), (*s).active, down)
                {
                    set_active(hwnd, i);
                    notify(hwnd, TN_SELECT, i, 0);
                }
            }
        }
        WM_RBUTTONUP => {
            if let Hit::Tab(i) | Hit::Close(i) = hit_at(hwnd, lparam) {
                notify(hwnd, TN_CONTEXT, i, 0);
            }
        }
        WM_MBUTTONUP => {
            if let Hit::Tab(i) | Hit::Close(i) = hit_at(hwnd, lparam) {
                notify(hwnd, TN_CLOSE, i, 0);
            }
        }
        WM_SETFOCUS | WM_KILLFOCUS => {
            with(hwnd, |s| s.focused = msg == WM_SETFOCUS);
            if msg == WM_SETFOCUS && count(hwnd) > 0 {
                access::event(EVENT_OBJECT_FOCUS, hwnd, Some(active(hwnd)));
            }
        }
        WM_KEYDOWN => {
            let (n, cur) = (count(hwnd), active(hwnd));
            let to = match crate::rtl::key(VIRTUAL_KEY(wparam.0 as u16)) {
                VK_LEFT => cur.saturating_sub(1),
                VK_RIGHT => (cur + 1).min(n.saturating_sub(1)),
                VK_HOME => 0,
                VK_END => n.saturating_sub(1),
                VK_RETURN | VK_ESCAPE => {
                    // The main window hands the focus on to the view.
                    if let Ok(parent) = GetParent(hwnd) {
                        let _ = SetFocus(Some(parent));
                    }
                    return LRESULT(0);
                }
                _ => return DefWindowProcW(hwnd, msg, wparam, lparam),
            };
            if n > 0 && to != cur {
                set_active(hwnd, to);
                notify(hwnd, TN_SELECT, to, 0);
                // Switching a tab moves the focus to the view; arrow keys keep working from here.
                if GetFocus() != hwnd {
                    let _ = SetFocus(Some(hwnd));
                }
                if count(hwnd) > to {
                    access::event(EVENT_OBJECT_FOCUS, hwnd, Some(to));
                }
            }
            return LRESULT(0);
        }
        // The keyboard's menu comes with (-1, -1) in the low 32 bits only.
        WM_CONTEXTMENU if lparam.0 as i32 == -1 => {
            if count(hwnd) > 0 {
                notify(hwnd, TN_CONTEXT_KEY, active(hwnd), 0);
            }
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

/// Segoe Fluent Icons, else Segoe MDL2 Assets (same code points).
unsafe fn icon_font(hdc: HDC, height: i32) -> HFONT {
    let mk = |face: PCWSTR| {
        CreateFontW(
            -height,
            0,
            0,
            0,
            400,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY,
            0,
            face,
        )
    };
    let fluent = mk(w!("Segoe Fluent Icons"));
    // GDI silently substitutes a missing face, so ask which one was actually selected.
    let old = SelectObject(hdc, fluent.into());
    let mut buf = [0u16; 64];
    let n = GetTextFaceW(hdc, Some(&mut buf)).clamp(0, 63) as usize;
    SelectObject(hdc, old);
    if String::from_utf16_lossy(&buf[..n]).eq_ignore_ascii_case("Segoe Fluent Icons") {
        return fluent;
    }
    let _ = DeleteObject(fluent.into());
    mk(w!("Segoe MDL2 Assets"))
}

unsafe fn text(hdc: HDC, s: &str, rc: &mut RECT, fmt: DRAW_TEXT_FORMAT) {
    theme::draw_text(hdc, s, rc, fmt);
}

unsafe fn paint(hwnd: HWND) {
    let mut ps = PAINTSTRUCT::default();
    let wdc = BeginPaint(hwnd, &mut ps);
    let s = state(hwnd);
    let mut rc = RECT::default();
    if !s.is_null() && GetClientRect(hwnd, &mut rc).is_ok() {
        let lay = current(hwnd);
        let dpi = GetDpiForWindow(hwnd);
        let (cw, ch) = (rc.right.max(1), rc.bottom.max(1));
        let dc = CreateCompatibleDC(Some(wdc));
        let bmp = CreateCompatibleBitmap(wdc, cw, ch);
        let old_bmp = SelectObject(dc, bmp.into());
        crate::rtl::match_dc(dc, wdc);
        draw(dc, &*s, &lay, dpi, cw, ch);
        let _ = BitBlt(wdc, 0, 0, cw, ch, Some(dc), 0, 0, SRCCOPY);
        SelectObject(dc, old_bmp);
        let _ = DeleteObject(bmp.into());
        let _ = DeleteDC(dc);
    }
    let _ = EndPaint(hwnd, &ps);
}

unsafe fn fill(dc: HDC, r: &RECT, color: u32) {
    let b = CreateSolidBrush(COLORREF(color));
    FillRect(dc, r, b);
    let _ = DeleteObject(b.into());
}

unsafe fn draw(dc: HDC, s: &State, lay: &TabLayout, dpi: u32, cw: i32, ch: i32) {
    let t = &s.theme;
    fill(
        dc,
        &RECT {
            left: 0,
            top: 0,
            right: cw,
            bottom: ch,
        },
        t.background,
    );
    SetBkMode(dc, TRANSPARENT);
    let font = if s.font.is_invalid() {
        HFONT(GetStockObject(DEFAULT_GUI_FONT).0)
    } else {
        s.font
    };
    let bold = if s.bold.is_invalid() { font } else { s.bold };
    let glyphs = icon_font(
        dc,
        scale(if theme::text_scale() > 100 { 14 } else { 12 }, dpi),
    );
    let pad = scale(12, dpi);
    let radius = scale(8, dpi);
    let m = scale(4, dpi);
    // Each tab is a pill inset in its slot: active = surface, hovered = the hover fill, others transparent.
    let pill = |r: &RECT| RECT {
        left: r.left + m / 2,
        top: r.top + m,
        right: r.right - m / 2,
        bottom: r.bottom - m,
    };
    let fmt = DT_END_ELLIPSIS | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX;
    let glyph_fmt = DT_CENTER | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX;

    for (i, title) in s.titles.iter().enumerate().filter(|(i, _)| lay.is_shown(*i)) {
        let r = lay.rect(i);
        let p = pill(&r);
        let is_active = i == s.active;
        let hovered = matches!(s.hover, Hit::Tab(j) | Hit::Close(j) if j == i);
        if is_active {
            theme::fill_round(dc, &p, t.surface, radius);
            // Surface and background are the same color in a contrast theme: the pill needs an edge.
            if t.contrast.is_some() {
                theme::outline_round(dc, &p, t.text, radius, scale(2, dpi));
            }
            // The active mark: an accent line 2 px high along the pill's lower edge, 12 px in from both ends.
            let line = RECT {
                left: p.left + pad,
                top: p.bottom - scale(2, dpi).max(1),
                right: p.right - pad,
                bottom: p.bottom,
            };
            fill(dc, &line, t.accent);
        } else if hovered {
            theme::fill_round(dc, &p, theme::hover(t), radius);
            theme::hot_outline(dc, &p, t, radius, dpi);
        }
        // The other pane's tab: an outline, in every theme.
        if s.partner == Some(i) && !is_active {
            theme::outline_round(dc, &p, t.secondary_text, radius, scale(1, dpi).max(1));
        }
        SetTextColor(
            dc,
            COLORREF(if is_active { t.text } else { t.secondary_text }),
        );
        let c = lay.close_rect(i);
        let old = SelectObject(dc, if is_active { bold } else { font }.into());
        let mut tr = RECT {
            left: r.left + pad,
            top: r.top,
            right: c.left - scale(4, dpi),
            bottom: r.bottom,
        };
        text(dc, title, &mut tr, fmt);
        if is_active || hovered {
            SelectObject(dc, glyphs.into());
            let mut cr = c;
            text(dc, "\u{E8BB}", &mut cr, glyph_fmt);
        }
        SelectObject(dc, old);
    }
    if s.focused && lay.is_shown(s.active) {
        theme::focus_ring(dc, &pill(&lay.rect(s.active)), t, t.surface, radius, dpi);
    }

    let old = SelectObject(dc, glyphs.into());
    for (r, glyph, hot) in [
        (lay.all_rect(), '\u{E70D}', s.hover == Hit::All),
        (lay.new_rect(), '\u{E710}', s.hover == Hit::New),
    ] {
        if r.right == r.left {
            continue;
        }
        let b = RECT {
            left: r.left + m,
            top: r.top + m,
            right: r.right - m,
            bottom: r.bottom - m,
        };
        if hot {
            theme::fill_round(dc, &b, theme::hover(t), radius);
            theme::hot_outline(dc, &b, t, radius, dpi);
        }
        SetTextColor(dc, COLORREF(t.secondary_text));
        let mut nr = r;
        text(dc, &glyph.to_string(), &mut nr, glyph_fmt);
    }
    SelectObject(dc, old);
    let _ = DeleteObject(glyphs.into());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hover_switch_rules() {
        assert_eq!(hover_switch(Some(1), Some(1), 0, true), Some(1));
        assert_eq!(
            hover_switch(Some(1), Some(1), 1, true),
            None,
            "already active"
        );
        assert_eq!(hover_switch(Some(1), Some(0), 0, true), None, "moved off");
        assert_eq!(hover_switch(Some(1), Some(1), 0, false), None, "dropped");
        assert_eq!(hover_switch(None, Some(1), 0, true), None);
    }

    #[test]
    fn tab_at_screen_and_drag_hover() {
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
            let tabs = create(parent, 7).unwrap();
            add(tabs, "a");
            add(tabs, "b");
            let _ = MoveWindow(tabs, 0, 0, 600, 36, false);
            let l = layout(2, 600, theme::text_dpi(GetDpiForWindow(tabs)));
            let center = |r: RECT| {
                let mut p = windows::Win32::Foundation::POINT {
                    x: (r.left + r.right) / 2,
                    y: (r.top + r.bottom) / 2,
                };
                let _ = ClientToScreen(tabs, &mut p);
                p
            };
            let p = center(l.rect(1));
            assert_eq!(tab_at_screen(tabs, p.x, p.y), Some(1));
            let p = center(l.new_rect());
            assert_eq!(tab_at_screen(tabs, p.x, p.y), None);
            drag_hover(tabs, Some(1));
            assert_eq!((*state(tabs)).drag_hover, Some(1));
            drag_hover(tabs, None);
            assert_eq!((*state(tabs)).drag_hover, None);
            let _ = DestroyWindow(parent);
        }
    }

    #[test]
    fn moved_rules() {
        assert_eq!((moved(0, 0, 2), moved(1, 0, 2), moved(2, 0, 1)), (2, 0, 2));
        assert_eq!((moved(0, 2, 0), moved(3, 2, 0), moved(1, 1, 1)), (1, 3, 1));
    }

    #[test]
    fn torn_out_rules() {
        let win = RECT {
            left: 100,
            top: 100,
            right: 500,
            bottom: 400,
        };
        assert!(
            torn_out(win, 99, 200)
                && torn_out(win, 500, 200)
                && torn_out(win, 200, 99)
                && torn_out(win, 200, 400)
        );
        assert!(!torn_out(win, 100, 100) && !torn_out(win, 499, 399));
    }

    #[test]
    fn slot_clamps() {
        let l = layout(3, 1000, 96);
        assert_eq!(
            (l.slot(-5), l.slot(179), l.slot(180), l.slot(5000)),
            (0, 0, 1, 2)
        );
        assert_eq!(layout(0, 1000, 96).slot(10), 0);
    }

    fn lp(x: i32, y: i32) -> LPARAM {
        LPARAM(((y as u16 as isize) << 16) | (x as u16 as isize))
    }

    /// A parent with a 600 px strip of tabs "a", "b", "c".
    unsafe fn strip3() -> (HWND, HWND, TabLayout) {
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
        let tabs = create(parent, 7).unwrap();
        for t in ["a", "b", "c"] {
            add(tabs, t);
        }
        let _ = MoveWindow(tabs, 0, 0, 600, 36, false);
        (
            parent,
            tabs,
            layout(3, 600, theme::text_dpi(GetDpiForWindow(tabs))),
        )
    }

    fn center(r: RECT) -> (i32, i32) {
        ((r.left + r.right) / 2, (r.top + r.bottom) / 2)
    }

    #[test]
    fn drag_reorders() {
        unsafe {
            let (parent, tabs, l) = strip3();
            let (x0, y0) = center(l.rect(0));
            let (x2, y2) = center(l.rect(2));
            SendMessageW(tabs, WM_LBUTTONDOWN, Some(WPARAM(1)), Some(lp(x0, y0)));
            SendMessageW(tabs, WM_MOUSEMOVE, Some(WPARAM(1)), Some(lp(x2, y2)));
            SendMessageW(tabs, WM_LBUTTONUP, Some(WPARAM(0)), Some(lp(x2, y2)));
            assert_eq!((*state(tabs)).titles, ["b", "c", "a"]);
            assert_eq!(active(tabs), 2);
            assert!((*state(tabs)).press.is_none());
            let _ = DestroyWindow(parent);
        }
    }

    thread_local!(static CODES: std::cell::RefCell<Vec<u32>> = Default::default());

    unsafe extern "system" fn record(
        h: HWND,
        m: u32,
        w: WPARAM,
        l: LPARAM,
        _: usize,
        _: usize,
    ) -> LRESULT {
        if m == WM_NOTIFY {
            CODES.with_borrow_mut(|c| c.push((*(l.0 as *const NMHDR)).code));
        }
        windows::Win32::UI::Shell::DefSubclassProc(h, m, w, l)
    }

    thread_local!(static NOTES: std::cell::RefCell<Vec<(u32, usize)>> = Default::default());

    unsafe extern "system" fn record_nm(
        h: HWND,
        m: u32,
        w: WPARAM,
        l: LPARAM,
        _: usize,
        _: usize,
    ) -> LRESULT {
        if m == WM_NOTIFY {
            NOTES.with_borrow_mut(|c| {
                c.push((
                    (*(l.0 as *const NMHDR)).code,
                    (*(l.0 as *const NmTab)).index,
                ))
            });
        }
        windows::Win32::UI::Shell::DefSubclassProc(h, m, w, l)
    }

    #[test]
    fn keyboard_switches_and_menus() {
        use windows::Win32::UI::Input::KeyboardAndMouse::{VK_END, VK_HOME, VK_RIGHT};
        unsafe {
            let (parent, tabs, _) = strip3();
            let _ = windows::Win32::UI::Shell::SetWindowSubclass(parent, Some(record_nm), 2, 0);
            let key = |k| SendMessageW(tabs, WM_KEYDOWN, Some(WPARAM(k as usize)), None);
            let seen = || NOTES.with_borrow(|c| c.clone());
            assert_eq!(active(tabs), 0);
            key(VK_RIGHT.0);
            assert_eq!((active(tabs), seen()), (1, vec![(TN_SELECT, 1)]));
            key(VK_RIGHT.0);
            key(VK_RIGHT.0);
            assert_eq!(
                (active(tabs), seen().len()),
                (2, 2),
                "the second Right is clamped and silent"
            );
            key(VK_END.0);
            assert_eq!(seen().len(), 2, "End on the last tab notifies nothing");
            key(VK_HOME.0);
            assert_eq!((active(tabs), seen().len()), (0, 3));
            SendMessageW(tabs, WM_CONTEXTMENU, Some(WPARAM(0)), Some(LPARAM(-1)));
            assert_eq!(seen().last(), Some(&(TN_CONTEXT_KEY, 0)));
            SendMessageW(tabs, WM_CONTEXTMENU, Some(WPARAM(0)), Some(lp(5, 5)));
            assert_eq!(
                seen().len(),
                4,
                "a pointer-placed menu message is the mouse's"
            );
            // MAKELPARAM(-1, -1) zero-extended, as a 64-bit lparam can carry it, is the keyboard's too.
            SendMessageW(
                tabs,
                WM_CONTEXTMENU,
                Some(WPARAM(0)),
                Some(LPARAM(0xFFFF_FFFF)),
            );
            assert_eq!(
                seen().len(),
                5,
                "(-1, -1) in the low 32 bits is a keyboard menu"
            );
            let _ = DestroyWindow(parent);
        }
    }

    #[test]
    fn menu_point_under_tab() {
        unsafe {
            let (parent, tabs, l) = strip3();
            let mut p = POINT {
                x: l.rect(1).left,
                y: l.rect(1).bottom,
            };
            let _ = ClientToScreen(tabs, &mut p);
            let got = menu_point(tabs, 1);
            assert_eq!((got.x, got.y), (p.x, p.y));
            let _ = DestroyWindow(parent);
        }
    }

    #[test]
    fn only_a_release_outside_the_window_tears() {
        unsafe {
            let (parent, tabs, l) = strip3();
            let _ = windows::Win32::UI::Shell::SetWindowSubclass(parent, Some(record), 1, 0);
            let (x, y) = center(l.rect(0));
            for to in [300, 900] {
                SendMessageW(tabs, WM_LBUTTONDOWN, Some(WPARAM(1)), Some(lp(x, y)));
                SendMessageW(tabs, WM_MOUSEMOVE, Some(WPARAM(1)), Some(lp(x, to)));
                SendMessageW(tabs, WM_LBUTTONUP, Some(WPARAM(0)), Some(lp(x, to)));
            }
            // 300 px under the strip is still in the 600 px window; 900 is below it.
            assert_eq!(
                CODES.with_borrow(|c| c.iter().filter(|&&c| c == TN_TEAR).count()),
                1
            );
            let _ = DestroyWindow(parent);
        }
    }

    #[test]
    fn click_without_move_keeps_order() {
        unsafe {
            let (parent, tabs, l) = strip3();
            set_active(tabs, 1);
            let (x, y) = center(l.rect(0));
            SendMessageW(tabs, WM_LBUTTONDOWN, Some(WPARAM(1)), Some(lp(x, y)));
            SendMessageW(tabs, WM_LBUTTONUP, Some(WPARAM(0)), Some(lp(x, y)));
            assert_eq!((*state(tabs)).titles, ["a", "b", "c"]);
            assert_eq!(active(tabs), 0);
            let _ = DestroyWindow(parent);
        }
    }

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
    fn layout_three_tabs() {
        let l = layout(3, 1000, 96);
        let r0 = l.rect(0);
        assert_eq!((r0.left, r0.right - r0.left), (0, 180));
        assert_eq!(l.new_rect().left, l.rect(2).right);
        // Mock measurements (font em 40/3, line 18): no real font is consulted.
        assert_eq!(height_with(96, 40.0 / 3.0, 18), 30);
        assert_eq!(height_with(192, 40.0 / 3.0, 18), 60);
    }

    #[test]
    fn layout_many_tabs_min_width() {
        let l = layout(20, 1000, 96);
        let r = l.rect(0);
        assert!(r.right - r.left >= 80);
    }

    #[test]
    fn overflow_keeps_the_active_tab_and_both_buttons() {
        // 20 tabs in 1000 px: + and All take 72, 11 whole tabs of 80+ fit; the active one is always among them.
        let l = layout_at(20, 1000, 96, 100, 15, 0);
        assert_eq!(
            (l.first(), (0..20).filter(|&i| l.is_shown(i)).count()),
            (5, 11)
        );
        assert!(l.is_shown(15) && !l.is_shown(4) && !l.is_shown(16));
        assert_eq!(
            l.rect(4),
            RECT::default(),
            "no click target for a tab off the strip"
        );
        let (a, n) = (l.all_rect(), l.new_rect());
        assert_eq!(
            (a.right - a.left, n.left, n.right - n.left),
            (36, a.right, 36)
        );
        assert!(n.right <= 1000 && l.rect(15).right <= a.left);
        assert_eq!(l.hit(a.left + 2, 5), Hit::All);
        assert_eq!(l.hit(n.left + 2, 5), Hit::New);
        // Equal widths, the remainder to the first ones.
        let w: Vec<i32> = (5..16).map(|i| l.rect(i).right - l.rect(i).left).collect();
        assert_eq!(w.iter().sum::<i32>(), 1000 - 72);
        assert!(w.iter().all(|&x| x == 84 || x == 85) && w[0] >= w[10]);
        // Moving the active tab left shifts the window only as far as needed; the start keeps it.
        assert_eq!(layout_at(20, 1000, 96, 100, 7, 5).first(), 5);
        assert_eq!(layout_at(20, 1000, 96, 100, 2, 5).first(), 2);
        assert_eq!(layout_at(20, 1000, 96, 100, 19, 0).first(), 9);
        // Too narrow even for one: one tab still shows.
        assert_eq!(
            (0..20)
                .filter(|&i| layout_at(20, 100, 96, 100, 3, 0).is_shown(i))
                .collect::<Vec<_>>(),
            vec![3]
        );
    }

    #[test]
    fn six_tabs_fit_at_large_text_and_display_scale() {
        // The audit's window at 120 DPI and 225 %: no All button, every tab and + on the strip, no text scaling of widths.
        let l = layout_at(6, 1224, 120, 225, 5, 0);
        assert_eq!(l.all_rect(), RECT::default());
        assert!((0..6).all(|i| l.is_shown(i)) && l.new_rect().right <= 1224);
        assert_eq!(
            (
                l.rect(0).right - l.rect(0).left,
                l.rect(5).right - l.rect(5).left
            ),
            (197, 196),
            "(1224 - 45) / 6, under the 275 px cap, the 3 px left over to the first"
        );
        // The cap: 180 at 100 %, 220 at 225 % (at 96 DPI).
        assert_eq!(
            (
                layout_at(2, 2000, 96, 100, 0, 0).rect(0).right,
                layout_at(2, 2000, 96, 225, 0, 0).rect(0).right
            ),
            (180, 220)
        );
        // The close button is a 24 px square 6 px from the trailing edge, at any text size.
        let c = layout_at(2, 2000, 96, 225, 0, 0).close_rect(0);
        assert_eq!((c.right - c.left, 220 - c.right), (24, 6));
    }

    #[test]
    fn hit_testing() {
        let l = layout(3, 1000, 96);
        let c = l.close_rect(1);
        assert_eq!(l.hit(c.left + 2, c.top + 2), Hit::Close(1));
        assert_eq!(l.hit(l.rect(1).left + 5, 5), Hit::Tab(1));
        let n = l.new_rect();
        assert_eq!(l.hit(n.left + 2, 5), Hit::New);
        assert_eq!(l.hit(n.right + 50, 5), Hit::None);
        assert_eq!(layout(0, 1000, 96).hit(100, 5), Hit::None);
    }

    #[test]
    fn create_add_remove() {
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
            let tabs = create(parent, 7).unwrap();
            assert_eq!(add(tabs, "a"), 0);
            assert_eq!(add(tabs, "b"), 1);
            assert_eq!(count(tabs), 2);
            set_active(tabs, 1);
            assert_eq!(active(tabs), 1);
            set_title(tabs, 0, "renamed");
            set_theme(tabs, &Theme::dark());
            move_tab(tabs, 0, 1);
            assert_eq!(
                ((*state(tabs)).titles.clone(), active(tabs)),
                (vec!["b".to_string(), "renamed".to_string()], 0)
            );
            pump();
            remove(tabs, 0);
            assert_eq!((active(tabs), count(tabs)), (0, 1));
            pump();
            let _ = DestroyWindow(parent);
        }
    }

    #[test]
    fn contrast_active_tab_is_outlined() {
        use windows::Win32::Graphics::Gdi::{COLOR_WINDOW, COLOR_WINDOWTEXT};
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
            let tabs = create(parent, 7).unwrap();
            add(tabs, "a");
            add(tabs, "b");
            set_active(tabs, 1);
            let t = theme::effective_theme(&Theme::light(), true, |i| {
                if i == COLOR_WINDOW {
                    0xFFFFFF
                } else if i == COLOR_WINDOWTEXT {
                    0
                } else {
                    0x0000FF
                }
            });
            set_theme(tabs, &t);
            let h = height(96);
            let dc = CreateCompatibleDC(None);
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: 400,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits = std::ptr::null_mut();
            let bmp =
                CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0).unwrap();
            let old = SelectObject(dc, bmp.into());
            let lay = layout(2, 400, 96);
            draw(dc, &*state(tabs), &lay, 96, 400, h);
            let _ = GdiFlush();
            let px = std::slice::from_raw_parts(bits as *const u32, (400 * h) as usize);
            let r = lay.rect(1);
            let (left, y) = (r.left + scale(4, 96) / 2, (r.top + r.bottom) / 2);
            let at = |x: i32| px[(y * 400 + x) as usize] & 0xFF_FFFF;
            assert_eq!(
                (at(left), at(left + 1)),
                (0, 0),
                "the outline is the text color"
            );
            assert_eq!(at(left + 6), 0xFF_FFFF, "inside the pill");
            SelectObject(dc, old);
            let _ = DeleteObject(bmp.into());
            let _ = DeleteDC(dc);
            let _ = DestroyWindow(parent);
        }
    }

    #[test]
    fn accessible_tabs_and_new_button() {
        use rexplorer_core::com::ComInit;

        use crate::acc_test::*;
        let _com = ComInit::sta();
        unsafe {
            let (parent, tabs, l) = strip3();
            let _ = windows::Win32::UI::Shell::SetWindowSubclass(parent, Some(record_nm), 2, 0);
            let acc = object(tabs);
            let k = kids(&acc);
            assert_eq!(
                k.iter().map(|k| k.name.as_str()).collect::<Vec<_>>(),
                ["a", "b", "c", "New tab"]
            );
            assert_eq!(
                k.iter().map(|k| k.role).collect::<Vec<_>>(),
                [
                    ROLE_SYSTEM_PAGETAB,
                    ROLE_SYSTEM_PAGETAB,
                    ROLE_SYSTEM_PAGETAB,
                    ROLE_SYSTEM_PUSHBUTTON
                ]
            );
            assert_eq!(
                k.iter().map(|k| k.state & STATE_SYSTEM_SELECTED != 0).collect::<Vec<_>>(),
                [true, false, false, false]
            );
            #[allow(clippy::needless_range_loop)] // i also indexes l.rect(i), not only k
            for i in 0..3 {
                let r = screen(tabs, l.rect(i));
                assert_eq!(
                    (
                        k[i].rect.left,
                        k[i].rect.top,
                        k[i].rect.right,
                        k[i].rect.bottom
                    ),
                    (r.left, r.top, r.right, r.bottom)
                );
            }
            let r = screen(tabs, l.new_rect());
            assert_eq!((k[3].rect.left, k[3].rect.right), (r.left, r.right));
            let r0 = root(&acc);
            assert_eq!(
                (r0.name.as_str(), r0.role),
                ("Tabs", ROLE_SYSTEM_PAGETABLIST)
            );
            // A screen reader's "2 of 3": New tab is not one of the tabs.
            assert_eq!(
                uia_kids(tabs).iter().map(|k| (k.0.as_str(), k.1, k.2)).collect::<Vec<_>>(),
                [("a", 1, 3), ("b", 2, 3), ("c", 3, 3), ("New tab", 0, 0)]
            );
            NOTES.with_borrow_mut(|c| c.clear());
            invoke(&acc, 2).unwrap();
            assert_eq!(NOTES.with_borrow(|c| c.clone()), [(TN_SELECT, 1)]);
            assert_eq!(active(tabs), 1);
            set_active(tabs, 0);
            NOTES.with_borrow_mut(|c| c.clear());
            let (x, y) = center(l.rect(1));
            SendMessageW(tabs, WM_LBUTTONDOWN, Some(WPARAM(1)), Some(lp(x, y)));
            SendMessageW(tabs, WM_LBUTTONUP, Some(WPARAM(0)), Some(lp(x, y)));
            assert_eq!(
                NOTES.with_borrow(|c| c.clone()),
                [(TN_SELECT, 1)],
                "the same record as a click"
            );
            NOTES.with_borrow_mut(|c| c.clear());
            invoke(&acc, 4).unwrap();
            assert_eq!(NOTES.with_borrow(|c| c.clone()), [(TN_NEW, 0)]);
            let hk = hook();
            set_active(tabs, 2);
            assert!(hk.take().contains(&(EVENT_OBJECT_SELECTION, tabs, 3)));
            set_active(tabs, 2);
            assert!(hk.take().is_empty(), "no event when nothing changed");
            set_title(tabs, 0, "x");
            assert!(hk.take().contains(&(EVENT_OBJECT_NAMECHANGE, tabs, 1)));
            add(tabs, "d");
            assert!(hk.take().contains(&(EVENT_OBJECT_REORDER, tabs, 0)));
            drop(hk);
            let _ = DestroyWindow(parent);
            assert_eq!(
                acc.accChildCount().unwrap_err().code(),
                windows::Win32::Foundation::CO_E_OBJNOTCONNECTED
            );
        }
    }
}

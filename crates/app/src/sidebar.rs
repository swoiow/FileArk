//! Places sidebar, window class "FileboxSidebar": titled sections of rows (small icon + label), the current place
//! marked with the shared flat row highlight. A click sends WM_NOTIFY SN_PICK with an `NmSidebar` to the parent, which reads the row's
//! target with `target`; a right-click sends SN_CONTEXT the same way. Rows with an empty section title have no
//! header. Rows (and their icons) are built by the caller, typically on a worker thread.

use std::ffi::c_void;
use std::mem::size_of;
use std::sync::Once;

use fm_core::access;
use fm_core::i18n::tr;
use fm_core::settings::Theme;
use fm_core::tags::ColorLabel;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Accessibility::{ROLE_SYSTEM_LIST, ROLE_SYSTEM_LISTITEM};
use windows::Win32::UI::Controls::{NMHDR, WM_MOUSELEAVE};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetFocus,
    SetFocus,
    TME_LEAVE,
    TRACKMOUSEEVENT,
    TrackMouseEvent,
    VIRTUAL_KEY,
    VK_DOWN,
    VK_END,
    VK_ESCAPE,
    VK_HOME,
    VK_NEXT,
    VK_PRIOR,
    VK_RETURN,
    VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, Result, w};

use crate::theme;

pub const SN_PICK: u32 = 0x9031;
pub const SN_CONTEXT: u32 = 0x9032;
/// A context menu asked by keyboard (Shift+F10, Menu key) for the focused row; place it with `menu_point`.
pub const SN_CONTEXT_KEY: u32 = 0x9033;
/// Test hook (the smoke test clicks rows): returns the client-space top of row `wparam`, or -1.
pub const SM_ROW_TOP: u32 = WM_APP + 0x40;
/// Test hook: sets the window text to row `wparam`'s target (WM_GETTEXT reads it from another process) and
/// returns its length, or -1 when there is no such row.
pub const SM_ROW_TARGET: u32 = WM_APP + 0x41;

#[repr(C)]
pub struct NmSidebar {
    pub hdr: NMHDR,
    pub index: usize,
}

pub struct Row {
    /// Section title; consecutive rows with the same title form a section.
    pub section: &'static str,
    pub label: String,
    /// Parsing name of the place (navigable, and matched against the current folder).
    pub target: String,
    /// Owned by the sidebar once passed to `set_rows`.
    pub icon: Option<HICON>,
    /// Drawn with a pin at its end, as Explorer's navigation pane marks what Quick Access has pinned.
    pub pinned: bool,
    /// A bookmark whose target has not answered: a plain folder icon, and no drop.
    pub plain: bool,
}

// ---- pure model -----------------------------------------------------------------------------

// Section spacing is independent of the file density. Row content spacing
// uses the layout resolver; these constants describe section boundaries only.
const TOP: i32 = 8;
const HEADER: i32 = 28;
const GAP: i32 = 8;

fn scale(px: i32, dpi: u32) -> i32 {
    px * dpi as i32 / 96
}

/// The visible fill is inset independently of the row's content and hit
/// rectangle, exactly as in the app's other flat row renderers.
fn highlight_rect(cw: i32, top: i32, bottom: i32, dpi: u32) -> Option<RECT> {
    let bounds = RECT {
        left: 0,
        top,
        right: cw,
        bottom,
    };
    let r = crate::ui::row_highlight_rect(bounds, bounds, dpi, false);
    (r.right > r.left && r.bottom > r.top).then_some(r)
}

/// Nav spacing is semantic and independent of the active file view.
fn nav_metrics(dpi: u32) -> crate::layout::Metrics {
    crate::layout::Metrics {
        dpi,
        font_em: theme::font_em(),
        line_px: theme::line(dpi),
    }
}

fn nav_spacing(dpi: u32) -> crate::layout::Spacing {
    let metrics = nav_metrics(dpi);
    crate::layout::spacing(
        0,
        metrics.font_em,
        metrics.dip_min(metrics.line_px),
        crate::layout::Density::Balanced,
    )
}

/// All navigation paint/hit/scroll/UIA rectangles use the same measured row.
fn nav_row_h(dpi: u32) -> i32 {
    nav_metrics(dpi).nav_row_px()
}

/// The display DPI used for the row geometry; accessibility text scaling is
/// separately included in the measured font line.
fn row_dpi(hwnd: HWND) -> u32 {
    unsafe { GetDpiForWindow(hwnd) }
}

/// A section heading's height at `dpi`: 28 px, or the measured line plus 8.
fn header_h(dpi: u32) -> i32 {
    scale(HEADER, dpi).max(theme::heading_line(dpi) + scale(8, dpi))
}

/// Vertical extent of each row in content coordinates (left and right are 0: rows span the width).
/// Each section starts with a header; sections are `GAP` apart. Pure: row and header heights are
/// injected measurements, so tests mock them instead of depending on the machine's fonts.
pub fn layout_with(rows: &[Row], dpi: u32, row_h: i32, header_h: i32) -> Vec<RECT> {
    let mut y = scale(TOP, dpi);
    let mut out = Vec::with_capacity(rows.len());
    for (i, r) in rows.iter().enumerate() {
        if i == 0 || rows[i - 1].section != r.section {
            y += if i > 0 { scale(GAP, dpi) } else { 0 }
                + if r.section.is_empty() { 0 } else { header_h };
        }
        out.push(RECT {
            left: 0,
            top: y,
            right: 0,
            bottom: y + row_h,
        });
        y += row_h;
    }
    out
}

pub fn layout(rows: &[Row], dpi: u32) -> Vec<RECT> {
    layout_with(rows, dpi, nav_row_h(dpi), header_h(dpi))
}

/// The keyboard row after `key`: Up / Down by one, Home / End, PageUp / PageDown by `page` rows, all clamped (no
/// wrap). With no row yet any of them lands on the first. None for other keys or no rows.
pub fn step(n: usize, focus: Option<usize>, key: VIRTUAL_KEY, page: usize) -> Option<usize> {
    if n == 0 || !matches!(key, VK_UP | VK_DOWN | VK_HOME | VK_END | VK_PRIOR | VK_NEXT) {
        return None;
    }
    let Some(f) = focus else { return Some(0) };
    Some(
        match key {
            VK_UP => f.saturating_sub(1),
            VK_DOWN => f + 1,
            VK_HOME => 0,
            VK_END => n - 1,
            VK_PRIOR => f.saturating_sub(page),
            _ => f + page,
        }
        .min(n - 1),
    )
}

/// The scroll that shows rows spanning `top..bottom` in a client `page` px tall, moving as little as it can.
pub fn shown(scroll: i32, top: i32, bottom: i32, page: i32) -> i32 {
    if top < scroll {
        top
    } else if bottom > scroll + page {
        bottom - page
    } else {
        scroll
    }
}

/// Row under content-space `y`.
pub fn hit(rects: &[RECT], y: i32) -> Option<usize> {
    rects.iter().position(|r| y >= r.top && y < r.bottom)
}

/// The row whose target is `current`, else the one that is its nearest ancestor (longest parsing-name prefix
/// ending at a path separator), compared case-insensitively.
pub fn best_match<'a>(targets: impl Iterator<Item = &'a str>, current: &str) -> Option<usize> {
    let cur = current.to_lowercase();
    targets
        .enumerate()
        .map(|(i, t)| (i, t.to_lowercase()))
        .filter(|(_, t)| {
            !t.is_empty()
                && (cur == *t
                    || (cur.starts_with(t.as_str())
                        && (t.ends_with('\\') || cur[t.len()..].starts_with('\\'))))
        })
        .max_by_key(|(_, t)| t.len())
        .map(|(i, _)| i)
}

// ---- window ---------------------------------------------------------------------------------

struct State {
    rows: Vec<Row>,
    /// Only these rows have matching Shell Place records in panes.
    places: usize,
    colors_collapsed: bool,
    rects: Vec<RECT>,
    rects_dpi: u32,
    /// The row height `rects` were made for (the compact view changes it).
    rects_row: i32,
    current: String,
    selected: Option<usize>,
    /// The keyboard row, independent of the current navigation place.
    focus: Option<usize>,
    /// Input modality; a mouse click moves focus, but does not request a keyboard ring.
    keyboard_focus: bool,
    typed: String,
    typed_at: u32,
    hover: Option<usize>,
    pressed: Option<usize>,
    tracking: bool,
    scroll: i32,
    /// What the scroll bar was last told (content height, page, position): it is set again only when one changes.
    bar: (i32, i32, i32),
    theme: Theme,
    font: HFONT,
    header_font: HFONT,
    header_dpi: u32,
    pin_font: HFONT,
    acc: Option<access::Server>,
}

impl State {
    unsafe fn sync(&mut self, hwnd: HWND) {
        let dpi = row_dpi(hwnd);
        if self.rects_dpi != dpi
            || self.rects_row != nav_row_h(dpi)
            || self.rects.len() != self.rows.len()
        {
            self.rects = layout(&self.rows, dpi);
            self.rects_dpi = dpi;
            self.rects_row = nav_row_h(dpi);
        }
        // Keep the scroll inside the content.
        let mut rc = RECT::default();
        let _ = GetClientRect(hwnd, &mut rc);
        let content = self.rects.last().map_or(0, |r| r.bottom + scale(TOP, dpi));
        self.scroll = self.scroll.clamp(0, (content - rc.bottom).max(0));
        // The bar shows only while the rows do not fit, as the list's. Showing or hiding it changes the client's width,
        // not its height, so the WM_SIZE it sends (back into `sync`) finds nothing changed. Last: that WM_SIZE re-enters.
        let bar = (content, rc.bottom, self.scroll);
        if bar != self.bar {
            self.bar = bar;
            let si = SCROLLINFO {
                cbSize: size_of::<SCROLLINFO>() as u32,
                fMask: SIF_RANGE | SIF_PAGE | SIF_POS,
                nMin: 0,
                nMax: content - 1,
                nPage: rc.bottom.max(0) as u32,
                nPos: self.scroll,
                ..Default::default()
            };
            crate::scrollbar::set_scroll_info(hwnd, SB_VERT, &si);
        }
    }

    fn reselect(&mut self) {
        self.selected = best_match(self.rows.iter().map(|r| r.target.as_str()), &self.current);
    }
}

fn destroy_icons(rows: &[Row]) {
    for i in rows.iter().filter_map(|r| r.icon) {
        let _ = unsafe { DestroyIcon(i) };
    }
}

unsafe fn state<'a>(hwnd: HWND) -> Option<&'a mut State> {
    (GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut State).as_mut()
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
                lpszClassName: w!("FileboxSidebar"),
                ..Default::default()
            };
            RegisterClassW(&wc);
        });
        // Freed by WM_NCDESTROY.
        let st = Box::into_raw(Box::new(State {
            rows: Vec::new(),
            places: usize::MAX,
            colors_collapsed: false,
            rects: Vec::new(),
            rects_dpi: 0,
            rects_row: 0,
            current: String::new(),
            selected: None,
            focus: None,
            keyboard_focus: false,
            typed: String::new(),
            typed_at: 0,
            hover: None,
            pressed: None,
            tracking: false,
            scroll: 0,
            bar: (-1, -1, -1),
            theme: Theme::light(),
            font: HFONT::default(),
            header_font: HFONT::default(),
            header_dpi: 0,
            pin_font: HFONT::default(),
            acc: None,
        }));
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("FileboxSidebar"),
            PCWSTR::null(),
            WS_CHILD | WS_CLIPSIBLINGS | WS_VSCROLL,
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
            s.theme = t.clone();
            s.header_dpi = 0; // the header font follows the theme's face
            theme::apply_scroll_control(hwnd, t, t.background, false); // the scroll bar's
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
    }
}

/// Replaces the rows and takes ownership of their icons. Rows equal to the current ones (same sections, labels,
/// targets and pins) change nothing: their new icons are destroyed and the sidebar does not repaint.
pub fn set_rows(hwnd: HWND, mut rows: Vec<Row>) {
    unsafe {
        let Some(s) = state(hwnd) else {
            return destroy_icons(&rows);
        };
        let key = |r: &Row| {
            (
                r.section,
                r.label.clone(),
                r.target.clone(),
                r.pinned,
                r.plain,
            )
        };
        if s.rows.len() == rows.len() && s.rows.iter().zip(&rows).all(|(a, b)| key(a) == key(b)) {
            // The same rows: only the icons are new (made for another display scale, or changed).
            s.rows
                .iter_mut()
                .zip(&mut rows)
                .for_each(|(a, b)| std::mem::swap(&mut a.icon, &mut b.icon));
            let _ = InvalidateRect(Some(hwnd), None, false);
            return destroy_icons(&rows);
        }
        destroy_icons(&s.rows);
        s.rows = rows;
        s.rects.clear();
        s.focus = s.focus.filter(|&f| f < s.rows.len());
        s.hover = None;
        s.pressed = None;
        s.reselect();
        let _ = InvalidateRect(Some(hwnd), None, false);
        access::event(EVENT_OBJECT_REORDER, hwnd, None);
    }
}

/// The color section is a purely app-owned list of shortcuts, not Shell
/// Places. Its entries are appended after all ordinary rows; no PIDLs or
/// icons are synthesized, and their `plain` flag denies folder drops.
fn color_rows(collapsed: bool) -> Vec<Row> {
    let row = |label: String, target: String| Row {
        section: "",
        label,
        target,
        icon: None,
        pinned: false,
        plain: true,
    };
    let mut rows = vec![row(tr("side.colors").to_string(), String::new())];
    if !collapsed {
        rows.extend(ColorLabel::ALL.into_iter().map(|color| {
            row(
                crate::tags::color_name(Some(color)).to_string(),
                color_target(color),
            )
        }));
    }
    rows
}

fn color_target(color: ColorLabel) -> String {
    format!("filebox-color:{}", color.key())
}

#[derive(Debug, PartialEq, Eq)]
pub enum ColorPick {
    Place,
    Toggled,
    Color(ColorLabel),
}

/// Set the actual Shell places and keep the app-owned section's expansion
/// state across sidebar refreshes. No extra Shell probes are needed.
pub fn set_places(hwnd: HWND, mut rows: Vec<Row>) {
    unsafe {
        let Some(s) = state(hwnd) else {
            return destroy_icons(&rows);
        };
        s.places = rows.len();
        rows.extend(color_rows(s.colors_collapsed));
    }
    set_rows(hwnd, rows);
}

fn color_at(places: usize, index: usize, collapsed: bool) -> Option<ColorLabel> {
    if collapsed {
        return None;
    }
    ColorLabel::ALL.get(index.checked_sub(places.checked_add(1)?)?).copied()
}

/// Pick by index, not by interpreting a user's bookmark path as a command.
pub fn pick_color(hwnd: HWND, index: usize) -> ColorPick {
    unsafe {
        let Some(s) = state(hwnd) else {
            return ColorPick::Place;
        };
        if index < s.places || index >= s.rows.len() {
            return ColorPick::Place;
        }
        if index == s.places {
            s.colors_collapsed = !s.colors_collapsed;
            s.rows.truncate(s.places);
            s.rows.extend(color_rows(s.colors_collapsed));
            s.rects.clear();
            s.focus = Some(index);
            s.pressed = None;
            s.hover = None;
            s.reselect();
            reveal(hwnd, s);
            let _ = InvalidateRect(Some(hwnd), None, false);
            access::event(EVENT_OBJECT_REORDER, hwnd, None);
            return ColorPick::Toggled;
        }
        color_at(s.places, index, s.colors_collapsed).map_or(ColorPick::Place, ColorPick::Color)
    }
}

/// Show the collection's color as the selected place; ordinary paths keep
/// the same longest-prefix matching as before.
pub fn select_current(hwnd: HWND, current: &str, color: Option<ColorLabel>) {
    if let Some(color) = color {
        select(hwnd, &color_target(color));
    } else {
        select(hwnd, current);
    }
}

/// Marks the row for `current` (a parsing name) or its nearest ancestor.
pub fn select(hwnd: HWND, current: &str) {
    unsafe {
        if let Some(s) = state(hwnd) {
            s.current = current.to_string();
            let before = s.selected;
            s.reselect();
            if s.selected != before {
                let _ = InvalidateRect(Some(hwnd), None, false);
                if let Some(i) = s.selected {
                    // Enter on the row went there and the keyboard stayed: read the row, not only "selected".
                    if s.focus == Some(i) && GetFocus() == hwnd {
                        access::reread(hwnd, Some(i));
                    }
                    access::event(EVENT_OBJECT_SELECTION, hwnd, Some(i));
                }
            }
        }
    }
}

/// The parsing name behind row `index`, empty when there is no such row.
pub fn target(hwnd: HWND, index: usize) -> String {
    unsafe {
        state(hwnd)
            .and_then(|s| s.rows.get(index))
            .map(|r| r.target.clone())
            .unwrap_or_default()
    }
}

/// Row `index` is a bookmark that has not answered (`Row::plain`).
pub fn is_plain(hwnd: HWND, index: usize) -> bool {
    unsafe { state(hwnd).and_then(|s| s.rows.get(index)).is_some_and(|r| r.plain) }
}

/// Marks the row under screen point `pt` (None: none) as where a drag would drop, drawn as the hover: no mouse message
/// reaches the sidebar during a drag, so the hover is free for it.
pub fn drag_mark(hwnd: HWND, pt: Option<POINT>) {
    let row = pt.and_then(|p| row_at_screen(hwnd, p.x, p.y));
    unsafe {
        let Some(s) = state(hwnd) else { return };
        if s.hover != row {
            s.hover = row;
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
    }
}

/// Row under screen point (x, y).
pub fn row_at_screen(hwnd: HWND, x: i32, y: i32) -> Option<usize> {
    unsafe {
        let s = state(hwnd)?;
        let mut p = POINT { x, y };
        let _ = ScreenToClient(hwnd, &mut p);
        s.sync(hwnd);
        hit(&s.rects, p.y + s.scroll)
    }
}

/// Row `index`'s place on screen for a keyboard-opened menu: its bottom-left, or the client's top-left when it is
/// scrolled out.
pub fn menu_point(hwnd: HWND, index: usize) -> POINT {
    unsafe {
        let mut p = POINT::default();
        if let Some(s) = state(hwnd) {
            s.sync(hwnd);
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            if let Some(r) = s
                .rects
                .get(index)
                .filter(|r| r.bottom - s.scroll > 0 && r.top - s.scroll < rc.bottom)
            {
                p = POINT {
                    x: scale(
                        nav_spacing(GetDpiForWindow(hwnd)).nav_outer_x,
                        GetDpiForWindow(hwnd),
                    ),
                    y: r.bottom - s.scroll,
                };
            }
        }
        let _ = ClientToScreen(hwnd, &mut p);
        p
    }
}

/// Tells the parent about row `index`. Nothing may use the sidebar's state afterwards: the parent can destroy us.
unsafe fn notify(hwnd: HWND, code: u32, index: usize) {
    if let Ok(parent) = GetParent(hwnd) {
        let id = GetDlgCtrlID(hwnd) as usize;
        let nm = NmSidebar {
            hdr: NMHDR {
                hwndFrom: hwnd,
                idFrom: id,
                code,
            },
            index,
        };
        access::send_own(
            parent,
            WM_NOTIFY,
            WPARAM(id),
            LPARAM(&nm as *const _ as isize),
        );
    }
}

/// Scrolls the keyboard row into view.
unsafe fn reveal(hwnd: HWND, s: &mut State) {
    s.sync(hwnd);
    let Some((i, r)) = s.focus.and_then(|i| s.rects.get(i).map(|r| (i, *r))) else {
        return;
    };
    let dpi = row_dpi(hwnd);
    let starts_section =
        (i == 0 || s.rows[i - 1].section != s.rows[i].section) && !s.rows[i].section.is_empty();
    let mut rc = RECT::default();
    let _ = GetClientRect(hwnd, &mut rc);
    // The first and the last row bring the space above and below them along.
    // On a page shorter than heading and row together, the row wins.
    let top = if i == 0 {
        0
    } else {
        r.top
            - if starts_section {
                header_h(dpi).min((rc.bottom - (r.bottom - r.top)).max(0))
            } else {
                0
            }
    };
    let bottom = r.bottom
        + if i + 1 == s.rows.len() {
            scale(TOP, dpi)
        } else {
            0
        };
    s.scroll = shown(s.scroll, top, bottom, rc.bottom);
    s.sync(hwnd);
}

/// Reads only: a client may ask while the sidebar is in the middle of anything, so no `sync`.
unsafe fn acc_tree(hwnd: HWND, s: &State, t: &mut access::Tree) {
    let mut rc = RECT::default();
    let _ = GetClientRect(hwnd, &mut rc);
    t.name = tr("side.name").into();
    t.role = ROLE_SYSTEM_LIST;
    t.focusable = true;
    t.focus = s.focus;
    for (r, row) in layout(&s.rows, row_dpi(hwnd)).iter().zip(&s.rows) {
        let i = t.items.len();
        t.items.push(access::Item {
            name: row.label.clone(),
            description: if row.pinned {
                format!("{}, {}", row.section, tr("side.pinned"))
            } else {
                row.section.to_string()
            },
            role: ROLE_SYSTEM_LISTITEM,
            state: STATE_SYSTEM_SELECTABLE
                | if i == s.places {
                    if s.colors_collapsed {
                        STATE_SYSTEM_COLLAPSED
                    } else {
                        STATE_SYSTEM_EXPANDED
                    }
                } else {
                    0
                }
                | if s.selected == Some(i) {
                    STATE_SYSTEM_SELECTED
                } else {
                    0
                },
            rect: RECT {
                left: rc.left,
                top: r.top - s.scroll,
                right: rc.right,
                bottom: r.bottom - s.scroll,
            },
            action: tr("tb.action_open"),
            ..Default::default()
        });
    }
}

unsafe fn row_at(hwnd: HWND, s: &mut State, lparam: LPARAM) -> Option<usize> {
    s.sync(hwnd);
    hit(&s.rects, (lparam.0 >> 16) as i16 as i32 + s.scroll)
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_NCCREATE {
        let cs = &*(lparam.0 as *const CREATESTRUCTW);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    if msg == WM_NCDESTROY {
        let p = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) as *mut State;
        if !p.is_null() {
            let s = Box::from_raw(p);
            destroy_icons(&s.rows);
            for f in [s.header_font, s.pin_font] {
                if !f.is_invalid() {
                    let _ = DeleteObject(f.into());
                }
            }
        }
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let Some(s) = state(hwnd) else {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    };
    match msg {
        WM_ERASEBKGND => return LRESULT(1),
        WM_SETFONT => {
            s.font = HFONT(wparam.0 as *mut c_void);
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
        WM_PAINT => paint(hwnd, s),
        WM_GETOBJECT if access::is_client(lparam) => {
            return s.acc.get_or_insert_with(|| access::Server::new(hwnd)).answer(wparam);
        }
        access::WM_ACC_ITEMS if access::own_send(hwnd, msg, lparam) => {
            acc_tree(hwnd, s, &mut *(lparam.0 as *mut access::Tree));
            return LRESULT(1);
        }
        access::WM_ACC_INVOKE => {
            if wparam.0 < s.rows.len() {
                notify(hwnd, SN_PICK, wparam.0);
            }
        }
        WM_SIZE => {
            s.sync(hwnd);
            if GetFocus() == hwnd {
                reveal(hwnd, s);
            }
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
        SM_ROW_TARGET => {
            let Some(r) = s.rows.get(wparam.0) else {
                return LRESULT(-1);
            };
            let t = windows::core::HSTRING::from(r.target.as_str());
            let _ = SetWindowTextW(hwnd, PCWSTR(t.as_ptr()));
            return LRESULT(t.len() as isize);
        }
        SM_ROW_TOP => {
            s.sync(hwnd);
            return LRESULT(s.rects.get(wparam.0).map_or(-1, |r| (r.top - s.scroll) as isize));
        }
        // The bar, and touch panning: a window with a scroll bar gets a pan as WM_VSCROLL, as Home does.
        WM_VSCROLL => {
            let mut bar = crate::fit::Scroll::default();
            bar.y = s.scroll;
            if bar.on_message(hwnd, msg, wparam, nav_row_h(row_dpi(hwnd))) {
                s.scroll = bar.y;
                s.sync(hwnd);
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
        }
        WM_MOUSEWHEEL => {
            let delta = (wparam.0 >> 16) as i16 as i32;
            s.scroll -= delta * 3 * nav_row_h(row_dpi(hwnd)) / 120;
            s.sync(hwnd);
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
        WM_MOUSEMOVE => {
            if !s.tracking {
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                s.tracking = TrackMouseEvent(&mut tme).is_ok();
            }
            let h = row_at(hwnd, s, lparam);
            if s.hover != h {
                s.hover = h;
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
        }
        WM_MOUSELEAVE => {
            s.tracking = false;
            s.hover = None;
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
        WM_LBUTTONDOWN => {
            // As Explorer's navigation pane: a click takes the keyboard focus, onto the row clicked.
            s.keyboard_focus = false;
            s.pressed = row_at(hwnd, s, lparam);
            if s.pressed.is_some() {
                s.focus = s.pressed;
            }
            let _ = InvalidateRect(Some(hwnd), None, false);
            let _ = SetFocus(Some(hwnd));
        }
        WM_RBUTTONDOWN => {
            if s.keyboard_focus {
                s.keyboard_focus = false;
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
        }
        WM_LBUTTONUP | WM_RBUTTONUP => {
            let (picked, code) = if msg == WM_LBUTTONUP {
                (
                    s.pressed.take().filter(|&i| row_at(hwnd, s, lparam) == Some(i)),
                    SN_PICK,
                )
            } else {
                (row_at(hwnd, s, lparam), SN_CONTEXT)
            };
            if let Some(index) = picked {
                notify(hwnd, code, index);
            }
        }
        WM_SETFOCUS => {
            s.focus = s.focus.or(s.selected).or(if s.rows.is_empty() { None } else { Some(0) });
            // From the keyboard (F6): the row comes into view. Not from a click, whose row is under the pointer.
            if s.pressed.is_none() {
                s.keyboard_focus = true;
                reveal(hwnd, s);
            }
            let _ = InvalidateRect(Some(hwnd), None, false);
            if let Some(i) = s.focus {
                access::event(EVENT_OBJECT_FOCUS, hwnd, Some(i));
            }
        }
        WM_KILLFOCUS => {
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
        WM_UPDATEUISTATE | WM_CHANGEUISTATE => {
            // The system owns visibility of keyboard focus cues.
            let result = DefWindowProcW(hwnd, msg, wparam, lparam);
            let _ = InvalidateRect(Some(hwnd), None, false);
            return result;
        }
        WM_KEYDOWN => {
            if !s.keyboard_focus {
                s.keyboard_focus = true;
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            let key = VIRTUAL_KEY(wparam.0 as u16);
            if key == VK_RETURN {
                if let Some(i) = s.focus {
                    notify(hwnd, SN_PICK, i);
                }
            } else if key == VK_ESCAPE {
                // The main window hands the focus on to the view.
                if let Ok(parent) = GetParent(hwnd) {
                    let _ = SetFocus(Some(parent));
                }
            } else {
                let mut rc = RECT::default();
                let _ = GetClientRect(hwnd, &mut rc);
                let page = (rc.bottom / nav_row_h(row_dpi(hwnd)).max(1)).max(1) as usize;
                // Keys it does not handle (Shift+F10 among them) go on to DefWindowProc.
                let Some(f) = step(s.rows.len(), s.focus, key, page) else {
                    return DefWindowProcW(hwnd, msg, wparam, lparam);
                };
                s.focus = Some(f);
                reveal(hwnd, s);
                let _ = InvalidateRect(Some(hwnd), None, false);
                access::event(EVENT_OBJECT_FOCUS, hwnd, Some(f));
            }
        }
        // The keyboard's menu comes with (-1, -1) in the low 32 bits only.
        WM_CONTEXTMENU if lparam.0 as i32 == -1 && s.focus.is_some() => {
            if let Some(i) = s.focus {
                notify(hwnd, SN_CONTEXT_KEY, i);
            }
        }
        WM_CHAR => {
            if !s.keyboard_focus {
                s.keyboard_focus = true;
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            let now = GetMessageTime() as u32;
            let (typed, needle) = crate::list::type_ahead(
                &s.typed,
                s.typed_at,
                now,
                char::from_u32(wparam.0 as u32).unwrap_or('\0'),
            );
            if !needle.is_empty() {
                s.typed = typed;
                s.typed_at = now;
                let start = if needle.chars().count() == 1 {
                    s.focus.map_or(0, |f| f + 1)
                } else {
                    s.focus.unwrap_or(0)
                };
                if let Some(i) = crate::list::find_prefix(s.rows.len(), start, true, &needle, |i| {
                    s.rows[i].label.clone()
                }) {
                    s.focus = Some(i);
                    reveal(hwnd, s);
                    let _ = InvalidateRect(Some(hwnd), None, false);
                    access::event(EVENT_OBJECT_FOCUS, hwnd, Some(i));
                }
            }
        }
        _ => return DefWindowProcW(hwnd, msg, wparam, lparam),
    }
    LRESULT(0)
}

unsafe fn paint(hwnd: HWND, s: &mut State) {
    let mut ps = PAINTSTRUCT::default();
    let wdc = BeginPaint(hwnd, &mut ps);
    s.sync(hwnd);
    let mut rc = RECT::default();
    let _ = GetClientRect(hwnd, &mut rc);
    let (cw, ch) = (rc.right.max(1), rc.bottom.max(1));
    let (dpi, tdpi) = (
        GetDpiForWindow(hwnd),
        theme::text_dpi(GetDpiForWindow(hwnd)),
    );
    // Keyed on the text DPI so a text size change rebuilds the font too.
    if s.header_dpi != tdpi {
        for f in [s.header_font, s.pin_font] {
            if !f.is_invalid() {
                let _ = DeleteObject(f.into());
            }
        }
        s.header_font = theme::header_font(&s.theme, dpi, (s.theme.font_size - 1).clamp(6, 72));
        s.pin_font = theme::icon_font(tdpi, 10);
        s.header_dpi = tdpi;
    }
    let dc = CreateCompatibleDC(Some(wdc));
    let bmp = CreateCompatibleBitmap(wdc, cw, ch);
    let old_bmp = SelectObject(dc, bmp.into());
    crate::rtl::match_dc(dc, wdc);
    let t = &s.theme;
    let bg = CreateSolidBrush(COLORREF(t.background));
    FillRect(dc, &rc, bg);
    let _ = DeleteObject(bg.into());
    SetBkMode(dc, TRANSPARENT);
    let font = if s.font.is_invalid() {
        HFONT(GetStockObject(DEFAULT_GUI_FONT).0)
    } else {
        s.font
    };
    let old_font = SelectObject(dc, font.into());
    let sc = |v: i32| scale(v, dpi);
    let spacing = nav_spacing(dpi);
    let inset = sc(spacing.nav_outer_x);
    let pad = sc(spacing.nav_pad_x);
    let icon = sc(spacing.nav_icon).max(1);
    let gap = sc(spacing.nav_icon_gap);
    let focused = GetFocus() == hwnd;
    let cues = SendMessageW(hwnd, WM_QUERYUISTATE, None, None).0 as u32 & UISF_HIDEFOCUS == 0;
    for (i, row) in s.rows.iter().enumerate() {
        let Some(r) = s.rects.get(i) else { break };
        let (top, bottom) = (r.top - s.scroll, r.bottom - s.scroll);
        if bottom < 0 || top - header_h(dpi) > ch {
            continue;
        }
        if (i == 0 || s.rows[i - 1].section != row.section) && !row.section.is_empty() {
            SelectObject(dc, s.header_font.into());
            SetTextColor(dc, COLORREF(t.secondary_text));
            let mut hr = RECT {
                left: inset + pad,
                top: top - header_h(dpi),
                right: cw - inset,
                bottom: top - scale(4, dpi),
            };
            let mut text: Vec<u16> = row.section.encode_utf16().collect();
            let f = crate::rtl::text(
                dc,
                &text,
                DT_SINGLELINE | DT_BOTTOM | DT_NOPREFIX | DT_END_ELLIPSIS,
            );
            DrawTextW(dc, &mut text, &mut hr, f);
            SelectObject(dc, font.into());
        }
        let selected = s.selected == Some(i);
        let hot = s.hover == Some(i);
        let fill = theme::row_fill(t, t.background, selected, hot, None);
        let visual = highlight_rect(cw, top, bottom, dpi);
        if let Some(r) = &visual {
            theme::paint_row_fill(dc, r, t, t.background, fill, selected, hot, dpi);
        }
        let icon_x = inset + pad;
        let ink = if selected {
            theme::on_selection(t, t.text)
        } else {
            t.text
        };
        if i == s.places {
            let mut rr = RECT {
                left: icon_x,
                top,
                right: icon_x + icon,
                bottom,
            };
            SetTextColor(dc, COLORREF(ink));
            theme::draw_text(
                dc,
                if s.colors_collapsed { "▸" } else { "▾" },
                &mut rr,
                DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_NOPREFIX,
            );
        } else if let Some(color) = color_at(s.places, i, s.colors_collapsed) {
            let size = sc(10).max(3).min(icon);
            let x = icon_x + (icon - size) / 2;
            let y = top + (bottom - top - size) / 2;
            crate::tags::draw_color_dot(
                dc,
                RECT {
                    left: x,
                    top: y,
                    right: x + size,
                    bottom: y + size,
                },
                color,
                t,
                fill,
                ink,
            );
        } else if let Some(h) = row.icon {
            let _ = DrawIconEx(
                dc,
                icon_x,
                top + (bottom - top - icon) / 2,
                h,
                icon,
                icon,
                0,
                None,
                DI_NORMAL | DI_NOMIRROR,
            );
        }
        let mut lr = RECT {
            left: icon_x + icon + gap,
            top,
            right: (cw - inset - pad).max(icon_x + icon + gap),
            bottom,
        };
        if row.pinned {
            let mut pr = RECT {
                left: lr.right - icon,
                ..lr
            };
            lr.right = (pr.left - gap / 2).max(lr.left);
            SelectObject(dc, s.pin_font.into());
            let ink = if s.selected == Some(i) {
                theme::on_selection(t, t.secondary_text)
            } else {
                t.secondary_text
            };
            SetTextColor(dc, COLORREF(ink));
            if t.contrast.is_some()
                || !crate::line_icons::draw(dc, 0xE718, &pr, scale(10, tdpi), ink)
            {
                DrawTextW(
                    dc,
                    &mut [0xE718],
                    &mut pr,
                    DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_NOPREFIX,
                );
            }
            SelectObject(dc, font.into());
        }
        SetTextColor(
            dc,
            COLORREF(if s.selected == Some(i) {
                theme::on_selection(t, t.text)
            } else {
                t.text
            }),
        );
        theme::draw_text(
            dc,
            &row.label,
            &mut lr,
            DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS,
        );
        let row_focused = focused && s.focus == Some(i);
        if let Some(r) = &visual {
            if t.contrast.is_some() && row_focused && cues {
                let _ = DrawFocusRect(dc, r);
            } else if cues
                && crate::presentation::state::ring_visible(
                    row_focused,
                    selected,
                    s.keyboard_focus,
                    t.contrast.is_some(),
                )
            {
                theme::focus_ring(dc, r, t, fill, 0, dpi);
            }
        }
    }
    SelectObject(dc, old_font);
    let _ = BitBlt(wdc, 0, 0, cw, ch, Some(dc), 0, 0, SRCCOPY);
    SelectObject(dc, old_bmp);
    let _ = DeleteObject(bmp.into());
    let _ = DeleteDC(dc);
    let _ = EndPaint(hwnd, &ps);
}

#[cfg(test)]
#[path = "sidebar_tests.rs"]
mod tests;

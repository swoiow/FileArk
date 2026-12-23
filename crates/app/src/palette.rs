//! Ctrl+P fuzzy folder palette: a borderless rounded popup with an Edit on top and up to 10 self-drawn result rows.
#![allow(dead_code)] // until main.rs wires it in

use std::ffi::c_void;
use std::mem::size_of;
use std::sync::Once;

use rexplorer_core::access;
use rexplorer_core::fuzzy::{Candidate, rank};
use rexplorer_core::i18n::tr;
use rexplorer_core::settings::Theme;
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Accessibility::{ROLE_SYSTEM_LIST, ROLE_SYSTEM_LISTITEM};
use windows::Win32::UI::Controls::{NMHDR, WM_MOUSELEAVE};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, Result, w};

use crate::theme;

pub const PN_PICK: u32 = 0x9021;
pub const PN_CLOSE: u32 = 0x9022;

#[repr(C)]
pub struct NmPalette {
    pub hdr: NMHDR,
}

const MAX_ROWS: usize = 10;
const WIDTH: i32 = 560;
const TOP_GAP: i32 = 80;
/// The search field (32 high) with 8 around it.
const EDIT_AREA: i32 = 48;
const FIELD_H: i32 = 32;
const ROW_H: i32 = 32;
const PAD: i32 = 12;
/// Left edge of the typed text and of the result names.
const TEXT_X: i32 = 20;

const WM_APP_KEY: u32 = WM_APP + 1;
const WM_APP_BLUR: u32 = WM_APP + 2;
const ID_EDIT: usize = 1;

// ---- pure model ----

pub struct Model {
    cands: Vec<Candidate>,
    results: Vec<usize>,
    sel: usize,
    /// How many results are shown: `MAX_ROWS`, or fewer on a screen without room for them.
    max: usize,
}

impl Model {
    pub fn new(cands: Vec<Candidate>) -> Model {
        let mut m = Model {
            cands,
            results: Vec::new(),
            sel: 0,
            max: MAX_ROWS,
        };
        m.set_query("");
        m
    }

    /// Shows at most `max` results (never none, never more than `MAX_ROWS`).
    pub fn limit(&mut self, max: usize) {
        self.max = max.clamp(1, MAX_ROWS);
        self.results.truncate(self.max);
        self.sel = self.sel.min(self.results.len().saturating_sub(1));
    }

    pub fn set_query(&mut self, q: &str) {
        let q = q.trim();
        let results = if q.is_empty() {
            (0..self.cands.len().min(self.max)).collect()
        } else {
            rank(&self.cands, q, self.max)
                .iter()
                .filter_map(|(c, _)| self.cands.iter().position(|x| std::ptr::eq(x, *c)))
                .collect()
        };
        self.results = results;
        self.sel = 0;
    }

    pub fn results(&self) -> &[usize] {
        &self.results
    }

    pub fn selected(&self) -> usize {
        self.sel
    }

    pub fn move_sel(&mut self, delta: i32) {
        let max = self.results.len().saturating_sub(1) as i32;
        self.sel = (self.sel as i32 + delta).clamp(0, max) as usize;
    }

    pub fn pick(&self) -> Option<&str> {
        self.results.get(self.sel).map(|&i| self.cands[i].target.as_str())
    }
}

fn sc(px: i32, dpi: u32) -> i32 {
    px * dpi as i32 / 96
}

fn height_for(rows: usize, dpi: u32) -> i32 {
    sc(EDIT_AREA, dpi)
        + if rows > 0 {
            rows as i32 * sc(ROW_H, dpi) + sc(PAD, dpi) / 2
        } else {
            0
        }
}

/// How many result rows fit between the popup's top `y` and the work area's `bottom`.
fn rows_that_fit(y: i32, bottom: i32, dpi: u32) -> usize {
    ((bottom - y - sc(EDIT_AREA, dpi) - sc(PAD, dpi) / 2) / sc(ROW_H, dpi).max(1)).max(0) as usize
}

/// Result row under client-space `y`, if any.
fn row_at(y: i32, rows: usize, dpi: u32) -> Option<usize> {
    let rel = y - sc(EDIT_AREA, dpi);
    if rel < 0 {
        return None;
    }
    let i = (rel / sc(ROW_H, dpi)) as usize;
    (i < rows).then_some(i)
}

// ---- window ----

struct State {
    model: Model,
    edit: HWND,
    font: HFONT,
    colors: [u32; 5], // surface, text, secondary, selection, text on the selection
    contrast: bool,
    /// For the field's edge and the selection mark.
    theme: rexplorer_core::settings::Theme,
    brush: HBRUSH,
    id: usize,
    scale: crate::layout::DpiScale,
    /// The popup's width: `WIDTH` at `dpi`, or the work area's where that is narrower.
    width: i32,
    picked: Option<String>,
    tracking: bool,
    /// Where the pointer was at the last mouse move (at first, where it rested when the popup opened).
    pointer: POINT,
    closing: bool,
    acc: Option<access::Server>,
    /// The arrows put the reader's focus on a row; typing hands it back to the search box.
    on_row: bool,
    /// The candidate of the row last read out.
    heard: Option<usize>,
}

static REGISTER: Once = Once::new();

pub fn open(
    parent: HWND,
    id: usize,
    candidates: Vec<Candidate>,
    t: &Theme,
    font: HFONT,
) -> Result<HWND> {
    unsafe {
        let hinst: HINSTANCE = GetModuleHandleW(None)?.into();
        let class = w!("RexPalette");
        REGISTER.call_once(|| {
            let wc = WNDCLASSW {
                hInstance: hinst,
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                lpfnWndProc: Some(wndproc),
                lpszClassName: class,
                ..Default::default()
            };
            RegisterClassW(&wc);
        });
        // The popup is all text: its whole geometry follows the Windows text size.
        let scale = theme::window_scale(GetDpiForWindow(parent));
        let dpi = scale.text_dpi();
        let mut model = Model::new(candidates);
        let mut pr = RECT::default();
        GetWindowRect(parent, &mut pr)?;
        // Inside the work area of the parent's monitor: no wider than it, and only the rows it has room for.
        let work = crate::fit::work_area(&pr);
        let wd = sc(WIDTH, dpi).min(work.right - work.left);
        let x = (pr.left + (pr.right - pr.left - wd) / 2).clamp(work.left, work.right - wd);
        let y = (pr.top + sc(TOP_GAP, dpi))
            .clamp(work.top, (work.bottom - height_for(1, dpi)).max(work.top));
        model.limit(rows_that_fit(y, work.bottom, dpi));
        let ht = height_for(model.results().len(), dpi);
        let mut pointer = POINT::default();
        let _ = GetCursorPos(&mut pointer);
        // shortcut: if CreateWindowExW fails before WM_NCCREATE this Box leaks; negligible.
        let st = Box::into_raw(Box::new(State {
            model,
            edit: HWND::default(),
            font,
            colors: [
                t.surface,
                t.text,
                t.secondary_text,
                t.selection,
                theme::on_selection(t, t.text),
            ],
            contrast: t.contrast.is_some(),
            theme: t.clone(),
            brush: CreateSolidBrush(COLORREF(t.surface)),
            id,
            scale,
            width: wd,
            picked: None,
            tracking: false,
            pointer,
            closing: false,
            acc: None,
            on_row: false,
            heard: None,
        }));
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW | crate::rtl::layout(),
            class,
            PCWSTR::null(),
            WS_POPUP,
            x,
            y,
            wd,
            ht,
            Some(parent),
            None,
            Some(hinst),
            Some(st as *const c_void),
        )?;
        theme::round_corners(hwnd, theme::card_radius(scale.raw()));
        let _ = ShowWindow(hwnd, SW_SHOWNA);
        let _ = SetFocus(Some((*st).edit));
        // The top result, read as it is when typing changes it: NVDA no longer finds it through the list's accFocus.
        (*st).heard = (*st).model.results().get((*st).model.selected()).copied();
        if (*st).heard.is_some() {
            access::say(hwnd, Some((*st).model.selected()));
        }
        Ok(hwnd)
    }
}

/// Null unless `hwnd` is a live palette.
unsafe fn state_of(hwnd: HWND) -> *mut State {
    if !IsWindow(Some(hwnd)).as_bool()
        || GetWindowLongPtrW(hwnd, GWLP_WNDPROC) as usize != wndproc as *const () as usize
    {
        return std::ptr::null_mut();
    }
    GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut State
}

pub fn picked(hwnd: HWND) -> Option<String> {
    unsafe {
        let st = state_of(hwnd);
        if st.is_null() {
            None
        } else {
            (*st).picked.clone()
        }
    }
}

#[cfg(test)]
thread_local! {
    /// Set by a test that reads the open palette: the windows other tests activate at the same time would close it.
    static STAY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Whether losing the activation or the focus leaves the palette open: never outside tests.
fn stays() -> bool {
    #[cfg(test)]
    return STAY.with(|s| s.get());
    #[cfg(not(test))]
    false
}

pub fn close(hwnd: HWND) {
    unsafe {
        let st = state_of(hwnd);
        if !st.is_null() {
            (*st).closing = true;
            let _ = DestroyWindow(hwnd);
        }
    }
}

unsafe fn notify(hwnd: HWND, id: usize, code: u32) {
    let nm = NmPalette {
        hdr: NMHDR {
            hwndFrom: hwnd,
            idFrom: id,
            code,
        },
    };
    let parent = GetParent(hwnd).unwrap_or_default();
    access::send_own(
        parent,
        WM_NOTIFY,
        WPARAM(id),
        LPARAM(&nm as *const _ as isize),
    );
}

/// The parent may close us from inside the handler, so never touch `st` after notifying.
unsafe fn finish(hwnd: HWND, st: *mut State, code: u32) {
    if (*st).closing {
        return;
    }
    (*st).closing = true;
    let id = (*st).id;
    notify(hwnd, id, code);
    if IsWindow(Some(hwnd)).as_bool() {
        let _ = DestroyWindow(hwnd);
    }
}

unsafe fn confirm(hwnd: HWND, st: *mut State) {
    let Some(t) = (*st).model.pick().map(String::from) else {
        return;
    };
    if (*st).closing {
        return;
    }
    (*st).picked = Some(t);
    finish(hwnd, st, PN_PICK);
}

unsafe fn refresh(hwnd: HWND, st: *mut State) {
    let h = height_for((*st).model.results().len(), (*st).scale.text_dpi());
    let _ = SetWindowPos(
        hwnd,
        None,
        0,
        0,
        (*st).width,
        h,
        SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
    );
    theme::round_corners(hwnd, theme::card_radius((*st).scale.raw()));
    let _ = InvalidateRect(Some(hwnd), None, false);
}

unsafe fn on_create(hwnd: HWND, st: *mut State) -> bool {
    let dpi = (*st).scale.text_dpi();
    // In its field: 8 out, 12 in, the magnifier's 20 px slot and 8 before the text; one line high, centred.
    let [field, _] = field_parts((*st).width, dpi);
    let eh = (*st).theme.font_size * dpi as i32 / 72 * 4 / 3 + sc(4, dpi);
    let left = field.left + sc(12 + 20 + 8, dpi);
    let Ok(edit) = CreateWindowExW(
        crate::rtl::reading(),
        w!("EDIT"),
        PCWSTR::null(),
        WS_CHILD | WS_VISIBLE | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
        left,
        field.top + (field.bottom - field.top - eh) / 2,
        (field.right - sc(12, dpi) - left).max(0),
        eh,
        Some(hwnd),
        Some(HMENU(ID_EDIT as *mut c_void)),
        None,
        None,
    ) else {
        return false;
    };
    (*st).edit = edit;
    if !(*st).font.is_invalid() {
        SendMessageW(
            edit,
            WM_SETFONT,
            Some(WPARAM((*st).font.0 as usize)),
            Some(LPARAM(1)),
        );
    }
    let _ = SetWindowSubclass(edit, Some(edit_proc), 1, 0);
    crate::edit::attach(edit);
    let _ = access::set_name(edit, tr("pal.name")); // an unlabeled box otherwise
    true
}

unsafe fn on_change(hwnd: HWND, st: *mut State) {
    let n = GetWindowTextLengthW((*st).edit).max(0) as usize;
    let mut buf = vec![0u16; n + 1];
    let got = GetWindowTextW((*st).edit, &mut buf).max(0) as usize;
    (*st).model.set_query(&String::from_utf16_lossy(&buf[..got]));
    refresh(hwnd, st);
    access::event(EVENT_OBJECT_REORDER, hwnd, None);
    selection_changed(hwnd, st);
    // NVDA reads typed letters only in an edit box, so its focus goes back there before the new top result is read.
    if std::mem::take(&mut (*st).on_row) {
        access::event(EVENT_OBJECT_FOCUS, (*st).edit, None);
    }
    let top = (*st).model.results().get((*st).model.selected()).copied();
    if top.is_some() && top != (*st).heard {
        access::say(hwnd, Some((*st).model.selected()));
    }
    (*st).heard = top;
}

/// Tells screen readers which result row is current. Call after the model changed, with no borrow alive.
unsafe fn selection_changed(hwnd: HWND, st: *mut State) {
    if !(*st).model.results().is_empty() {
        access::event(EVENT_OBJECT_SELECTION, hwnd, Some((*st).model.selected()));
    }
}

/// The search field and its magnifier's slot, in client coordinates of a popup `cw` wide.
fn field_parts(cw: i32, dpi: u32) -> [RECT; 2] {
    let field = RECT {
        left: sc(8, dpi),
        top: sc(8, dpi),
        right: cw - sc(8, dpi),
        bottom: sc(8 + FIELD_H, dpi),
    };
    [
        field,
        RECT {
            left: field.left + sc(12, dpi),
            right: field.left + sc(32, dpi),
            ..field
        },
    ]
}

/// A row as painted, in client coordinates.
fn row_rect(i: usize, cw: i32, dpi: u32) -> RECT {
    let (row_h, m) = (sc(ROW_H, dpi), sc(PAD - 4, dpi));
    let top = sc(EDIT_AREA, dpi) + i as i32 * row_h;
    RECT {
        left: m,
        top,
        right: cw - m,
        bottom: top + row_h,
    }
}

/// Moves to result row `i` and confirms it (a click on the row, or its accessible default action).
unsafe fn pick_row(hwnd: HWND, st: *mut State, i: usize) {
    let delta = i as i32 - (*st).model.selected() as i32;
    (*st).model.move_sel(delta);
    confirm(hwnd, st);
}

unsafe fn acc_tree(hwnd: HWND, st: *mut State, t: &mut access::Tree) {
    let s = &*st;
    let mut rc = RECT::default();
    let _ = GetClientRect(hwnd, &mut rc);
    t.name = tr("pal.name").into();
    t.role = ROLE_SYSTEM_LIST;
    t.focusable = true;
    t.focus = (!s.model.results().is_empty()).then(|| s.model.selected());
    for (i, &ci) in s.model.results().iter().enumerate() {
        let c = &s.model.cands[ci];
        t.items.push(access::Item {
            name: c.text.clone(),
            description: detail(c).unwrap_or_default(),
            role: ROLE_SYSTEM_LISTITEM,
            state: STATE_SYSTEM_SELECTABLE
                | if i == s.model.selected() {
                    STATE_SYSTEM_SELECTED
                } else {
                    0
                },
            rect: row_rect(i, rc.right, s.scale.text_dpi()),
            action: tr("tb.action_open"),
            ..Default::default()
        });
    }
}

/// What a row shows after its name: where it leads, unless that is the name itself or a `::{GUID}` nobody reads.
/// Without the password: a folder inside an FTP place has it in its address, and the row is on screen and read out.
fn detail(c: &Candidate) -> Option<String> {
    (c.target != c.text && !c.target.starts_with("::")).then(|| crate::connect::redact(&c.target))
}

/// Result row under the mouse position packed in `lparam`.
unsafe fn row_under(st: *mut State, lparam: LPARAM) -> Option<usize> {
    let y = (lparam.0 >> 16) as i16 as i32;
    row_at(y, (*st).model.results().len(), (*st).scale.text_dpi())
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
    match msg {
        WM_CREATE => return LRESULT(if on_create(hwnd, st) { 0 } else { -1 }),
        WM_NCDESTROY => {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            let s = Box::from_raw(st);
            let _ = DeleteObject(s.brush.into());
        }
        WM_ERASEBKGND => return LRESULT(1),
        WM_PAINT => paint(hwnd, st),
        WM_GETOBJECT if access::is_client(lparam) => {
            return (*st).acc.get_or_insert_with(|| access::Server::new(hwnd)).answer(wparam);
        }
        access::WM_ACC_ITEMS if access::own_send(hwnd, msg, lparam) => {
            acc_tree(hwnd, st, &mut *(lparam.0 as *mut access::Tree));
            return LRESULT(1);
        }
        access::WM_ACC_INVOKE => {
            if wparam.0 < (*st).model.results().len() {
                pick_row(hwnd, st, wparam.0);
            }
            return LRESULT(0);
        }
        WM_CTLCOLOREDIT => {
            let hdc = HDC(wparam.0 as *mut c_void);
            SetTextColor(hdc, COLORREF((*st).colors[1]));
            SetBkColor(hdc, COLORREF((*st).colors[0]));
            return LRESULT((*st).brush.0 as isize);
        }
        WM_COMMAND if (wparam.0 >> 16) as u32 == EN_CHANGE => on_change(hwnd, st),
        WM_APP_KEY => {
            match VIRTUAL_KEY(wparam.0 as u16) {
                VK_UP | VK_DOWN => {
                    let was = (*st).model.selected();
                    (*st).model.move_sel(if wparam.0 as u16 == VK_UP.0 { -1 } else { 1 });
                    let _ = InvalidateRect(Some(hwnd), None, false);
                    // The row the arrows reached takes the focus a screen reader follows; typing stays in the search box.
                    if (*st).model.selected() != was {
                        access::event(EVENT_OBJECT_FOCUS, hwnd, Some((*st).model.selected()));
                        (*st).on_row = true;
                        (*st).heard = (*st).model.results().get((*st).model.selected()).copied();
                    }
                    selection_changed(hwnd, st);
                }
                VK_RETURN => confirm(hwnd, st),
                _ => finish(hwnd, st, PN_CLOSE),
            }
            return LRESULT(0);
        }
        WM_APP_BLUR => {
            let next = HWND(wparam.0 as *mut c_void);
            if next != hwnd && next != (*st).edit && !stays() {
                finish(hwnd, st, PN_CLOSE);
            }
        }
        WM_ACTIVATE if wparam.0 & 0xFFFF == 0 && !stays() => finish(hwnd, st, PN_CLOSE),
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_MOUSEMOVE => {
            if !(*st).tracking {
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                (*st).tracking = TrackMouseEvent(&mut tme).is_ok();
            }
            // Windows sends a move when the popup opens under a resting pointer: only a real move highlights a row,
            // or the arrows would start from wherever the pointer happened to be.
            let mut at = POINT::default();
            let moved =
                GetCursorPos(&mut at).is_ok() && std::mem::replace(&mut (*st).pointer, at) != at;
            if moved && let Some(row) = row_under(st, lparam) {
                let delta = row as i32 - (*st).model.selected() as i32;
                if delta != 0 {
                    (*st).model.move_sel(delta);
                    let _ = InvalidateRect(Some(hwnd), None, false);
                    selection_changed(hwnd, st);
                }
            }
        }
        WM_MOUSELEAVE => (*st).tracking = false,
        WM_LBUTTONDOWN => {
            if let Some(row) = row_under(st, lparam) {
                pick_row(hwnd, st, row);
            }
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe extern "system" fn edit_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    _ref: usize,
) -> LRESULT {
    let parent = GetParent(hwnd).unwrap_or_default();
    match msg {
        WM_KEYDOWN
            if matches!(
                VIRTUAL_KEY(wparam.0 as u16),
                VK_UP | VK_DOWN | VK_RETURN | VK_ESCAPE
            ) =>
        {
            SendMessageW(parent, WM_APP_KEY, Some(wparam), Some(LPARAM(0)));
            return LRESULT(0);
        }
        WM_CHAR if wparam.0 == 13 || wparam.0 == 27 => return LRESULT(0), // no beep
        WM_KILLFOCUS => {
            let r = DefSubclassProc(hwnd, msg, wparam, lparam);
            SendMessageW(parent, WM_APP_BLUR, Some(wparam), Some(LPARAM(0)));
            return r;
        }
        _ => {}
    }
    DefSubclassProc(hwnd, msg, wparam, lparam)
}

unsafe fn fill(hdc: HDC, rc: &RECT, color: u32) {
    let b = CreateSolidBrush(COLORREF(color));
    FillRect(hdc, rc, b);
    let _ = DeleteObject(b.into());
}

unsafe fn paint(hwnd: HWND, st: *mut State) {
    let mut ps = PAINTSTRUCT::default();
    let hdc = BeginPaint(hwnd, &mut ps);
    let mut rc = RECT::default();
    let _ = GetClientRect(hwnd, &mut rc);
    let (cw, ch) = (rc.right, rc.bottom);
    let mem = CreateCompatibleDC(Some(hdc));
    let bmp = CreateCompatibleBitmap(hdc, cw, ch);
    let old_bmp = SelectObject(mem, bmp.into());
    crate::rtl::match_dc(mem, hdc);
    let s = &*st;
    let [bg, text, secondary, sel, on_sel] = s.colors;
    let font = if s.font.is_invalid() {
        GetStockObject(DEFAULT_GUI_FONT)
    } else {
        s.font.into()
    };
    let old_font = SelectObject(mem, font);
    SetBkMode(mem, TRANSPARENT);

    fill(mem, &rc, bg);
    // The search field: a rounded edge at the corner radius, 2 px in the focus colour (typing is always here), the magnifier.
    let [field, lens] = field_parts(cw, s.scale.text_dpi());
    theme::outline_round(
        mem,
        &RECT {
            right: field.right - 1,
            bottom: field.bottom - 1,
            ..field
        },
        theme::focus_color(&s.theme, bg),
        theme::chrome_radius(s.scale.raw()),
        s.scale.geometry_round(2).max(1),
    );
    let glyphs = theme::icon_font(s.scale.raw(), theme::glyph_px_at(s.scale.text_percent()));
    SelectObject(mem, glyphs.into());
    SetTextColor(mem, COLORREF(secondary));
    if s.theme.contrast.is_some()
        || !crate::line_icons::draw(
            mem,
            0xE721,
            &lens,
            sc(theme::glyph_px(), s.scale.raw()),
            secondary,
        )
    {
        theme::draw_text(
            mem,
            "\u{E721}",
            &mut lens.clone(),
            DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_NOPREFIX,
        );
    }
    SelectObject(mem, font);
    let _ = DeleteObject(glyphs.into());
    // Rows keep their existing hit geometry; selected command uses one
    // flat highlight with the shared 2/1 DIP inset, never a side stripe.
    let pad = sc(TEXT_X, s.scale.text_dpi());
    for (i, &ci) in s.model.results().iter().enumerate() {
        let row = row_rect(i, cw, s.scale.text_dpi());
        let selected = i == s.model.selected();
        if selected {
            let highlight = crate::ui::row_highlight_rect(row, row, s.scale.raw(), false);
            theme::fill_round(mem, &highlight, sel, 0);
        }
        let c = &s.model.cands[ci];
        let flags = DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX;
        let usable = cw - 2 * pad;
        let target = detail(c);
        let mut measure = RECT {
            left: 0,
            right: usable,
            ..row
        };
        theme::draw_text(mem, &c.text, &mut measure, flags | DT_CALCRECT);
        // With a detail the name gets at most 55 %; the detail the rest after a 12 px gap, if 64 px are left.
        let name_w = (measure.right - measure.left).min(if target.is_some() {
            usable * 55 / 100
        } else {
            usable
        });
        let mut name = RECT {
            left: pad,
            right: pad + name_w,
            ..row
        };
        SetTextColor(mem, COLORREF(if selected { on_sel } else { text }));
        theme::draw_text(mem, &c.text, &mut name, flags | DT_END_ELLIPSIS);
        let left = pad + name_w + sc(12, s.scale.text_dpi());
        if let Some(target) = target.filter(|_| cw - pad - left >= sc(64, s.scale.text_dpi())) {
            let room = cw - pad - left;
            let fitted = crate::list::fit_path(&target, |t: &str| {
                let w: Vec<u16> = t.encode_utf16().collect();
                let mut size = windows::Win32::Foundation::SIZE::default();
                let _ = windows::Win32::Graphics::Gdi::GetTextExtentPoint32W(mem, &w, &mut size);
                size.cx <= room
            });
            let mut tr = RECT {
                left,
                right: cw - pad,
                ..row
            };
            SetTextColor(
                mem,
                COLORREF(if selected && s.contrast {
                    on_sel
                } else {
                    secondary
                }),
            );
            theme::draw_text(mem, &fitted, &mut tr, flags | DT_RIGHT);
        }
    }
    if s.contrast {
        // Popup and parent share a color: the popup needs an edge (one pixel in keeps right and bottom visible).
        theme::outline_round(
            mem,
            &RECT {
                right: cw - 1,
                bottom: ch - 1,
                ..rc
            },
            text,
            theme::card_radius(s.scale.raw()),
            1,
        );
    }
    let _ = BitBlt(hdc, 0, 0, cw, ch, Some(mem), 0, 0, SRCCOPY);
    SelectObject(mem, old_font);
    SelectObject(mem, old_bmp);
    let _ = DeleteObject(bmp.into());
    let _ = DeleteDC(mem);
    let _ = EndPaint(hwnd, &ps);
}

#[cfg(test)]
#[path = "palette_tests.rs"]
mod tests;

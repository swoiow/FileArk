//! "Tags and note...": one dialog for the selected items' tags (comma separated) and, for one item, its note. Made like
//! rename_dialog.rs: one surface card, rounded fields, pill buttons, laid out at the window's DPI grown by the text
//! size, kept inside the work area and scrolled there when it does not fit. It only works out the changes; tags.rs
//! applies them.
//!
//! Several items: the tags field starts with the tags they all have; a tag typed there is added to each, one taken out
//! is taken off each, and their other tags and their notes stay.

use std::ffi::c_void;
use std::sync::Once;

use rexplorer_core::i18n::{tr, trf};
use rexplorer_core::settings::Theme;
use rexplorer_core::tags::{self, Change, TagError};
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
use windows::Win32::UI::Input::KeyboardAndMouse::{
    EnableWindow,
    GetFocus,
    IsWindowEnabled,
    SetFocus,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR, w};

use crate::folder_options::Fonts;
use crate::theme;

const ID_TAGS: i32 = 401;
const ID_NOTE: i32 = 402;
const DM_GETDEFID: u32 = 0x0400; // WM_USER
const DC_HASDEFID: isize = 0x534B;
const STYLE: WINDOW_STYLE =
    WINDOW_STYLE(WS_POPUP.0 | WS_CAPTION.0 | WS_SYSMENU.0 | WS_THICKFRAME.0);

/// Client size, in 96-DPI pixels, the dialog asks for, and the height under which it scrolls.
const CLIENT: (i32, i32) = (520, 380);
const MIN_H: i32 = 320;

type Rc4 = (i32, i32, i32, i32); // x, y, w, h

/// One selected item as the dialog gets it: path, tags, note.
pub(crate) type Item = (String, Vec<String>, String);

struct Layout {
    tags_label: Rc4,
    tags: Rc4,
    hint: Rc4,
    note_label: Rc4,
    note: Rc4,
    status: Rc4,
    ok: Rc4,
    cancel: Rc4,
}

/// Where everything goes in a client area `cw` x `ch`: the note takes the height left.
fn layout(cw: i32, ch: i32, dpi: i32) -> Layout {
    let s = |v: i32| v * dpi / 96;
    let (pad, lw, row, gap, btn_w) = (s(16), s(96), s(32), s(8), s(96));
    let x0 = pad + lw;
    let wide = cw - pad - x0;
    let by = ch - pad - row;
    let status = (pad, by - gap - 2 * row, cw - 2 * pad, 2 * row);
    let note_y = pad + 2 * (row + gap);
    Layout {
        tags_label: (pad, pad, lw, row),
        tags: (x0, pad, wide, row),
        hint: (x0, pad + row + gap, wide, row),
        note_label: (pad, note_y, lw, row),
        note: (x0, note_y, wide, (status.1 - gap - note_y).max(s(64))),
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
    tags_label: HWND,
    tags: HWND,
    hint: HWND,
    note_label: HWND,
    note: HWND,
    status: HWND,
    ok: HWND,
    cancel: HWND,
    items: Vec<Item>,
    /// The tags every item has, as the field starts.
    common: Vec<String>,
    used: Vec<String>,
    read_only: bool,
    plan: Result<Vec<Change>, String>,
    result: Option<Vec<Change>>,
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
            lpszClassName: w!("RexTagsNote"),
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

fn same(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

/// The tags every item has, in the first item's order.
fn common_tags(items: &[Item]) -> Vec<String> {
    items
        .first()
        .map(|f| {
            f.1.iter()
                .filter(|t| items.iter().all(|i| i.1.iter().any(|o| same(o, t))))
                .cloned()
                .collect()
        })
        .unwrap_or_default()
}

/// The changes the fields make (only items whose tags or note change), or why there are none.
fn plan(
    items: &[Item],
    common: &[String],
    typed_tags: &str,
    typed_note: &str,
) -> Result<Vec<Change>, String> {
    let typed = tags::split_tags(typed_tags).map_err(|e| {
        tr(match e {
            TagError::TooLong => "dlg.tags.status.long",
            TagError::BadChar => "dlg.tags.status.char",
            TagError::TooMany => "dlg.tags.status.many_tags",
        })
        .to_string()
    })?;
    if let [(path, old_tags, old_note)] = items {
        let note = tags::clean_note(typed_note);
        let n = note.chars().count();
        if n > tags::MAX_NOTE_CHARS {
            return Err(trf("dlg.tags.status.note_long", &[("count", &n)]));
        }
        return Ok(if typed == *old_tags && note == *old_note {
            Vec::new()
        } else {
            vec![Change::Set {
                path: path.clone(),
                tags: typed,
                note,
            }]
        });
    }
    let added: Vec<&String> = typed.iter().filter(|t| !common.iter().any(|c| same(c, t))).collect();
    let removed: Vec<&String> =
        common.iter().filter(|c| !typed.iter().any(|t| same(c, t))).collect();
    let mut out = Vec::new();
    let mut over = 0;
    for (path, old, note) in items {
        let mut new: Vec<String> =
            old.iter().filter(|o| !removed.iter().any(|r| same(r, o))).cloned().collect();
        for a in &added {
            if !new.iter().any(|o| same(o, a)) {
                new.push(a.to_string());
            }
        }
        if new.len() > tags::MAX_TAGS {
            over += 1;
        } else if new != *old {
            out.push(Change::Set {
                path: path.clone(),
                tags: new,
                note: note.clone(),
            });
        }
    }
    if over > 0 {
        Err(trf("dlg.tags.status.too_many_on", &[("count", &over)]))
    } else {
        Ok(out)
    }
}

/// The line over the buttons: why Save is off, else what Save does.
fn status_line(items: &[Item], read_only: bool, plan: &Result<Vec<Change>, String>) -> String {
    if read_only {
        return tr("dlg.tags.status.newer").to_string();
    }
    match (plan, items) {
        (Err(why), _) => why.clone(),
        (Ok(_), [(path, ..)]) => trf(
            "dlg.tags.status.one",
            &[("name", &rexplorer_core::rename::split_path(path).0)],
        ),
        (Ok(_), _) => trf("dlg.tags.status.many", &[("count", &items.len())]),
    }
}

/// Works out the changes again from the fields: the line under them and Save follow.
unsafe fn refresh(st: &mut State) {
    st.plan = plan(&st.items, &st.common, &text_of(st.tags), &text_of(st.note));
    let _ = SetWindowTextW(
        st.status,
        &HSTRING::from(status_line(&st.items, st.read_only, &st.plan)),
    );
    let _ = EnableWindow(st.ok, !st.read_only && st.plan.is_ok());
    let _ = InvalidateRect(Some(st.ok), None, false);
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
    let name = |key: &'static str| tr(key).replace('&', "").trim_end_matches(':').to_string();
    // Each label just before its field: the label's `&` letter moves the focus to the field.
    st.tags_label = mk(
        w!("STATIC"),
        tr("dlg.tags.tags"),
        0x200, /* SS_CENTERIMAGE */
        -1,
    );
    st.tags = mk(
        w!("EDIT"),
        &st.common.join(", "),
        WS_TABSTOP.0 | ES_AUTOHSCROLL as u32,
        ID_TAGS,
    );
    crate::edit::attach(st.tags);
    let _ = rexplorer_core::access::set_name(st.tags, &name("dlg.tags.tags"));
    // Room for 16 tags of 32 characters and their commas, and a little more so the refusal shows.
    SendMessageW(
        st.tags,
        EM_LIMITTEXT,
        Some(WPARAM(tags::MAX_TAGS * (tags::MAX_TAG_CHARS + 2) + 16)),
        None,
    );
    let hint = if st.used.is_empty() {
        tr("dlg.tags.hint").to_string()
    } else {
        format!(
            "{} {}",
            tr("dlg.tags.hint"),
            trf("dlg.tags.used", &[("tags", &st.used.join(", "))])
        )
    };
    st.hint = mk(
        w!("STATIC"),
        &hint,
        0x200 | 0x4000, /* SS_ENDELLIPSIS */
        -1,
    );
    st.note_label = mk(w!("STATIC"), tr("dlg.tags.note"), 0, -1);
    let one = st.items.len() == 1;
    let note = if one {
        st.items[0].2.replace('\n', "\r\n")
    } else {
        String::new()
    };
    // Enter is a new line in the note (ES_WANTRETURN); Tab the next control and Ctrl+Tab a tab, as in any dialog.
    let style =
        WS_TABSTOP.0 | WS_VSCROLL.0 | (ES_MULTILINE | ES_AUTOVSCROLL | ES_WANTRETURN) as u32;
    st.note = mk(w!("EDIT"), &note, style, ID_NOTE);
    crate::edit::attach(st.note);
    let _ = rexplorer_core::access::set_name(st.note, &name("dlg.tags.note"));
    // The control counts a line break as two characters, the note as one: twice the limit, and the status says when over.
    SendMessageW(
        st.note,
        EM_LIMITTEXT,
        Some(WPARAM(2 * tags::MAX_NOTE_CHARS + 16)),
        None,
    );
    if !one {
        let _ = EnableWindow(st.note, false);
    }
    if st.read_only {
        for e in [st.tags, st.note] {
            SendMessageW(e, EM_SETREADONLY, Some(WPARAM(1)), None);
        }
    }
    st.status = mk(w!("STATIC"), "", 0, -1);
    // Pills drawn on WM_DRAWITEM; Enter in the tags field still means Save through DM_GETDEFID.
    st.ok = mk(
        w!("BUTTON"),
        tr("dlg.tags.ok"),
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

fn all(st: &State) -> [HWND; 8] {
    [
        st.tags_label,
        st.tags,
        st.hint,
        st.note_label,
        st.note,
        st.status,
        st.ok,
        st.cancel,
    ]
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
    for r in [
        &mut l.tags_label,
        &mut l.tags,
        &mut l.hint,
        &mut l.note_label,
        &mut l.note,
        &mut l.status,
        &mut l.ok,
        &mut l.cancel,
    ] {
        (r.0, r.1) = (r.0 - st.scroll.x, r.1 - st.scroll.y);
    }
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
    let (x, y, w, h) = l.tags;
    mv(st.tags, (x + inset, y + (h - eh) / 2, w - 2 * inset, eh));
    let (x, y, w, h) = l.note;
    mv(
        st.note,
        (x + inset, y + inset / 2, w - 2 * inset, h - inset),
    );
    for (h, r) in [
        (st.tags_label, l.tags_label),
        (st.hint, l.hint),
        (st.note_label, l.note_label),
        (st.status, l.status),
        (st.ok, l.ok),
        (st.cancel, l.cancel),
    ] {
        mv(h, r);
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
            let l = layout_of(hwnd, st);
            for (x, y, w, h) in [l.tags, l.note] {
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
        // A disabled or read-only Edit asks with WM_CTLCOLORSTATIC.
        WM_CTLCOLORSTATIC | WM_CTLCOLOREDIT => {
            let hdc = HDC(wparam.0 as *mut c_void);
            let from = HWND(lparam.0 as *mut c_void);
            let in_field = from == st.tags || from == st.note;
            let strong = in_field && IsWindowEnabled(from).as_bool() || from == st.status;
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
                    tr("dlg.tags.ok")
                } else {
                    tr("conn.cancel")
                },
                di,
            );
            LRESULT(1)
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
                    // Worked out again: a multiline Edit sends no EN_CHANGE for text set by WM_SETTEXT.
                    refresh(st);
                    match &st.plan {
                        // Enter reaches here while Save is off too.
                        Ok(changes) if !st.read_only => {
                            st.result = Some(changes.clone());
                            st.done = true;
                        }
                        _ => {
                            let _ = MessageBeep(MB_OK);
                        }
                    }
                }
                x if x == IDCANCEL.0 => st.done = true,
                ID_TAGS | ID_NOTE if code == EN_CHANGE => refresh(st),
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

/// Shows the dialog over `parent` for `items`, `used` the tags in use (most used first), `read_only` when the store
/// cannot be written: the changes on Save (none when nothing changed), None on Cancel.
pub(crate) fn run(
    parent: HWND,
    t: &Theme,
    items: Vec<Item>,
    used: Vec<String>,
    read_only: bool,
) -> Option<Vec<Change>> {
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
        let common = common_tags(&items);
        let mut st = Box::new(State {
            theme: t.clone(),
            fonts: Fonts {
                ui,
                glyphs: theme::icon_font(theme::text_dpi(frame_dpi), 16),
            },
            bg: CreateSolidBrush(COLORREF(t.surface)),
            field: CreateSolidBrush(COLORREF(t.background)),
            tags_label: HWND::default(),
            tags: HWND::default(),
            hint: HWND::default(),
            note_label: HWND::default(),
            note: HWND::default(),
            status: HWND::default(),
            ok: HWND::default(),
            cancel: HWND::default(),
            items,
            common,
            used: used.into_iter().take(12).collect(),
            read_only,
            plan: Ok(Vec::new()),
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
            w!("RexTagsNote"),
            &HSTRING::from(tr("dlg.tags.title")),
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
                create_children(hwnd, &mut st);
                // A contrast theme keeps the system's caption, frame and scroll bars.
                if t.contrast.is_none() {
                    theme::apply_control(hwnd, t); // its scroll bars, when it has them
                    theme::apply_control(st.note, t);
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
                refresh(&mut st);
                // The WM_SIZE of creation came before the controls: the scroll range and the first layout are set here.
                st.scroll.fit(hwnd, content(hwnd));
                place(hwnd, &st);
                let _ = EnableWindow(parent, false);
                let _ = ShowWindow(hwnd, SW_SHOW);
                let _ = SetFocus(Some(st.tags));
                // The caret at the end of the tags there are, so a new one is typed after them.
                SendMessageW(
                    st.tags,
                    EM_SETSEL,
                    Some(WPARAM(usize::MAX >> 1)),
                    Some(LPARAM(isize::MAX)),
                );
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

    fn item(path: &str, tags: &[&str], note: &str) -> Item {
        (
            path.to_string(),
            tags.iter().map(|t| t.to_string()).collect(),
            note.to_string(),
        )
    }

    fn sets(r: Result<Vec<Change>, String>) -> Vec<(String, Vec<String>, String)> {
        r.unwrap()
            .into_iter()
            .map(|c| match c {
                Change::Set { path, tags, note } => (path, tags, note),
                Change::Move { .. } => panic!("a move"),
            })
            .collect()
    }

    #[test]
    fn one_item_takes_the_tags_and_note_typed() {
        let one = [item("C:\\a.txt", &["old"], "n")];
        assert_eq!(
            sets(plan(
                &one,
                &common_tags(&one),
                " work, two words ",
                "line 1\r\nline 2"
            )),
            [(
                "C:\\a.txt".into(),
                vec!["work".into(), "two words".into()],
                "line 1\nline 2".into()
            )]
        );
        assert!(
            sets(plan(&one, &common_tags(&one), "old", "n")).is_empty(),
            "nothing changed"
        );
        assert!(plan(&one, &[], &"x".repeat(33), "").is_err());
        assert!(plan(&one, &[], "a", &"n".repeat(2001)).is_err());
        assert_eq!(
            sets(plan(&one, &[], "", "")),
            [("C:\\a.txt".into(), vec![], String::new())],
            "both emptied: forgotten"
        );
    }

    #[test]
    fn several_items_get_tags_added_and_removed_and_keep_their_notes() {
        let items =
            [item("C:\\a", &["Work", "a-only"], "note a"), item("C:\\b", &["work", "x"], "")];
        let common = common_tags(&items);
        assert_eq!(common, ["Work"]);
        // "Work" taken out, "new" typed: off both, on both; the rest and the notes stay.
        assert_eq!(
            sets(plan(&items, &common, "new", "ignored")),
            [
                (
                    "C:\\a".into(),
                    vec!["a-only".into(), "new".into()],
                    "note a".into()
                ),
                (
                    "C:\\b".into(),
                    vec!["x".into(), "new".into()],
                    String::new()
                )
            ]
        );
        assert!(
            sets(plan(&items, &common, "WORK", "")).is_empty(),
            "the same tags in another case change nothing"
        );
        let full: Vec<String> = (0..16).map(|i| format!("t{i}")).collect();
        let crowded = [
            item(
                "C:\\a",
                &full.iter().map(String::as_str).collect::<Vec<_>>(),
                "",
            ),
            item("C:\\b", &[], ""),
        ];
        assert!(
            plan(&crowded, &[], "one-more", "").unwrap_err().contains('1'),
            "an item that would pass 16 tags is counted"
        );
    }

    #[test]
    fn layout_keeps_the_rows_apart_at_any_scale() {
        for dpi in [96, 144, 216] {
            let l = layout(CLIENT.0 * dpi / 96, CLIENT.1 * dpi / 96, dpi);
            let bottom = |r: Rc4| r.1 + r.3;
            assert!(
                l.hint.1 >= bottom(l.tags)
                    && l.note.1 >= bottom(l.hint)
                    && l.status.1 >= bottom(l.note)
                    && l.ok.1 >= bottom(l.status),
                "{dpi}"
            );
            assert!(
                l.ok.0 + l.ok.2 <= l.cancel.0 && l.cancel.0 + l.cancel.2 <= CLIENT.0 * dpi / 96,
                "{dpi}"
            );
        }
        assert!(
            layout(CLIENT.0, 200, 96).note.3 >= 64,
            "too short a window keeps a few lines of the note (it scrolls then)"
        );
    }
}

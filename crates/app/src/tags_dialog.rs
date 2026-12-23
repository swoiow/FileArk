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
use rexplorer_core::tags::{self, Change, ColorLabel, TagError};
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
const ID_COLOR: i32 = 403;
const DM_GETDEFID: u32 = 0x0400; // WM_USER
const DC_HASDEFID: isize = 0x534B;
const STYLE: WINDOW_STYLE =
    WINDOW_STYLE(WS_POPUP.0 | WS_CAPTION.0 | WS_SYSMENU.0 | WS_THICKFRAME.0);

/// Client size, in 96-DPI pixels, the dialog asks for, and the height under which it scrolls.
const CLIENT: (i32, i32) = (520, 420);
const MIN_H: i32 = 360;

type Rc4 = (i32, i32, i32, i32); // x, y, w, h

/// One selected item as the dialog gets it: path, tags, note.
pub(crate) type Item = (String, Vec<String>, String);

struct Layout {
    tags_label: Rc4,
    tags: Rc4,
    hint: Rc4,
    color_label: Rc4,
    color: Rc4,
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
    let color_y = pad + 2 * (row + gap);
    let note_y = color_y + row + gap;
    Layout {
        tags_label: (pad, pad, lw, row),
        tags: (x0, pad, wide, row),
        hint: (x0, pad + row + gap, wide, row),
        color_label: (pad, color_y, lw, row),
        color: (x0, color_y, wide, row),
        note_label: (pad, note_y, lw, row),
        note: (x0, note_y, wide, (status.1 - gap - note_y).max(s(64))),
        status,
        ok: (cw - pad - 2 * btn_w - gap, by, btn_w, row),
        cancel: (cw - pad - btn_w, by, btn_w, row),
    }
}

struct State {
    scale: crate::layout::DpiScale,
    theme: Theme,
    fonts: Fonts,
    bg: HBRUSH,
    field: HBRUSH,
    tags_label: HWND,
    tags: HWND,
    hint: HWND,
    color_label: HWND,
    color: HWND,
    note_label: HWND,
    note: HWND,
    status: HWND,
    ok: HWND,
    cancel: HWND,
    items: Vec<Item>,
    colors: Vec<Option<ColorLabel>>,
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

const COLOR_CHOICES: [(ColorLabel, &str); 7] = [
    (ColorLabel::Red, "dlg.tags.color.red"),
    (ColorLabel::Orange, "dlg.tags.color.orange"),
    (ColorLabel::Yellow, "dlg.tags.color.yellow"),
    (ColorLabel::Green, "dlg.tags.color.green"),
    (ColorLabel::Blue, "dlg.tags.color.blue"),
    (ColorLabel::Purple, "dlg.tags.color.purple"),
    (ColorLabel::Gray, "dlg.tags.color.gray"),
];

/// Mixed selections retain their own labels until the user chooses one.
fn color_choice(colors: &[Option<ColorLabel>]) -> usize {
    match colors.first() {
        Some(first) if colors.iter().all(|c| c == first) => first
            .and_then(|c| COLOR_CHOICES.iter().position(|(label, _)| *label == c))
            .map_or(1, |i| i + 2),
        _ => 0,
    }
}

fn color_plan(items: &[Item], colors: &[Option<ColorLabel>], choice: usize) -> Vec<Change> {
    let color = match choice {
        0 => return Vec::new(),
        1 => None,
        n => {
            let Some((label, _)) = COLOR_CHOICES.get(n - 2) else {
                return Vec::new();
            };
            Some(*label)
        }
    };
    if choice == color_choice(colors) {
        return Vec::new(); // the user did not change this field
    }
    // An explicit new choice applies to the whole selection. Replay on
    // the latest disk store may have seen a different color since opening.
    items
        .iter()
        .map(|(path, ..)| Change::SetColor {
            path: path.clone(),
            color,
        })
        .collect()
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
    st.plan =
        plan(&st.items, &st.common, &text_of(st.tags), &text_of(st.note)).map(|mut changes| {
            let choice = SendMessageW(st.color, CB_GETCURSEL, None, None).0;
            if choice >= 0 {
                changes.extend(color_plan(&st.items, &st.colors, choice as usize));
            }
            changes
        });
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
    st.color_label = mk(w!("STATIC"), tr("dlg.tags.color"), 0x200, -1);
    st.color = mk(
        w!("COMBOBOX"),
        "",
        WS_TABSTOP.0 | WS_VSCROLL.0 | CBS_DROPDOWNLIST as u32,
        ID_COLOR,
    );
    let _ = rexplorer_core::access::set_name(st.color, &name("dlg.tags.color"));
    for label in [tr("dlg.tags.color.keep"), tr("dlg.tags.color.none")]
        .into_iter()
        .chain(COLOR_CHOICES.iter().map(|(_, key)| tr(key)))
    {
        let wide = HSTRING::from(label);
        SendMessageW(
            st.color,
            CB_ADDSTRING,
            None,
            Some(LPARAM(wide.as_ptr() as isize)),
        );
    }
    SendMessageW(
        st.color,
        CB_SETCURSEL,
        Some(WPARAM(color_choice(&st.colors))),
        None,
    );
    if st.read_only {
        let _ = EnableWindow(st.color, false);
    }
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

fn all(st: &State) -> [HWND; 10] {
    [
        st.tags_label,
        st.tags,
        st.hint,
        st.color_label,
        st.color,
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
        &mut l.color_label,
        &mut l.color,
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
    let (x, y, w, _) = l.color;
    mv(st.color, (x, y, w, 240 * dpi / 96)); // dropdown height, not its closed row
    let (x, y, w, h) = l.note;
    mv(
        st.note,
        (x + inset, y + inset / 2, w - 2 * inset, h - inset),
    );
    for (h, r) in [
        (st.tags_label, l.tags_label),
        (st.hint, l.hint),
        (st.color_label, l.color_label),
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
        WM_DPICHANGED | WM_SETTINGCHANGE => {
            let Some(scale) = theme::scale_event(&mut st.scale, hwnd, msg, wparam) else {
                return DefWindowProcW(hwnd, msg, wparam, lparam);
            };
            let frame_dpi = scale.raw();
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
                &theme::scale_rect(hwnd, msg, lparam),
            );
            theme::apply_scale_rect(hwnd, r);
            let _ = InvalidateRect(Some(hwnd), None, true);
            LRESULT(0)
        }
        WM_ERASEBKGND => {
            let dc = HDC(wparam.0 as *mut c_void);
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            FillRect(dc, &rc, st.bg);
            let radius = theme::chrome_radius(GetDpiForWindow(hwnd));
            let l = layout_of(hwnd, st);
            for (x, y, w, h) in [l.tags, l.note] {
                let field = RECT {
                    left: x,
                    top: y,
                    right: x + w,
                    bottom: y + h,
                };
                theme::fill_round(dc, &field, st.theme.surface, radius);
                theme::field_outline(
                    dc,
                    hwnd,
                    &field,
                    &st.theme,
                    st.theme.surface,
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
            SetBkColor(hdc, COLORREF(st.theme.surface));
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
                ID_COLOR if code == CBN_SELCHANGE => refresh(st),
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
    colors: Vec<Option<ColorLabel>>,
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
            scale: theme::window_scale(frame_dpi),
            theme: t.clone(),
            fonts: Fonts {
                ui,
                glyphs: theme::icon_font(theme::text_dpi(frame_dpi), 16),
            },
            bg: CreateSolidBrush(COLORREF(t.surface)),
            field: CreateSolidBrush(COLORREF(t.surface)),
            tags_label: HWND::default(),
            tags: HWND::default(),
            hint: HWND::default(),
            color_label: HWND::default(),
            color: HWND::default(),
            note_label: HWND::default(),
            note: HWND::default(),
            status: HWND::default(),
            ok: HWND::default(),
            cancel: HWND::default(),
            items,
            colors,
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
                    theme::apply_scroll_control(hwnd, t, t.background, false); // its scroll bars, when it has them
                    theme::apply_scroll_control(st.note, t, t.surface, false);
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
#[path = "tags_dialog_tests.rs"]
mod tests;

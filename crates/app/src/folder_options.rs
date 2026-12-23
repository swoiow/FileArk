//! Filebox Settings: one transactional profile draft, six semantic categories.
//! A native, resizable owned window; categories dock when measured text and form
//! minimums fit, otherwise a selector chooses the same form. The workspace stays
//! intact while this modal edit session is open.

use std::ffi::c_void;
use std::sync::Once;
use std::sync::atomic::Ordering;

use rexplorer_core::i18n::tr as loc;
use rexplorer_core::settings::{HOME_START, TerminalKind, Theme};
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
const ID_NO_THUMBS: i32 = 138;
const ID_FULL_PATH: i32 = 139;
const ID_TIPS: i32 = 140;
const ID_WIN_E_WINDOW: i32 = 141;
const ID_EXPAND: i32 = 142;
const ID_VERIFY: i32 = 143;
const ID_CLOUD: i32 = 144;
const ID_DIAG: i32 = 146;
const ID_DENSITY_COMPACT: i32 = 147;
const ID_DENSITY_BALANCED: i32 = 148;
const ID_DENSITY_GALLERY: i32 = 149;
const ID_DENSITY_ROOMY: i32 = 150;
const ID_FOLDER_TITLE: i32 = 151;

const ID_THEME: i32 = 152;
const ID_LANGUAGE: i32 = 153;
const ID_MENU_EDITOR: i32 = 154;
const ID_SHORTCUT_EDITOR: i32 = 155;
const ID_CONFIG: i32 = 156;
const ID_CATEGORY: i32 = 157;
const ID_FONT_EDITOR: i32 = 158;
const ID_DEFAULT_VIEW: i32 = 159;
const ID_CATEGORY_FIRST: i32 = 160; // + page, six pages
const ID_RADIUS_0: i32 = 170;
const ID_RADIUS_3: i32 = 171;
const ID_RADIUS_6: i32 = 172;
const ID_COLLAPSE_WINDOWS_MENU: i32 = 173;
const ID_TERMINAL: i32 = 174;
const ID_CONTEXT_VIEW: i32 = 175;
const ID_CONTEXT_SORT: i32 = 176;
const ID_HIDE_GALLERY_NAMES: i32 = 177;
const GENERAL: usize = 0;
const APPEARANCE: usize = 1;
const VIEWS: usize = 2;
const CONTEXT_MENU: usize = 3;
const SHORTCUTS: usize = 4;
const ADVANCED: usize = 5;
// The default is the profile/session fallback, never an explicit folder/type view.
const DEFAULT_VIEWS: [(views::View, &str); 9] = [
    (views::View::Details, "menu.view.details"),
    (views::View::List, "menu.view.list"),
    (views::View::Small, "menu.view.small"),
    (views::View::Medium, "menu.view.medium"),
    (views::View::Icons, "menu.view.large"),
    (views::View::ExtraLarge, "menu.view.extra_large"),
    (views::View::Thumbnails, "menu.view.thumbnails"),
    (views::View::Tiles, "menu.view.tiles"),
    (views::View::Content, "menu.view.content"),
];

const TERMINALS: [(TerminalKind, &str); 5] = [
    (TerminalKind::Auto, "fo.terminal_auto"),
    (TerminalKind::Bash, "fo.terminal_bash"),
    (TerminalKind::PowerShell, "fo.terminal_powershell"),
    (TerminalKind::Cmd, "fo.terminal_cmd"),
    (TerminalKind::WindowsTerminal, "fo.terminal_wt"),
];

const PAGES: [&str; 6] = [
    "fo.page_general",
    "fo.page_appearance",
    "fo.page_view",
    "fo.page_context_menu",
    "fo.page_shortcuts",
    "fo.advanced",
];
const CLIENT: (i32, i32) = (780, 640);
const STYLE: WINDOW_STYLE = WINDOW_STYLE(
    WS_POPUP.0
        | WS_CAPTION.0
        | WS_SYSMENU.0
        | WS_CLIPCHILDREN.0
        | WS_THICKFRAME.0
        | WS_MAXIMIZEBOX.0,
);
const ROW: i32 = 28;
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
}

struct Ctl {
    page: usize,
    kind: Kind,
    id: i32,
    text: &'static str,
    indent: i32,
}

const fn c(page: usize, kind: Kind, id: i32, text: &'static str, indent: i32) -> Ctl {
    Ctl {
        page,
        kind,
        id,
        text,
        indent,
    }
}

// All controls exist once and keep their draft when the category or responsive
// mode changes. Section Restore resets just that section's profile fields.
const CTLS: &[Ctl] = &[
    c(GENERAL, Kind::Hint, -1, "fo.settings_scope", 0),
    c(GENERAL, Kind::Header, -1, "fo.startup", 0),
    c(GENERAL, Kind::Label, -1, "fo.open_to", 0),
    c(GENERAL, Kind::Combo, ID_START, "", 0),
    c(GENERAL, Kind::Check, ID_RESTORE_TABS, "fo.restore_tabs", 0),
    c(GENERAL, Kind::Check, ID_WIN_E_WINDOW, "fo.win_e_window", 0),
    c(GENERAL, Kind::Header, -1, "fo.terminal_section", 0),
    c(GENERAL, Kind::Label, -1, "fo.terminal", 0),
    c(GENERAL, Kind::Combo, ID_TERMINAL, "", 0),
    c(GENERAL, Kind::Hint, -1, "fo.terminal_hint", 0),
    c(GENERAL, Kind::Header, -1, "fo.click_items", 0),
    c(GENERAL, Kind::Radio(1), ID_SINGLE, "fo.single_click", 0),
    c(
        GENERAL,
        Kind::Radio(2),
        ID_UL_ALWAYS,
        "fo.underline_always",
        24,
    ),
    c(
        GENERAL,
        Kind::Radio(2),
        ID_UL_HOVER,
        "fo.underline_hover",
        24,
    ),
    c(GENERAL, Kind::Radio(1), ID_DOUBLE, "fo.double_click", 0),
    c(GENERAL, Kind::Header, -1, "fo.privacy", 0),
    c(GENERAL, Kind::Check, ID_RECENT, "fo.show_recent", 0),
    c(GENERAL, Kind::Check, ID_FREQ, "fo.show_frequent", 0),
    c(GENERAL, Kind::Check, ID_CLOUD, "fo.show_cloud", 0),
    c(GENERAL, Kind::Label, -1, "fo.clear_recent", 0),
    c(GENERAL, Kind::Push, ID_CLEAR, "fo.clear", 0),
    c(GENERAL, Kind::Push, ID_RESTORE, "fo.restore_defaults", 0),
    c(APPEARANCE, Kind::Header, -1, "fo.page_appearance", 0),
    c(APPEARANCE, Kind::Label, -1, "fo.theme", 0),
    c(APPEARANCE, Kind::Combo, ID_THEME, "", 0),
    c(APPEARANCE, Kind::Hint, -1, "fo.theme_hint", 0),
    c(APPEARANCE, Kind::Label, -1, "fo.language", 0),
    c(APPEARANCE, Kind::Combo, ID_LANGUAGE, "", 0),
    c(APPEARANCE, Kind::Hint, -1, "fo.language_hint", 0),
    c(APPEARANCE, Kind::Header, -1, "fo.corner_radius", 0),
    c(
        APPEARANCE,
        Kind::Radio(5),
        ID_RADIUS_0,
        "fo.corner_radius_0",
        0,
    ),
    c(
        APPEARANCE,
        Kind::Radio(5),
        ID_RADIUS_3,
        "fo.corner_radius_3",
        0,
    ),
    c(
        APPEARANCE,
        Kind::Radio(5),
        ID_RADIUS_6,
        "fo.corner_radius_6",
        0,
    ),
    c(APPEARANCE, Kind::Hint, -1, "fo.edit_font_hint", 0),
    c(APPEARANCE, Kind::Push, ID_FONT_EDITOR, "fo.edit_font", 0),
    c(
        APPEARANCE,
        Kind::Push,
        ID_RESTORE + 1,
        "fo.restore_defaults",
        0,
    ),
    c(VIEWS, Kind::Label, -1, "fo.default_view", 0),
    c(VIEWS, Kind::Combo, ID_DEFAULT_VIEW, "", 0),
    c(VIEWS, Kind::Hint, -1, "fo.default_view_hint", 0),
    c(VIEWS, Kind::Header, -1, "fo.density", 0),
    c(
        VIEWS,
        Kind::Radio(3),
        ID_DENSITY_COMPACT,
        "fo.density_compact",
        0,
    ),
    c(
        VIEWS,
        Kind::Radio(3),
        ID_DENSITY_BALANCED,
        "fo.density_balanced",
        0,
    ),
    c(
        VIEWS,
        Kind::Radio(3),
        ID_DENSITY_GALLERY,
        "fo.density_gallery",
        0,
    ),
    c(
        VIEWS,
        Kind::Radio(3),
        ID_DENSITY_ROOMY,
        "fo.density_roomy",
        0,
    ),
    c(VIEWS, Kind::Header, -1, "fo.files_folders", 0),
    c(VIEWS, Kind::Label, -1, "fo.hidden", 0),
    c(VIEWS, Kind::Radio(4), ID_HIDDEN_SHOW, "fo.hidden_show", 0),
    c(VIEWS, Kind::Radio(4), ID_HIDDEN_HIDE, "fo.hidden_hide", 0),
    c(VIEWS, Kind::Check, ID_EXT, "fo.hide_ext", 0),
    c(VIEWS, Kind::Check, ID_PROTECTED, "fo.hide_protected", 0),
    c(VIEWS, Kind::Check, ID_STATUS, "fo.show_status", 0),
    c(
        VIEWS,
        Kind::Check,
        ID_FOLDER_TITLE,
        "fo.show_folder_title",
        0,
    ),
    c(VIEWS, Kind::Check, ID_PREVIEW, "fo.preview_handlers", 0),
    c(VIEWS, Kind::Check, ID_CHECKS, "fo.check_boxes", 0),
    c(VIEWS, Kind::Check, ID_NO_THUMBS, "fo.never_thumbs", 0),
    c(
        VIEWS,
        Kind::Check,
        ID_HIDE_GALLERY_NAMES,
        "fo.hide_gallery_names",
        0,
    ),
    c(VIEWS, Kind::Check, ID_FULL_PATH, "fo.full_path", 0),
    c(VIEWS, Kind::Check, ID_TIPS, "fo.item_tips", 0),
    c(VIEWS, Kind::Header, -1, "fo.nav_pane", 0),
    c(VIEWS, Kind::Check, ID_EXPAND, "fo.expand_to_folder", 0),
    c(VIEWS, Kind::Hint, -1, "fo.expand_system_hint", 0),
    c(VIEWS, Kind::Header, -1, "fo.folder_views", 0),
    c(VIEWS, Kind::Hint, -1, "fo.folder_views_hint", 0),
    c(VIEWS, Kind::Push, ID_APPLY_FOLDERS, "fo.apply_folders", 0),
    c(VIEWS, Kind::Push, ID_RESET_FOLDERS, "fo.reset_folders", 0),
    c(VIEWS, Kind::Push, ID_RESTORE + 2, "fo.restore_defaults", 0),
    c(CONTEXT_MENU, Kind::Header, -1, "fo.page_context_menu", 0),
    c(
        CONTEXT_MENU,
        Kind::Check,
        ID_COLLAPSE_WINDOWS_MENU,
        "fo.collapse_windows_menu",
        0,
    ),
    c(
        CONTEXT_MENU,
        Kind::Hint,
        -1,
        "fo.collapse_windows_menu_hint",
        0,
    ),
    c(
        CONTEXT_MENU,
        Kind::Check,
        ID_CONTEXT_VIEW,
        "fo.context_menu_view",
        0,
    ),
    c(
        CONTEXT_MENU,
        Kind::Check,
        ID_CONTEXT_SORT,
        "fo.context_menu_sort",
        0,
    ),
    c(CONTEXT_MENU, Kind::Hint, -1, "fo.editor_scope", 0),
    c(
        CONTEXT_MENU,
        Kind::Push,
        ID_MENU_EDITOR,
        "fo.edit_context_menu",
        0,
    ),
    c(
        CONTEXT_MENU,
        Kind::Push,
        ID_RESTORE + 3,
        "fo.restore_defaults",
        0,
    ),
    c(SHORTCUTS, Kind::Header, -1, "fo.page_shortcuts", 0),
    c(SHORTCUTS, Kind::Hint, -1, "fo.editor_scope", 0),
    c(
        SHORTCUTS,
        Kind::Push,
        ID_SHORTCUT_EDITOR,
        "fo.edit_shortcuts",
        0,
    ),
    c(ADVANCED, Kind::Header, -1, "fo.when_searching", 0),
    c(ADVANCED, Kind::Check, ID_SYSTEM, "fo.include_system", 0),
    c(ADVANCED, Kind::Check, ID_ARCHIVES, "fo.include_archives", 0),
    c(ADVANCED, Kind::Check, ID_CONTENTS, "fo.search_contents", 0),
    c(ADVANCED, Kind::Hint, -1, "fo.elevated_hint", 0),
    c(ADVANCED, Kind::Header, -1, "fo.timing", 0),
    c(ADVANCED, Kind::Label, -1, "fo.search_delay", 0),
    c(ADVANCED, Kind::Edit, ID_SEARCH_DELAY, "", 0),
    c(ADVANCED, Kind::Hint, -1, "fo.range_search", 0),
    c(ADVANCED, Kind::Label, -1, "fo.hover_delay", 0),
    c(ADVANCED, Kind::Edit, ID_HOVER_DELAY, "", 0),
    c(ADVANCED, Kind::Hint, -1, "fo.range_hover", 0),
    c(ADVANCED, Kind::Header, -1, "fo.advanced", 0),
    c(ADVANCED, Kind::Check, ID_UPDATES, "fo.check_updates", 0),
    c(ADVANCED, Kind::Check, ID_VERIFY, "fo.verify_copies", 0),
    c(ADVANCED, Kind::Check, ID_DIAG, "fo.diag_log", 0),
    c(ADVANCED, Kind::Push, ID_CONFIG, "fo.open_config", 0),
    c(
        ADVANCED,
        Kind::Push,
        ID_RESTORE + 5,
        "fo.restore_defaults",
        0,
    ),
];

fn at(id: i32) -> usize {
    CTLS.iter().position(|c| c.id == id).unwrap_or(0)
}

/// The DPI the dialog is laid out at: the window's, grown by the Windows text size (every control holds text).
fn dpi_of(h: HWND) -> i32 {
    theme::text_dpi(unsafe { GetDpiForWindow(h) }) as i32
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
    (theme::field_edge(t), t.surface)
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
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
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
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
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

struct State {
    scale: crate::layout::DpiScale,
    app: *mut App,
    /// Folder this modal was opened from; IPC may change the active source.
    folder_target: Option<String>,
    theme: Theme,
    fonts: Fonts,
    /// The dialog's own UI font (the same as `fonts.ui`), deleted when it closes or a DPI change replaces it.
    own_ui: HFONT,
    field: HBRUSH,
    hw: Vec<HWND>,
    on: Vec<bool>,
    categories: [HWND; PAGES.len()],
    selector: HWND,
    themes: Vec<String>,
    languages: Vec<String>,
    language: String,
    geometry: Geometry,
    /// The start entry Home and This PC leave out: the profile's own folder.
    start_other: Option<String>,
    page: usize,
    ok: HWND,
    cancel: HWND,
    apply: HWND,
    dirty: bool,
    ready: bool,
    laying_out: bool,
    done: bool,
    open_config: bool,
    /// Restore defaults was pressed on the View page: `expand_to_folder` follows Explorer's setting again.
    expand_restored: bool,
    /// Where the content is scrolled to: a work area smaller than the dialog shows part of it.
    scroll: crate::fit::Scroll,
}

#[derive(Default)]
struct Geometry {
    form: RECT,
    wide: bool,
    nav: RECT,
    category_h: i32,
    selector: RECT,
    buttons: [(i32, i32, i32, i32); 3],
    rows: Vec<RECT>,
    content: (i32, i32),
    fixed: i32,
}

fn dock_categories(width: i32, nav_min: i32, form_min: i32, gaps: i32) -> bool {
    width >= nav_min.saturating_add(form_min).saturating_add(gaps)
}

fn form_width(available: i32, minimum: i32, maximum: i32) -> i32 {
    available.clamp(minimum, maximum.max(minimum))
}

/// One form row's height from its wrapped label height: the row always
/// contains the whole label, wrapping instead of ellipsizing.
fn row_height(kind: Kind, dpi: i32, lines: i32, category_h: i32) -> i32 {
    let d = |n: i32| (n * dpi / 96).max(1);
    match kind {
        Kind::Header => d(ROW).max(lines + d(8)),
        Kind::Hint | Kind::Label => lines.max(d(20)) + d(6),
        Kind::Check | Kind::Radio(_) => d(ROW).max(lines + d(10)),
        Kind::Push => category_h.max(lines + d(14)),
        Kind::Combo | Kind::Edit => category_h,
    }
}

unsafe fn wrapped_height(dc: HDC, font: HFONT, label: &str, width: i32) -> i32 {
    let old = SelectObject(dc, font.into());
    let mut r = RECT {
        right: width.max(1),
        ..Default::default()
    };
    theme::draw_text(dc, label, &mut r, DT_CALCRECT | DT_WORDBREAK | DT_NOPREFIX);
    SelectObject(dc, old);
    r.bottom
}

unsafe fn geometry(hwnd: HWND, st: &State) -> Geometry {
    let mut client = RECT::default();
    let _ = GetClientRect(hwnd, &mut client);
    let dpi = dpi_of(hwnd);
    let display = GetDpiForWindow(hwnd).max(1) as i32;
    let d = |n: i32| (n * dpi / 96).max(1);
    let physical = |n: i32| ((n * display + 48) / 96).max(1);
    let dc = GetDC(Some(hwnd));
    let font = st.fonts.ui;
    let font_em = st.theme.font_size as f32 * 96.0 / 72.0 * theme::text_scale() as f32 / 100.0;
    let measured_line = (wrapped_height(dc, font, "Ag", 1000) * 96 + display - 1) / display;
    let tokens = crate::layout::spacing(
        client.right * 96 / display,
        font_em,
        measured_line,
        crate::layout::Density::Balanced,
    );
    let pad = physical(4 * tokens.unit);
    let gap = physical(2 * tokens.unit);
    let nav_min =
        PAGES.iter().map(|key| text_width(dc, font, loc(key))).max().unwrap_or(0) + 2 * pad;
    // The same font measures a readable form minimum instead of choosing a
    // threshold based on the monitor size or a fixed pixel resolution.
    let form_min = text_width(dc, font, "00000000000000000000000000000000") + 4 * pad;
    let form_max = (text_width(dc, font, &"0".repeat(72)) + 4 * pad).max(form_min);
    let category_h = physical(tokens.line + 4 * tokens.unit)
        .max(wrapped_height(dc, font, "Ag", nav_min) + physical(4 * tokens.unit));
    let wide = dock_categories(client.right, nav_min, form_min, 3 * pad)
        && client.bottom >= (PAGES.len() as i32 + 1) * category_h + 4 * pad;
    let nav = RECT {
        left: pad,
        right: pad + nav_min,
        top: pad,
        bottom: client.bottom - pad,
    };
    let selector = RECT {
        left: pad,
        right: (client.right - pad).max(pad + 1),
        top: pad,
        bottom: pad + category_h,
    };
    let top = if wide { pad } else { selector.bottom + gap };
    let left = if wide { nav.right + pad } else { pad };
    let right = (client.right - pad).max(left + 1);
    let mut widths = ["fo.ok", "fo.cancel", "fo.apply"].map(|k| {
        d(96)
            .max(text_width(dc, font, loc(k)) + d(24))
            .min((client.right - 2 * pad).max(1))
    });
    let mut buttons = [(0, 0, 0, 0); 3];
    let h = category_h;
    // In a short, narrow work area reserve at least one form row. Keep footer
    // controls reachable even if their translated text must be ellipsized.
    if client.bottom - top < 4 * h + 3 * pad + 2 * gap {
        let available = (client.right - 2 * pad - 2 * gap).max(3);
        if widths.iter().sum::<i32>() > available {
            widths = [available / 3, available / 3, available - 2 * (available / 3)];
        }
    }
    let (mut x, mut y) = (client.right - pad, client.bottom - pad - h);
    for i in (0..3).rev() {
        if i != 2 && x - widths[i] < pad {
            x = client.right - pad;
            y -= h + gap;
        }
        buttons[i] = (x - widths[i], y, widths[i], h);
        x -= widths[i] + gap;
    }
    let bottom = (y - pad).max(top + 1);
    let form = RECT {
        left,
        right,
        top,
        bottom,
    };
    let content_w = form_width(right - left, form_min, form_max);
    let mut rows = vec![RECT::default(); CTLS.len()];
    let mut cy = pad;
    for (i, ctl) in CTLS.iter().enumerate().filter(|(_, c)| c.page == st.page) {
        let cx = pad + if ctl.indent == 0 { 0 } else { d(ctl.indent) };
        let avail = (content_w - cx - pad).max(1);
        let label = loc(ctl.text);
        let text_space = (avail
            - if matches!(ctl.kind, Kind::Radio(_) | Kind::Check) {
                d(24)
            } else if ctl.kind == Kind::Push {
                2 * pad
            } else {
                0
            })
        .max(1);
        let lines = wrapped_height(dc, font, label, text_space);
        if ctl.kind == Kind::Header {
            cy += gap;
        }
        let height = row_height(ctl.kind, dpi, lines, category_h);
        let width = match ctl.kind {
            Kind::Push => avail.min(d(180).max(text_width(dc, font, label) + 2 * pad)),
            Kind::Edit => avail.min(d(160)),
            _ => avail,
        };
        rows[i] = RECT {
            left: cx,
            right: cx + width,
            top: cy,
            bottom: cy + height,
        };
        cy += height
            + if matches!(ctl.kind, Kind::Label) {
                0
            } else {
                d(4)
            };
    }
    ReleaseDC(Some(hwnd), dc);
    Geometry {
        form,
        wide,
        nav,
        category_h,
        selector,
        buttons,
        rows,
        content: (content_w + left + pad, cy + pad),
        fixed: client.bottom - bottom + top,
    }
}

unsafe fn fit_page(hwnd: HWND, st: &mut State) {
    if st.laying_out {
        return;
    }
    st.laying_out = true;
    for _ in 0..2 {
        st.geometry = geometry(hwnd, st);
        st.scroll.fit_page(hwnd, st.geometry.content, st.geometry.fixed);
    }
    // Win32 bars may shrink the client on the first fit. Recompute using
    // its actual size; never store a presentation mode as a preference.
    st.geometry = geometry(hwnd, st);
    st.laying_out = false;
}

unsafe fn place(hwnd: HWND, st: &State) {
    let dpi = dpi_of(hwnd);
    let g = &st.geometry;
    let origin = (g.form.left - st.scroll.x, g.form.top - st.scroll.y);
    let s = |v: i32| v * dpi / 96;
    let eh = st.theme.font_size * dpi / 72 * 4 / 3 + s(4);
    for (i, ctl) in CTLS.iter().enumerate().filter(|(_, c)| c.page == st.page) {
        let h = st.hw[i];
        if h.0.is_null() {
            continue;
        }
        let r = g.rows[i];
        let (x, y, w, hh) = (
            origin.0 + r.left,
            origin.1 + r.top,
            r.right - r.left,
            r.bottom - r.top,
        );
        if ctl.kind == Kind::Combo {
            SendMessageW(
                h,
                CB_SETITEMHEIGHT,
                Some(WPARAM(0)),
                Some(LPARAM(hh as isize)),
            );
            SendMessageW(
                h,
                CB_SETITEMHEIGHT,
                Some(WPARAM(usize::MAX)),
                Some(LPARAM((hh - s(5)).max(1) as isize)),
            );
        }
        let _ = match ctl.kind {
            Kind::Edit => MoveWindow(
                h,
                x + s(8),
                y + (hh - eh.min(hh)) / 2,
                (w - s(16)).max(1),
                eh.min(hh),
                false,
            ),
            Kind::Combo => MoveWindow(h, x, y, w, hh + DROP_ROWS * s(COMBO_ROW), false),
            _ => MoveWindow(h, x, y, w, hh, false),
        };
        let mut r = RECT::default();
        let _ = GetWindowRect(h, &mut r);
        let mut client_origin = POINT::default();
        let _ = ClientToScreen(hwnd, &mut client_origin);
        let r = crate::rtl::screen_to_local(r, client_origin, crate::rtl::mirrored(hwnd));
        let (x, y) = (r.left, r.top);
        let (width, height) = (r.right - r.left, r.bottom - r.top);
        let left = (g.form.left - x).clamp(0, width);
        let right = (g.form.right - x).clamp(left, width);
        let top = (g.form.top - y).clamp(0, height);
        let bottom = (g.form.bottom - y).clamp(top, height);
        let region = if left == 0 && top == 0 && right == width && bottom == height {
            None
        } else {
            Some(CreateRectRgn(left, top, right, bottom))
        };
        if SetWindowRgn(h, region, false) == 0
            && let Some(region) = region.filter(|r| !r.is_invalid())
        {
            let _ = DeleteObject(region.into());
        }
    }
    // Move focus to its equivalent navigation control when layout switches.
    let focused = GetFocus();
    let new_focus = if g.wide && focused == st.selector {
        Some(st.categories[st.page])
    } else if !g.wide && st.categories.contains(&focused) {
        Some(st.selector)
    } else {
        None
    };
    if let Some(h) = new_focus {
        let _ = ShowWindow(h, SW_SHOW);
        let _ = SetFocus(Some(h));
    }
    for (i, h) in st.categories.into_iter().enumerate() {
        let _ = MoveWindow(
            h,
            g.nav.left,
            g.nav.top + i as i32 * g.category_h,
            g.nav.right - g.nav.left,
            g.category_h,
            false,
        );
        let _ = ShowWindow(h, if g.wide { SW_SHOW } else { SW_HIDE });
        let _ = InvalidateRect(Some(h), None, false);
    }
    let r = g.selector;
    let _ = MoveWindow(
        st.selector,
        r.left,
        r.top,
        r.right - r.left,
        r.bottom - r.top + PAGES.len() as i32 * g.category_h,
        false,
    );
    let _ = ShowWindow(st.selector, if g.wide { SW_HIDE } else { SW_SHOW });
    for (h, (x, y, w, height)) in [st.ok, st.cancel, st.apply].into_iter().zip(g.buttons) {
        let _ = MoveWindow(h, x, y, w, height, false);
    }
    // Child rectangles and regions now agree. Repaint exposed parent pixels
    // and every visible child together instead of synchronously drawing each
    // overlapping old/new button rectangle during a resize.
    let _ = RedrawWindow(
        Some(hwnd),
        None,
        None,
        RDW_INVALIDATE | RDW_ALLCHILDREN | RDW_ERASE,
    );
}

unsafe fn create_children(hwnd: HWND, st: &mut State) {
    let hinst = GetModuleHandleW(None).map(Into::into).unwrap_or_default();
    let dark = st.theme.dark;
    let mk = |class: PCWSTR, text: &str, style: u32, id: i32, param: *const c_void| {
        let h = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class,
            &HSTRING::from(text),
            WS_CHILD | WS_CLIPSIBLINGS | WINDOW_STYLE(style),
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
    for (i, key) in PAGES.iter().enumerate() {
        st.categories[i] = mk(
            w!("BUTTON"),
            loc(key),
            tab | BS_OWNERDRAW as u32,
            ID_CATEGORY_FIRST + i as i32,
            std::ptr::null(),
        );
        let _ = SetWindowSubclass(st.categories[i], Some(owner_button_subclass), 0xF019, 0);
    }
    st.selector = mk(
        w!("COMBOBOX"),
        "",
        tab | WS_VSCROLL.0 | (CBS_DROPDOWNLIST | CBS_HASSTRINGS) as u32,
        ID_CATEGORY,
        std::ptr::null(),
    );
    for key in PAGES {
        SendMessageW(
            st.selector,
            CB_ADDSTRING,
            None,
            Some(LPARAM(HSTRING::from(loc(key)).as_ptr() as isize)),
        );
    }
    let _ = rexplorer_core::access::set_name(st.selector, loc("fo.category"));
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
            _ => HWND::default(),
        };
        if ctl.kind == Kind::Push {
            let _ = SetWindowSubclass(st.hw[i], Some(owner_button_subclass), 0xF019, 0);
        }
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
        let _ = SetWindowSubclass(h, Some(owner_button_subclass), 0xF019, 0);
        let _ = ShowWindow(h, SW_SHOW);
    }
    // The views of a folder type come from the folder the dialog was opened on: Home, a search or an archive has none.
    let _ = EnableWindow(
        st.hw[at(ID_APPLY_FOLDERS)],
        !crate::column_browser::requested(st.app) && nav::view_kind(st.app).is_some(),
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
    let old_focus = GetFocus();
    let old_control = st.hw.contains(&old_focus) && !old_focus.0.is_null();
    st.page = page.min(PAGES.len() - 1);
    SendMessageW(st.selector, CB_SETCURSEL, Some(WPARAM(st.page)), None);
    // Keep the category action's focus if navigation triggered it.
    for (i, ctl) in CTLS.iter().enumerate() {
        if !st.hw[i].0.is_null() {
            let _ = ShowWindow(
                st.hw[i],
                if ctl.page == st.page {
                    SW_SHOW
                } else {
                    SW_HIDE
                },
            );
        }
    }
    let parent = GetParent(st.ok).unwrap_or_default();
    st.scroll.x = 0;
    st.scroll.y = 0;
    fit_page(parent, st);
    place(parent, st);
    if old_control && !IsWindowVisible(old_focus).as_bool() {
        let _ = SetFocus(Some(if st.geometry.wide {
            st.categories[st.page]
        } else {
            st.selector
        }));
    }
    let _ = InvalidateRect(Some(parent), None, true);
}

unsafe fn get_on(st: &State, id: i32) -> bool {
    st.on[at(id)]
}

unsafe fn set_on(st: &mut State, id: i32, on: bool) {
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
    if want(GENERAL) {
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
        let combo = st.hw[at(ID_TERMINAL)];
        SendMessageW(combo, CB_RESETCONTENT, None, None);
        for (_, label) in TERMINALS {
            SendMessageW(
                combo,
                CB_ADDSTRING,
                None,
                Some(LPARAM(HSTRING::from(loc(label)).as_ptr() as isize)),
            );
        }
        let selected = TERMINALS.iter().position(|(kind, _)| *kind == p.terminal).unwrap_or(0);
        SendMessageW(combo, CB_SETCURSEL, Some(WPARAM(selected)), None);
    }
    if want(APPEARANCE) {
        let theme = if page.is_some() {
            Profile::default_profile().theme
        } else {
            p.theme.clone()
        };
        let language = if page.is_some() {
            "system"
        } else {
            st.language.as_str()
        };
        for (id, values, selected) in
            [(ID_THEME, &st.themes, theme.as_str()), (ID_LANGUAGE, &st.languages, language)]
        {
            let combo = st.hw[at(id)];
            SendMessageW(combo, CB_RESETCONTENT, None, None);
            for value in values {
                let label = if value == "system" {
                    loc("fo.follow_system")
                } else {
                    value.as_str()
                };
                SendMessageW(
                    combo,
                    CB_ADDSTRING,
                    None,
                    Some(LPARAM(HSTRING::from(label).as_ptr() as isize)),
                );
            }
            let index = values.iter().position(|v| v == selected).unwrap_or(0);
            SendMessageW(combo, CB_SETCURSEL, Some(WPARAM(index)), None);
        }
    }
    if want(VIEWS) {
        let combo = st.hw[at(ID_DEFAULT_VIEW)];
        SendMessageW(combo, CB_RESETCONTENT, None, None);
        for (_, label) in DEFAULT_VIEWS {
            SendMessageW(
                combo,
                CB_ADDSTRING,
                None,
                Some(LPARAM(HSTRING::from(loc(label)).as_ptr() as isize)),
            );
        }
        let view = views::View::parse(&p.view);
        let selected = DEFAULT_VIEWS.iter().position(|(v, _)| *v == view).unwrap_or(0);
        SendMessageW(combo, CB_SETCURSEL, Some(WPARAM(selected)), None);
    }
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
        (ID_COLLAPSE_WINDOWS_MENU, p.collapse_windows_menu),
        (ID_CONTEXT_VIEW, p.context_menu_view),
        (ID_CONTEXT_SORT, p.context_menu_sort),
        (ID_UPDATES, p.check_updates),
        (ID_HIDDEN_SHOW, p.show_hidden),
        (ID_HIDDEN_HIDE, !p.show_hidden),
        (ID_EXT, !p.show_extensions),
        (ID_STATUS, p.show_status),
        (ID_FOLDER_TITLE, p.show_folder_title),
        (ID_PREVIEW, p.preview_handlers),
        (ID_CHECKS, p.item_checkboxes),
        (ID_PROTECTED, !p.show_protected),
        (ID_NO_THUMBS, p.never_thumbnails),
        (ID_HIDE_GALLERY_NAMES, p.hide_gallery_names),
        (ID_FULL_PATH, p.full_path_title),
        (ID_TIPS, p.item_tips),
        (ID_VERIFY, p.verify_copies),
        (ID_EXPAND, expand_to_folder(p)),
        (ID_DIAG, p.diag_log),
        (
            ID_DENSITY_COMPACT,
            crate::layout::Density::resolve(&p.density, p.compact_view)
                == crate::layout::Density::Compact,
        ),
        (
            ID_DENSITY_BALANCED,
            crate::layout::Density::resolve(&p.density, p.compact_view)
                == crate::layout::Density::Balanced,
        ),
        (
            ID_DENSITY_GALLERY,
            crate::layout::Density::resolve(&p.density, p.compact_view)
                == crate::layout::Density::Gallery,
        ),
        (
            ID_DENSITY_ROOMY,
            crate::layout::Density::resolve(&p.density, p.compact_view)
                == crate::layout::Density::Roomy,
        ),
        (
            ID_RADIUS_0,
            rexplorer_core::settings::valid_corner_radius(p.corner_radius) == 0,
        ),
        (
            ID_RADIUS_3,
            rexplorer_core::settings::valid_corner_radius(p.corner_radius) == 3,
        ),
        (
            ID_RADIUS_6,
            rexplorer_core::settings::valid_corner_radius(p.corner_radius) == 6,
        ),
        (ID_SYSTEM, p.search_system),
        (ID_ARCHIVES, p.search_archives),
        (ID_CONTENTS, p.search_contents),
    ] {
        if want(CTLS[at(id)].page) {
            set_on(st, id, on);
        }
    }
    if want(ADVANCED) {
        for (id, ms) in [(ID_SEARCH_DELAY, p.search_delay_ms), (ID_HOVER_DELAY, p.hover_preview_ms)]
        {
            let _ = SetWindowTextW(st.hw[at(id)], &HSTRING::from(ms.to_string()));
        }
    }
}

unsafe fn choice(st: &State, id: i32, values: &[String], old: &str) -> String {
    let index = SendMessageW(st.hw[at(id)], CB_GETCURSEL, None, None).0;
    values.get(index as usize).cloned().unwrap_or_else(|| old.to_string())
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
        theme: choice(st, ID_THEME, &st.themes, &base.theme),
        view: {
            let sel = SendMessageW(st.hw[at(ID_DEFAULT_VIEW)], CB_GETCURSEL, None, None).0;
            DEFAULT_VIEWS
                .get(sel as usize)
                .map_or_else(|| base.view.clone(), |(view, _)| view.name().to_string())
        },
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
        collapse_windows_menu: get_on(st, ID_COLLAPSE_WINDOWS_MENU),
        context_menu_view: get_on(st, ID_CONTEXT_VIEW),
        context_menu_sort: get_on(st, ID_CONTEXT_SORT),
        terminal: {
            let sel = SendMessageW(st.hw[at(ID_TERMINAL)], CB_GETCURSEL, None, None).0;
            TERMINALS.get(sel as usize).map_or(base.terminal, |(kind, _)| *kind)
        },
        check_updates: get_on(st, ID_UPDATES),
        show_hidden: get_on(st, ID_HIDDEN_SHOW),
        show_extensions: !get_on(st, ID_EXT),
        show_status: get_on(st, ID_STATUS),
        show_folder_title: get_on(st, ID_FOLDER_TITLE),
        preview_handlers: get_on(st, ID_PREVIEW),
        item_checkboxes: get_on(st, ID_CHECKS),
        show_protected: !get_on(st, ID_PROTECTED),
        never_thumbnails: get_on(st, ID_NO_THUMBS),
        hide_gallery_names: get_on(st, ID_HIDE_GALLERY_NAMES),
        compact_view: get_on(st, ID_DENSITY_COMPACT),
        density: if get_on(st, ID_DENSITY_GALLERY) {
            "gallery".to_string()
        } else if get_on(st, ID_DENSITY_ROOMY) {
            "roomy".to_string()
        } else if get_on(st, ID_DENSITY_COMPACT) {
            "compact".to_string()
        } else {
            "balanced".to_string()
        },
        corner_radius: if get_on(st, ID_RADIUS_0) {
            0
        } else if get_on(st, ID_RADIUS_6) {
            6
        } else {
            3
        },
        diag_log: get_on(st, ID_DIAG),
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
        sync_actions(st);
    }
}

unsafe fn sync_actions(st: &State) {
    for id in [
        ID_FONT_EDITOR,
        ID_MENU_EDITOR,
        ID_SHORTCUT_EDITOR,
        ID_CONFIG,
        ID_CLEAR,
        ID_RESET_FOLDERS,
        ID_APPLY_FOLDERS,
    ] {
        let available = id != ID_APPLY_FOLDERS || st.folder_target.is_some();
        let _ = EnableWindow(st.hw[at(id)], !st.dirty && available);
    }
}

unsafe fn apply(st: &mut State, hwnd: HWND) {
    let new = profile_of(st, &(*st.app).profile);
    let language = choice(st, ID_LANGUAGE, &st.languages, &st.language);
    let changed = (language != st.language).then_some(language.as_str());
    if !apply_profile_with_language(st.app, new, hwnd, changed) {
        return;
    }
    st.language = language;
    st.dirty = false;
    let _ = EnableWindow(st.apply, false);
    let _ = InvalidateRect(Some(st.apply), None, false);
    sync_actions(st);
}

/// Native buttons own input/accessibility; the Settings painter owns their entire face.
const BUTTON_HOT: PCWSTR = w!("RexSettingsButtonHot");

unsafe extern "system" fn owner_button_subclass(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    id: usize,
    _data: usize,
) -> LRESULT {
    match msg {
        // WM_DRAWITEM fills the complete button; do not permit a separate
        // native erase to cover part of that face on focus or size changes.
        WM_ERASEBKGND => return LRESULT(1),
        WM_MOUSEMOVE => {
            if GetPropW(hwnd, BUTTON_HOT).0.is_null() {
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                if TrackMouseEvent(&mut tme).is_ok() {
                    let _ = SetPropW(
                        hwnd,
                        BUTTON_HOT,
                        Some(windows::Win32::Foundation::HANDLE(
                            std::ptr::dangling_mut::<c_void>(),
                        )),
                    );
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            }
        }
        windows::Win32::UI::Controls::WM_MOUSELEAVE | WM_SHOWWINDOW | WM_ENABLE
            if msg == windows::Win32::UI::Controls::WM_MOUSELEAVE || wparam.0 == 0 =>
        {
            let _ = RemovePropW(hwnd, BUTTON_HOT);
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
        WM_NCDESTROY => {
            let _ = RemovePropW(hwnd, BUTTON_HOT);
            let _ = windows::Win32::UI::Shell::RemoveWindowSubclass(
                hwnd,
                Some(owner_button_subclass),
                id,
            );
        }
        _ => {}
    }
    DefSubclassProc(hwnd, msg, wparam, lparam)
}

unsafe fn push_text(dc: HDC, font: HFONT, color: u32, label: &str, mut r: RECT, dpi: i32) {
    let padding = (8 * dpi / 96).max(1);
    r.left += padding;
    r.right = (r.right - padding).max(r.left + 1);
    let height = wrapped_height(dc, font, label, r.right - r.left);
    if height <= r.bottom - r.top {
        r.top += (r.bottom - r.top - height) / 2;
        text(dc, font, color, label, &mut r, DT_CENTER | DT_WORDBREAK);
    } else {
        text(
            dc,
            font,
            color,
            label,
            &mut r,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
        );
    }
}

unsafe fn draw_push(st: &State, di: &DRAWITEMSTRUCT) {
    let t = &st.theme;
    let id = di.CtlID as i32;
    let dpi = dpi_of(di.hwndItem);
    if (ID_CATEGORY_FIRST..ID_CATEGORY_FIRST + PAGES.len() as i32).contains(&id) {
        let current = id == ID_CATEGORY_FIRST + st.page as i32;
        let t = &st.theme;
        let dc = di.hDC;
        let r = di.rcItem;
        solid(dc, &r, t.background);
        let display_dpi = GetDpiForWindow(di.hwndItem);
        let mut inner = crate::ui::row_highlight_rect(r, r, display_dpi, false);
        let hot = !GetPropW(di.hwndItem, BUTTON_HOT).0.is_null();
        let fill = theme::row_fill(t, t.background, current, hot, None);
        theme::paint_row_fill(dc, &inner, t, t.background, fill, current, hot, display_dpi);
        let focused = di.itemState.0 & ODS_FOCUS.0 != 0 && di.itemState.0 & 0x0200 == 0;
        if t.contrast.is_some() && focused {
            let _ = DrawFocusRect(dc, &inner);
        } else if crate::presentation::state::ring_visible(
            focused,
            current,
            true,
            t.contrast.is_some(),
        ) {
            theme::focus_ring(dc, &inner, t, fill, 0, display_dpi);
        }
        inner.left += 12 * dpi / 96;
        text(
            dc,
            st.fonts.ui,
            if current {
                theme::on_selection(t, t.text)
            } else {
                t.text
            },
            loc(PAGES[(id - ID_CATEGORY_FIRST) as usize]),
            &mut inner,
            DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
        return;
    }
    let primary = id == IDOK.0;
    let disabled = di.itemState.0 & ODS_DISABLED.0 != 0;
    let outside = button_outside(t, id);
    let hot = !disabled && !GetPropW(di.hwndItem, BUTTON_HOT).0.is_null();
    let pressed = !disabled && di.itemState.0 & ODS_SELECTED.0 != 0;
    // The keyboard focus shows once the keyboard is in use (ODS_NOFOCUSRECT clear).
    let focus =
        di.itemState.0 & ODS_FOCUS.0 != 0 && di.itemState.0 & 0x0200 /* ODS_NOFOCUSRECT */ == 0;
    let display_dpi = GetDpiForWindow(di.hwndItem);
    let radius = theme::pill_radius(display_dpi);
    let (border, fill) = if primary && !disabled {
        let a = theme::primary_fill(t, hot, pressed);
        (a, a)
    } else {
        (
            if disabled {
                theme::disabled_ink(t)
            } else {
                theme::field_edge(t)
            },
            if pressed {
                theme::pressed_on(t, outside)
            } else if hot {
                theme::hover_on(t, outside)
            } else {
                outside
            },
        )
    };
    let dc = di.hDC;
    solid(dc, &di.rcItem, outside);
    let mut buf = vec![0u16; GetWindowTextLengthW(di.hwndItem).max(0) as usize + 1];
    let n = GetWindowTextW(di.hwndItem, &mut buf) as usize;
    let label = String::from_utf16_lossy(&buf[..n]);
    let r = di.rcItem;
    // One pixel in: the outline includes its right and bottom edge.
    let inner = RECT {
        right: r.right - 1,
        bottom: r.bottom - 1,
        ..r
    };
    if let Some(c) = theme::contrast_button(dc, &inner, t, pressed, focus, disabled, radius) {
        if hot && !pressed {
            theme::hot_outline(dc, &inner, t, radius, display_dpi);
        }
        push_text(dc, st.fonts.ui, c, &label, r, dpi);
        return;
    }
    field(dc, &di.rcItem, border, fill, radius);
    if focus && primary && !disabled {
        let k = (2 * display_dpi as i32 / 96).max(1);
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
        theme::focus_ring(dc, &inner, t, fill, radius, display_dpi);
    }
    let color = if primary && !disabled {
        theme::on_accent(t)
    } else if disabled {
        theme::disabled_ink(t)
    } else {
        t.text
    };
    push_text(dc, st.fonts.ui, color, &label, r, dpi);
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

fn button_outside(t: &Theme, id: i32) -> u32 {
    if CTLS.iter().any(|c| c.id == id && c.id >= 0) {
        t.surface
    } else {
        t.background
    }
}

/// Limit all owner-draw operations to the supplied item's logical rectangle,
/// retain the system's existing clip (including clipped scrolling controls)
/// and never return a changed font, brush, text mode or clipping region.
unsafe fn with_item_clip(dc: HDC, r: RECT, draw: impl FnOnce()) -> bool {
    if r.right <= r.left || r.bottom <= r.top {
        return true;
    }
    let saved = SaveDC(dc);
    if saved == 0 {
        return false;
    }
    let clip = IntersectClipRect(dc, r.left, r.top, r.right, r.bottom);
    if matches!(clip, SIMPLEREGION | COMPLEXREGION) {
        draw();
    }
    let _ = RestoreDC(dc, saved);
    matches!(clip, NULLREGION | SIMPLEREGION | COMPLEXREGION)
}

unsafe fn draw_item(st: &State, di: &DRAWITEMSTRUCT) -> bool {
    if di.CtlType != ODT_COMBOBOX && di.CtlType != windows::Win32::UI::Controls::ODT_BUTTON {
        return false;
    }
    with_item_clip(di.hDC, di.rcItem, || {
        if di.CtlType == ODT_COMBOBOX {
            draw_combo(st, di);
        } else {
            draw_push(st, di);
        }
    })
}

/// Paints the check box or radio button of control `i` whole, in place of the system's drawing.
unsafe fn draw_check(st: &State, i: usize, cd: &NMCUSTOMDRAW) {
    let h = cd.hdr.hwndFrom;
    solid(cd.hdc, &cd.rc, st.theme.surface);
    let mut buf = vec![0u16; GetWindowTextLengthW(h).max(0) as usize + 1];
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

unsafe fn paint_background(hwnd: HWND, dc: HDC, st: &State) {
    let t = &st.theme;
    let mut client = RECT::default();
    let _ = GetClientRect(hwnd, &mut client);
    solid(dc, &client, t.background);
    solid(dc, &st.geometry.form, t.surface);
    let page = st.geometry.form;
    let saved = SaveDC(dc);
    if saved == 0 {
        return;
    }
    let _ = IntersectClipRect(dc, page.left, page.top, page.right, page.bottom);
    for (i, ctl) in CTLS.iter().enumerate().filter(|(_, c)| c.page == st.page) {
        let mut r = st.geometry.rows[i];
        r.left += page.left - st.scroll.x;
        r.right += page.left - st.scroll.x;
        r.top += page.top - st.scroll.y;
        r.bottom += page.top - st.scroll.y;
        match ctl.kind {
            Kind::Header | Kind::Label | Kind::Hint => {
                let ink = if ctl.kind == Kind::Hint {
                    t.secondary_text
                } else {
                    t.text
                };
                text(
                    dc,
                    st.fonts.ui,
                    ink,
                    loc(ctl.text),
                    &mut r,
                    DT_WORDBREAK | DT_NOPREFIX,
                );
            }
            Kind::Edit => {
                let (border, fill) = field_colors(t);
                field(
                    dc,
                    &r,
                    border,
                    fill,
                    theme::chrome_radius(GetDpiForWindow(hwnd)),
                );
            }
            _ => {}
        }
    }
    let _ = RestoreDC(dc, saved);
}

/// Remakes the dialog's two fonts for `dpi` at the current text scale and hands the UI font to every control;
/// the old pair is deleted after the swap. Shared by DPI and text-size changes.
unsafe fn rebuild_fonts(st: &mut State, dpi: u32) {
    let (ui, glyphs) = (
        theme::ui_font(&st.theme, dpi),
        theme::icon_font(theme::text_dpi(dpi), 16),
    );
    for &h in st
        .hw
        .iter()
        .chain(st.categories.iter())
        .chain([&st.selector, &st.ok, &st.cancel, &st.apply])
        .filter(|h| !h.0.is_null())
    {
        SendMessageW(h, WM_SETFONT, Some(WPARAM(ui.0 as usize)), Some(LPARAM(1)));
    }
    for old in [st.own_ui, st.fonts.glyphs].into_iter().filter(|f| !f.is_invalid()) {
        let _ = DeleteObject(old.into());
    }
    (st.own_ui, st.fonts) = (ui, Fonts { ui, glyphs });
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
        WM_GETMINMAXINFO => {
            let m = &mut *(lparam.0 as *mut MINMAXINFO);
            let dpi = GetDpiForWindow(hwnd).max(1) as i32;
            let mut wr = RECT::default();
            let _ = GetWindowRect(hwnd, &mut wr);
            let work = crate::fit::work_area(&wr);
            m.ptMinTrackSize.x = (360 * dpi / 96).min((work.right - work.left).max(1));
            m.ptMinTrackSize.y = (320 * dpi / 96).min((work.bottom - work.top).max(1));
            LRESULT(0)
        }
        WM_SIZE => {
            if !st.ok.0.is_null() && !st.laying_out {
                fit_page(hwnd, st);
                place(hwnd, st);
                let _ = InvalidateRect(Some(hwnd), None, true);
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
        WM_DPICHANGED | WM_SETTINGCHANGE => {
            let Some(scale) = theme::scale_event(&mut st.scale, hwnd, msg, wparam) else {
                return DefWindowProcW(hwnd, msg, wparam, lparam);
            };
            rebuild_fonts(st, scale.raw());
            if msg == WM_DPICHANGED {
                let suggested = theme::scale_rect(hwnd, msg, lparam);
                let r = crate::fit::inside(suggested, crate::fit::work_area(&suggested));
                theme::apply_scale_rect(hwnd, r);
            } else {
                SendMessageW(hwnd, WM_SIZE, None, None);
            }
            let _ = InvalidateRect(Some(hwnd), None, true);
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(hwnd, &mut ps);
            paint_background(hwnd, dc, st);
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_PRINTCLIENT => {
            paint_background(hwnd, HDC(wparam.0 as *mut c_void), st);
            LRESULT(0)
        }
        WM_CTLCOLORBTN => {
            let dc = HDC(wparam.0 as *mut c_void);
            let id = GetDlgCtrlID(HWND(lparam.0 as *mut c_void));
            let outside = button_outside(&st.theme, id);
            SetTextColor(dc, COLORREF(st.theme.text));
            SetBkColor(dc, COLORREF(outside));
            SetDCBrushColor(dc, COLORREF(outside));
            LRESULT(GetStockObject(DC_BRUSH).0 as isize)
        }
        WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX | WM_CTLCOLORSTATIC => {
            let hdc = HDC(wparam.0 as *mut c_void);
            SetTextColor(hdc, COLORREF(st.theme.text));
            SetBkColor(hdc, COLORREF(st.theme.surface));
            LRESULT(st.field.0 as isize)
        }
        WM_DRAWITEM => {
            if lparam.0 != 0 && draw_item(st, &*(lparam.0 as *const DRAWITEMSTRUCT)) {
                LRESULT(1)
            } else {
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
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
                        apply(st, hwnd);
                    }
                    st.done = !st.dirty;
                }
                x if x == IDCANCEL.0 => st.done = true,
                ID_APPLY => apply(st, hwnd),
                ID_CATEGORY if code == 1 => {
                    let page = SendMessageW(st.selector, CB_GETCURSEL, None, None).0;
                    if page >= 0 { show_page(st, page as usize); }
                }
                x if (ID_CATEGORY_FIRST..ID_CATEGORY_FIRST + PAGES.len() as i32).contains(&x) => {
                    show_page(st, (x - ID_CATEGORY_FIRST) as usize);
                }
                ID_FONT_EDITOR if !st.dirty => {
                    if crate::settings_font::edit(hwnd, st.app) { st.done = true; }
                }
                ID_MENU_EDITOR if !st.dirty => crate::context_menu::edit_settings(hwnd, &st.theme),
                ID_SHORTCUT_EDITOR if !st.dirty => crate::settings_shortcuts::edit(hwnd, &st.theme),
                ID_CONFIG if !st.dirty => {
                    st.open_config = true;
                    st.done = true;
                }
                ID_CLEAR if !st.dirty => {
                    (*st.app).recent.clear();
                    (*st.app).recent.save();
                    (*st.app).searches.clear();
                    (*st.app).searches.save();
                    home::clear_hidden();
                    let history_cleared = crate::visits::clear();
                    // The rows Delete took off Home come back now.
                    if nav::listing(st.app).is_some_and(nav::is_home) {
                        nav::refresh(st.app);
                    }
                    if !history_cleared {
                        message(hwnd, loc("fo.visits_clear_failed"));
                        return LRESULT(0);
                    }
                    // A disabled window cannot keep the focus: hand it on first or the dialog loses its keyboard.
                    // WM_NEXTDLGCTL would do nothing: this is a plain window, not DefDlgProc's.
                    if let Ok(next) = GetNextDlgTabItem(hwnd, Some(st.hw[i]), false) {
                        let _ = SetFocus(Some(next));
                    }
                    let _ = EnableWindow(st.hw[i], false);
                    let _ = InvalidateRect(Some(st.hw[i]), None, false);
                }
                ID_APPLY_FOLDERS | ID_RESET_FOLDERS if !st.dirty => {
                    // Read at the press: the box's message loop comes back into this procedure (`st` is not touched
                    // after it), and the active folder may change while it is open.
                    let (app, apply) = (st.app, id == ID_APPLY_FOLDERS);
                    let target = st.folder_target.clone();
                    let view = if apply {
                        folder_view(app).filter(|(key, ..)| target.as_ref() == Some(key))
                    } else { None };
                    if apply && view.is_none() {
                        message(hwnd, loc("fo.folder_target_changed"));
                        return LRESULT(0);
                    }
                    let q = HSTRING::from(if apply { loc("dlg.folders_apply") } else { loc("dlg.folders_reset") });
                    if MessageBoxW(Some(hwnd), &q, rexplorer_core::PRODUCT_NAME_W, crate::rtl::message_box() | MB_YESNO | MB_ICONQUESTION) == IDYES {
                        match view {
                            Some((key, kind, fv)) => {
                                if folder_view(app).is_some_and(|(active, ..)| active == key) {
                                    apply_to_folders(app, kind, fv);
                                } else {
                                    message(hwnd, loc("fo.folder_target_changed"));
                                }
                            }
                            None => reset_folders(app),
                        }
                    }
                }
                x if (ID_RESTORE..ID_RESTORE + PAGES.len() as i32).contains(&x) => {
                    let page = (x - ID_RESTORE) as usize;
                    load(st, &Profile::default_profile(), Some(page));
                    st.expand_restored |= page == VIEWS;
                    sync_enabled(st);
                    mark_dirty(st);
                    let _ = InvalidateRect(Some(hwnd), None, true);
                }
                ID_START | ID_THEME | ID_LANGUAGE | ID_DEFAULT_VIEW | ID_TERMINAL if code == 1 /* CBN_SELCHANGE */ => mark_dirty(st),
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
    if st.categories.contains(&focus) && matches!(vk, VK_UP | VK_DOWN) {
        let next = if vk == VK_UP {
            (st.page + n - 1) % n
        } else {
            (st.page + 1) % n
        };
        show_page(st, next);
        let _ = SetFocus(Some(st.categories[next]));
        return true;
    }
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
unsafe fn dialog(app: *mut App, page: usize) {
    register();
    let (parent, t, p) = ((*app).hwnd, (*app).theme.clone(), (*app).profile.clone());
    let dpi = dpi_of(parent);
    // Its own font: the main window replaces (and deletes) its font on a text size change while this is open.
    let ui = theme::ui_font(&t, GetDpiForWindow(parent));
    let glyphs = theme::icon_font(dpi as u32, 16);
    let saved = Settings::load();
    let mut themes = vec!["system".to_string()];
    for t in &saved.themes {
        if !themes.contains(&t.name) {
            themes.push(t.name.clone());
        }
    }
    if !themes.contains(&p.theme) {
        themes.push(p.theme.clone());
    }
    let mut languages = vec!["system".to_string()];
    for code in rexplorer_core::i18n::available(&settings::dir()) {
        if !languages.contains(&code) {
            languages.push(code);
        }
    }
    if !languages.contains(&saved.language) {
        languages.push(saved.language.clone());
    }
    let start_other = (!p.start.eq_ignore_ascii_case(HOME_START)
        && !p.start.eq_ignore_ascii_case(THIS_PC))
    .then(|| p.start.clone());
    let folder_target = folder_view(app).map(|(key, ..)| key);
    let mut st = Box::new(State {
        scale: theme::window_scale(GetDpiForWindow(parent)),
        app,
        folder_target,
        theme: t.clone(),
        fonts: Fonts { ui, glyphs },
        own_ui: ui,
        field: CreateSolidBrush(COLORREF(t.surface)),
        hw: vec![HWND::default(); CTLS.len()],
        on: vec![false; CTLS.len()],
        categories: [HWND::default(); PAGES.len()],
        selector: HWND::default(),
        themes,
        languages,
        language: saved.language,
        geometry: Geometry::default(),
        start_other,
        page,
        ok: HWND::default(),
        cancel: HWND::default(),
        apply: HWND::default(),
        dirty: false,
        ready: false,
        laying_out: false,
        done: false,
        open_config: false,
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
        &HSTRING::from(loc("fo.settings_title")),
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
            theme::apply_scroll_control(hwnd, &t, t.background, false); // its scroll bars, when it has them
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
        show_page(&mut st, page);
        sync_actions(&st);
        st.ready = true;
        let _ = EnableWindow(parent, false);
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetFocus(Some(if st.geometry.wide {
            st.categories[st.page]
        } else {
            st.selector
        }));
        let mut msg = MSG::default();
        while !st.done {
            let result = GetMessageW(&mut msg, None, 0, 0).0;
            if result <= 0 {
                if result == 0 {
                    PostQuitMessage(msg.wParam.0 as i32);
                }
                break;
            }
            if !pre_translate(hwnd, &mut st, &msg) && !IsDialogMessageW(hwnd, &msg).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            // Tab can move the focus to a control scrolled out of view.
            let form = st.geometry.form;
            let mut client = RECT::default();
            let _ = GetClientRect(hwnd, &mut client);
            if msg.message == WM_KEYDOWN
                && st.hw.contains(&GetFocus())
                && st.scroll.reveal_page(hwnd, GetFocus(), form.top, client.bottom - form.bottom)
            {
                place(hwnd, &st);
                let _ = InvalidateRect(Some(hwnd), None, true);
            }
        }
        let _ = EnableWindow(parent, true); // before destroy, so activation returns to the parent
        let _ = DestroyWindow(hwnd);
    }
    let _ = DeleteObject(st.field.into());
    for f in [st.fonts.glyphs, st.own_ui].into_iter().filter(|f| !f.is_invalid()) {
        let _ = DeleteObject(f.into());
    }
    if st.open_config {
        nav::new_tab(
            app,
            nav::Target::Name(settings::dir().display().to_string()),
            true,
            None,
        );
    }
}

/// The statics the rest of the app reads for the profile's keys (startup and after the dialog).
pub(crate) fn sync(p: &Profile) {
    crate::visits::configure(&p.name);
    source::SHOW_EXT.store(p.show_extensions, Ordering::Relaxed);
    home::SHOW_RECENT.store(p.show_recent, Ordering::Relaxed);
    home::SHOW_FREQUENT.store(p.show_frequent, Ordering::Relaxed);
    home::SHOW_CLOUD.store(p.show_cloud_files, Ordering::Relaxed);
    preview_pane::HANDLERS.store(p.preview_handlers, Ordering::Relaxed);
    views::set_profile_density(crate::layout::Density::resolve(&p.density, p.compact_view));
    theme::set_corner_radius(p.corner_radius);
    rexplorer_core::diag::set_enabled(p.diag_log);
}

/// Makes `new` the profile: saves the keys that changed to settings.ini and applies them live.
unsafe fn apply_profile(app: *mut App, new: Profile, owner: HWND) -> bool {
    apply_profile_with_language(app, new, owner, None)
}

unsafe fn apply_profile_with_language(
    app: *mut App,
    new: Profile,
    owner: HWND,
    language: Option<&str>,
) -> bool {
    let old = (*app).profile.clone();
    let changed = new.changed_keys(&old);
    let section = format!("profile {}", new.name);
    // An empty value for a sparse key (expand_to_folder, corner_radius) unsets it: the key is
    // deleted from settings.ini, not written empty.
    let mut edits: Vec<_> = changed
        .iter()
        .map(|(key, value)| {
            let value = if value.is_empty()
                && matches!(key.as_str(), "expand_to_folder" | "corner_radius")
            {
                None
            } else {
                Some(value.as_str())
            };
            (section.as_str(), key.as_str(), value)
        })
        .collect();
    if let Some(language) = language {
        edits.push(("general", "language", Some(language)));
    }
    if !edits.is_empty()
        && let Err(e) = settings::edit_keys(&settings::dir(), &edits)
    {
        message(
            owner,
            &rexplorer_core::i18n::trf("err.profile_save", &[("error", &e)]),
        );
        return false;
    }
    (*app).profile = new.clone();
    sync(&new);
    if old.theme != new.theme {
        ui::refresh_theme(app);
    }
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
    if old.compact_view != new.compact_view || old.density != new.density {
        views::refresh_row_density(app);
        let _ = InvalidateRect(Some((*app).sidebar), None, false);
    }
    if old.never_thumbnails != new.never_thumbnails {
        views::forget_all(app);
    }
    let _ = InvalidateRect(Some((*app).list), None, true);
    if old.hide_gallery_names != new.hide_gallery_names
        && let Some(d) = (*app).dual.as_ref()
    {
        let _ = InvalidateRect(Some(d.list), None, true);
    }
    ui::layout(app);
    if old.corner_radius != new.corner_radius {
        // Every card, field, pill and tab repaints at the new radius: the whole main window
        // with its children and frame (card corners live in the frame), and the dialog itself.
        // `layout` above already re-clipped the embedded Explorer card to the new radius.
        for hwnd in [(*app).hwnd, owner] {
            let _ = RedrawWindow(
                Some(hwnd),
                None,
                None,
                RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN | RDW_FRAME,
            );
        }
    }
    panes::schedule_preview(app);
    nav::refresh(app);
    true
}

/// A View menu pick: `change` edits a copy of the profile, which is then saved and applied as the dialog's OK does.
pub(crate) unsafe fn flip(app: *mut App, change: impl FnOnce(&mut Profile)) {
    let mut p = (*app).profile.clone();
    change(&mut p);
    let _ = apply_profile(app, p, (*app).hwnd);
}

/// The active folder's type and its view, sort, grouping and columns: what "Apply to Folders" makes the default of
/// that type. None where the button does not apply (`nav::view_kind`).
unsafe fn folder_view(app: *mut App) -> Option<(String, nav::FolderKind, session::FolderView)> {
    if crate::column_browser::requested(app)
        || crate::compare_view::showing(app)
        || nav::cur(app).loading.is_some()
    {
        return None;
    }
    let (Some(kind), Some(Source::Shell(l))) = (nav::view_kind(app), nav::source(app)) else {
        return None;
    };
    let fallback = views::View::parse(&(*app).profile.view);
    let density = l.presentation.density().unwrap_or_else(|| {
        crate::layout::Density::resolve(&(*app).profile.density, (*app).profile.compact_view)
    });
    let compare = crate::own_cols::Own::Compare.index();
    Some((
        l.folder.parsing_name.clone(),
        kind,
        session::FolderView {
            view: l.presentation.view().unwrap_or(fallback).name().to_string(),
            sort: (l.sort_col, l.sort_desc),
            group: l.group,
            cols: l.layout.iter().copied().filter(|c| c.0 != compare).collect(),
            density: density.name().to_string(),
        },
    ))
}

/// Apply changes only the shared scope; explicit local overrides remain.
unsafe fn apply_to_folders(app: *mut App, kind: nav::FolderKind, fv: session::FolderView) {
    let mut candidate = (*app).session.clone();
    candidate.remember(kind.key(), fv);
    if !session::save_folders(&mut candidate) {
        message((*app).hwnd, loc("fo.folders_save_failed"));
        return;
    }
    (*app).session.adopt_folders(candidate);
    nav::refresh(app);
}

/// "Reset Folders": every remembered folder view and both defaults are forgotten; the active folder opens by the built-in
/// rules again.
unsafe fn reset_folders(app: *mut App) {
    let mut candidate = (*app).session.clone();
    candidate.reset_folders();
    if !session::save_folders(&mut candidate) {
        message((*app).hwnd, loc("fo.folders_save_failed"));
        return;
    }
    (*app).session.adopt_folders(candidate);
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
    let _ = apply_profile(app, p, (*app).hwnd);
}

/// CMD_SETTINGS opens the General section of the Filebox settings window.
pub(crate) unsafe fn run(app: *mut App) {
    dialog(app, GENERAL);
}

/// CMD_VIEW_SETTINGS (the view toolbar): the same dialog on its View page,
/// where density and the folder-view rules live. One settings
/// surface; the toolbar entry only chooses the page.
pub(crate) unsafe fn run_view(app: *mut App) {
    dialog(app, VIEWS);
}

#[cfg(test)]
#[path = "folder_options_tests.rs"]
mod tests;

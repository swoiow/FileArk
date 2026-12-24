//! Window chrome: child controls, theme and fonts, layout, the address Edit, popup menus, palette and status.
//!
//! Top to bottom: the tab strip; the header bar (Back / Forward segment, Up, Refresh, the path bar, the
//! search field, Terminal, Connect); the command bar (commands.rs); the sidebar (or tree) beside the list
//! (or Home page) and preview cards; the status bar. The frame, header, sidebar and status bar share `theme.background`; cards and fields are
//! `theme.surface`.

use fm_core::i18n::{tr, trf, trn};
use windows::Win32::Foundation::COLORREF;
use windows::Win32::Graphics::Gdi::{
    BeginPaint,
    COLOR_MENUTEXT,
    CreateCompatibleDC,
    DEFAULT_GUI_FONT,
    DT_CENTER,
    DT_NOCLIP,
    DT_NOPREFIX,
    DT_SINGLELINE,
    DT_VCENTER,
    DeleteDC,
    DrawTextW,
    EndPaint,
    FillRect,
    GdiFlush,
    GetMonitorInfoW,
    GetStockObject,
    GetSysColor,
    HBITMAP,
    MONITOR_DEFAULTTONEAREST,
    MONITORINFO,
    MonitorFromWindow,
    PAINTSTRUCT,
    SelectObject,
    SetBkMode,
    SetTextColor,
    TRANSPARENT,
};
use windows::Win32::Storage::FileSystem::GetDriveTypeW;
use windows::Win32::System::Threading::{
    GetCurrentThread,
    SetThreadPriority,
    THREAD_MODE_BACKGROUND_BEGIN,
};
use windows::Win32::System::WindowsProgramming::{DRIVE_FIXED, DRIVE_REMOTE};

use super::*;
use crate::nav::{Target, cur, go, listing, source};

/// A tooltip: the translated name, then the untranslated key hint in parentheses (the accessible name splits there).
pub(crate) fn tip(key: &'static str, hint: &str) -> String {
    format!("{} ({hint})", tr(key))
}

/// A menu entry's text: the translated name, a tab, then the untranslated key hint.
pub(crate) fn hinted(key: &'static str, hint: &str) -> String {
    format!("{}\t{hint}", tr(key))
}

pub(crate) const THIS_PC: &str = "::{20D04FE0-3AEA-1069-A2D8-08002B30309D}";

/// Cloud-sync roots for the sidebar, the palette and the More menu, probed once by the sidebar worker (volume
/// probing can stall on dead drives, so the UI thread only reads what is there).
static CLOUD: std::sync::OnceLock<Vec<(String, String)>> = std::sync::OnceLock::new();

/// Probes on first use: call on a worker thread.
pub(crate) fn cloud_roots() -> &'static [(String, String)] {
    CLOUD.get_or_init(connect::cloud_roots)
}

fn scale(px: i32, dpi: u32) -> i32 {
    px * dpi as i32 / 96
}

/// Puts the calling worker thread in background mode (lower CPU, I/O and memory priority): speculative work yields to the user.
pub(crate) fn background_priority() {
    let _ = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN) };
}

/// A drive path or UNC path: something a terminal can start in.
pub(crate) fn is_fs_path(p: &str) -> bool {
    let b = p.as_bytes();
    (b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':') || p.starts_with("\\\\")
}

/// A network path: a UNC name, or a drive letter mapped to a share.
pub(crate) fn is_remote(p: &str) -> bool {
    let drive = p.get(1..3) == Some(":\\");
    p.starts_with("\\\\")
        || (drive && unsafe { GetDriveTypeW(&HSTRING::from(&p[..3])) } == DRIVE_REMOTE)
}

/// A path on a local fixed disk: quick to read from the UI thread.
pub(crate) fn is_fixed_drive(p: &str) -> bool {
    p.get(1..3) == Some(":\\") && unsafe { GetDriveTypeW(&HSTRING::from(&p[..3])) } == DRIVE_FIXED
}

pub(crate) unsafe fn create_children(app: *mut App) -> Result<()> {
    let hwnd = (*app).hwnd;
    let hinst: HINSTANCE = GetModuleHandleW(None)?.into();
    (*app).strip = tabs::create(hwnd, ID_TABS)?;
    let (back, forward, up, refresh) = (
        tip("tb.back", "Alt+Left"),
        tip("tb.forward", "Alt+Right"),
        tip("tb.up", "Alt+Up"),
        tip("tb.refresh", "F5"),
    );
    let stop = tip("tb.stop", "Esc");
    (*app).nav = toolbar::create(
        hwnd,
        ID_NAV,
        &[
            (0xE72B, CMD_BACK, &back),
            (0xE72A, CMD_FORWARD, &forward),
            (0xE74A, CMD_UP, &up),
            (0xE72C, CMD_REFRESH, &refresh),
            (0xE711, CMD_STOP, &stop),
        ],
    )?;
    // Shown in Refresh's place only while a load runs (nav::update_chrome).
    toolbar::set_visible((*app).nav, CMD_STOP, false);
    let _ = SetWindowTextW((*app).nav, &HSTRING::from(tr("tb.nav_name"))); // the accessible name
    toolbar::set_group((*app).nav, &[CMD_BACK, CMD_FORWARD]);
    toolbar::set_hold((*app).nav, &[CMD_BACK, CMD_FORWARD]);
    (*app).crumbs = breadcrumb::create(hwnd, ID_CRUMBS)?;
    // The address Edit sits on top of the breadcrumb while editing; keep the breadcrumb from painting over it.
    let style = GetWindowLongPtrW((*app).crumbs, GWL_STYLE);
    SetWindowLongPtrW((*app).crumbs, GWL_STYLE, style | WS_CLIPSIBLINGS.0 as isize);
    (*app).addr = CreateWindowExW(
        WINDOW_EX_STYLE(0),
        WC_EDITW,
        PCWSTR::null(),
        WS_CHILD | WS_TABSTOP | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
        0,
        0,
        0,
        0,
        Some(hwnd),
        Some(HMENU(ID_ADDR as *mut c_void)),
        Some(hinst),
        None,
    )?;
    (*app).search = CreateWindowExW(
        crate::rtl::reading(),
        WC_EDITW,
        PCWSTR::null(),
        WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
        0,
        0,
        0,
        0,
        Some(hwnd),
        Some(HMENU(ID_SEARCH as *mut c_void)),
        Some(hinst),
        None,
    )?;
    // The prompt ("Search") is painted by `source::search_subclass` while the box is empty and unfocused.
    // Neither box has a label next to it, so screen readers would announce a nameless edit (#25).
    let _ = fm_core::access::set_name((*app).search, tr("tb.search_cue"));
    let _ = fm_core::access::set_name((*app).addr, tr("tb.address_name"));
    attach_edits(app);
    let terminal = tip("tb.terminal", "Ctrl+`");
    (*app).tools = toolbar::create(
        hwnd,
        ID_TOOLS,
        &[(0xE756, CMD_TERMINAL, &terminal), (0xE968, CMD_CONNECT, tr("tb.connect"))],
    )?;
    let _ = SetWindowTextW((*app).tools, &HSTRING::from(tr("tb.tools_name")));
    (*app).cmdbar = commands::create(hwnd)?;
    let _ = windows::Win32::System::DataExchange::AddClipboardFormatListener(hwnd);
    (*app).sidebar = sidebar::create(hwnd, ID_SIDEBAR)?;
    if (*app).session.show_sidebar {
        let _ = ShowWindow((*app).sidebar, SW_SHOW);
    }
    (*app).list = create_list(app, ID_LIST, true)?;
    (*app).home = home::create(hwnd, ID_HOME)?;
    (*app).usage = crate::usage::create(app, hwnd, ID_USAGE)?;
    list::register_folder_drops(app);
    panes::create_preview(app)?;
    (*app).status = statusbar::create(hwnd, ID_STATUS)?;
    apply_theme(app);
    sync_list_style(app);
    apply_font(app);
    views::init(app);
    panes::refresh_sidebar(app);
    // A cut made before launch fades too.
    list::refresh_cut(app);
    Ok(())
}

/// A file list: owner data, our subclasses, its accessible name and drop target. The second pane's is made the same
/// way (`dual::set_on`), hidden until it is laid out.
pub(crate) unsafe fn create_list(app: *mut App, id: usize, visible: bool) -> Result<HWND> {
    let hinst: HINSTANCE = GetModuleHandleW(None)?.into();
    let list_style =
        LVS_REPORT | LVS_OWNERDATA | LVS_SHOWSELALWAYS | LVS_EDITLABELS | LVS_SHAREIMAGELISTS;
    let list = CreateWindowExW(
        WINDOW_EX_STYLE(0),
        WC_LISTVIEWW,
        PCWSTR::null(),
        WS_CHILD
            | if visible { WS_VISIBLE } else { WINDOW_STYLE(0) }
            | WS_TABSTOP
            | WINDOW_STYLE(list_style),
        0,
        0,
        0,
        0,
        Some((*app).hwnd),
        Some(HMENU(id as *mut c_void)),
        Some(hinst),
        None,
    )?;
    // The profile's styles come from sync_list_style (after apply_theme: WM_THEMECHANGED replaces the state list).
    let ex = LVS_EX_FULLROWSELECT | LVS_EX_DOUBLEBUFFER | LVS_EX_HEADERDRAGDROP;
    SendMessageW(
        list,
        LVM_SETEXTENDEDLISTVIEWSTYLE,
        Some(WPARAM(0)),
        Some(LPARAM(ex as isize)),
    );
    let _ = SetWindowSubclass(list, Some(list::subclass), 1, app as usize);
    let _ = fm_core::access::set_name(list, tr("tb.items_name"));
    let header = HWND(SendMessageW(list, LVM_GETHEADER, None, None).0 as *mut c_void);
    // The header only reports a hot column (draw_header's hover fill) with HDS_HOTTRACK, which the ListView leaves off.
    SetWindowLongPtrW(
        header,
        GWL_STYLE,
        GetWindowLongPtrW(header, GWL_STYLE) | HDS_HOTTRACK as isize,
    );
    let _ = SetWindowSubclass(header, Some(list::header_subclass), 1, app as usize);
    list::register_drop(app, list);
    Ok(list)
}

/// The key handling of the search box and the address bar; the word-delete keys, then the suggestion list, outermost.
unsafe fn attach_edits(app: *mut App) {
    let _ = SetWindowSubclass(
        (*app).search,
        Some(source::search_subclass),
        2,
        app as usize,
    );
    for edit in [(*app).search, (*app).addr] {
        edit::attach(edit);
        suggest_list::attach(app, edit);
    }
}

/// The list's extended styles that follow the profile: single click with its underlining, check boxes.
pub(crate) const LIST_EX_PROFILE: u32 = LVS_EX_ONECLICKACTIVATE
    | LVS_EX_UNDERLINEHOT
    | LVS_EX_UNDERLINECOLD
    | LVS_EX_CHECKBOXES
    | LVS_EX_INFOTIP;

pub(crate) fn list_ex(p: &Profile) -> u32 {
    let underline = if p.underline_titles == "always" {
        LVS_EX_UNDERLINEHOT | LVS_EX_UNDERLINECOLD
    } else {
        LVS_EX_UNDERLINEHOT
    };
    (if p.single_click {
        LVS_EX_ONECLICKACTIVATE | underline
    } else {
        0
    }) | if p.item_tips { LVS_EX_INFOTIP } else { 0 }
}

/// Sets the profile's extended list styles; the check boxes' state images come from our own dispinfo answers.
pub(crate) unsafe fn sync_list_style(app: *mut App) {
    sync_list_style_of(app, (*app).list);
    // A hidden second pane still owns its control and its image list:
    // apply profile changes to it as well, so disabling releases both.
    if let Some(l) = (*app).dual.as_ref().map(|d| d.list) {
        sync_list_style_of(app, l);
    }
}

/// File lists have LVS_SHAREIMAGELISTS: the app owns only these state
/// images, and never lets LVS_EX_CHECKBOXES create or toggle native ones.
#[derive(Clone, Copy, PartialEq, Eq)]
struct CheckSpec {
    dpi: i32,
    colors: [u32; 3],
}

struct CheckBinding {
    spec: CheckSpec,
    images: HIMAGELIST,
}

thread_local! {
    static FILE_CHECKS: std::cell::RefCell<std::collections::HashMap<isize, CheckBinding>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
}

unsafe fn state_list(list: HWND) -> HIMAGELIST {
    HIMAGELIST(
        SendMessageW(
            list,
            LVM_GETIMAGELIST,
            Some(WPARAM(LVSIL_STATE as usize)),
            None,
        )
        .0,
    )
}

/// The actual attached, app-owned image list, not merely the profile switch.
pub(crate) unsafe fn file_check_images(list: HWND) -> Option<HIMAGELIST> {
    let attached = state_list(list);
    FILE_CHECKS.with(|all| {
        all.borrow()
            .get(&(list.0 as isize))
            .filter(|binding| attached == binding.images && attached.0 != 0)
            .map(|binding| binding.images)
    })
}

/// Physical dimensions of a native image-list resource. Both outputs are
/// required by Win32, even for consumers that need only the width.
pub(crate) unsafe fn image_list_size(images: HIMAGELIST) -> Option<(i32, i32)> {
    let (mut w, mut h) = (0, 0);
    (!images.is_invalid()
        && ImageList_GetIconSize(images, Some(&mut w), Some(&mut h)).as_bool()
        && w > 0
        && h > 0)
        .then_some((w, h))
}

pub(crate) unsafe fn file_check_size(list: HWND) -> Option<(i32, i32)> {
    image_list_size(file_check_images(list)?)
}

/// Width of the actual attached state-image slot in physical pixels.
pub(crate) unsafe fn file_check_slot(list: HWND) -> i32 {
    file_check_size(list).map_or(0, |(width, _)| width)
}

/// Disable callbacks, detach then destroy the owned list. Call before the
/// control is destroyed; a second call is deliberately harmless.
pub(crate) unsafe fn release_file_checks(list: HWND) {
    let binding = FILE_CHECKS.with(|all| all.borrow_mut().remove(&(list.0 as isize)));
    let Some(binding) = binding else { return };
    SendMessageW(
        list,
        LVM_SETCALLBACKMASK,
        Some(WPARAM(LVIS_CUT.0 as usize)),
        None,
    );
    if state_list(list) == binding.images {
        SendMessageW(
            list,
            LVM_SETIMAGELIST,
            Some(WPARAM(LVSIL_STATE as usize)),
            Some(LPARAM(0)),
        );
    }
    let _ = ImageList_Destroy(Some(binding.images));
}

unsafe fn ensure_file_checks(app: *mut App, list: HWND) -> bool {
    bind_file_checks(
        list,
        &(*app).theme,
        theme::text_dpi(GetDpiForWindow(list)) as i32,
    )
}

unsafe fn bind_file_checks(list: HWND, theme: &Theme, dpi: i32) -> bool {
    let spec = CheckSpec {
        dpi,
        colors: [theme.accent, theme::field_edge(theme), theme::on_accent(theme)],
    };
    let current = file_check_images(list);
    if current.is_some()
        && FILE_CHECKS.with(|all| {
            all.borrow().get(&(list.0 as isize)).is_some_and(|binding| binding.spec == spec)
        })
    {
        return true;
    }
    let images = check_images(theme, spec.dpi, true);
    if images.0 == 0 {
        // Keep the previous binding: a failed rebuild must not strip checks.
        return current.is_some();
    }
    release_file_checks(list);
    FILE_CHECKS.with(|all| all.borrow_mut().insert(list.0 as isize, CheckBinding { spec, images }));
    SendMessageW(
        list,
        LVM_SETIMAGELIST,
        Some(WPARAM(LVSIL_STATE as usize)),
        Some(LPARAM(images.0)),
    );
    if file_check_images(list).is_none() {
        release_file_checks(list);
        return false;
    }
    true
}

/// `sync_list_style` for one list.
pub(crate) unsafe fn sync_list_style_of(app: *mut App, list: HWND) {
    let (mut style, item_checkboxes) = (list_ex(&(*app).profile), (*app).profile.item_checkboxes);
    let column = list == (*app).list && crate::column_browser::enabled(app);
    // Column mode selects on click; native one-click activation would open
    // the folder and skip the passive child. This is an adapter-only choice.
    if column {
        style &= !(LVS_EX_ONECLICKACTIVATE | LVS_EX_UNDERLINEHOT | LVS_EX_UNDERLINECOLD);
    } else {
        style |= LVS_EX_HEADERDRAGDROP;
    }
    // The style mask deliberately includes CHECKBOXES, but list_ex never
    // sets it: automatic checkbox mutations would be a second authority.
    SendMessageW(
        list,
        LVM_SETEXTENDEDLISTVIEWSTYLE,
        Some(WPARAM((LIST_EX_PROFILE | LVS_EX_HEADERDRAGDROP) as usize)),
        Some(LPARAM(style as isize)),
    );
    let header = HWND(SendMessageW(list, LVM_GETHEADER, None, None).0 as *mut c_void);
    if !header.is_invalid() {
        let before = GetWindowLongPtrW(header, GWL_STYLE);
        let after = if column {
            before | HDS_NOSIZING as isize
        } else {
            before & !(HDS_NOSIZING as isize)
        };
        if before != after {
            SetWindowLongPtrW(header, GWL_STYLE, after);
        }
    }
    let enabled = if item_checkboxes {
        ensure_file_checks(app, list)
    } else {
        release_file_checks(list);
        false
    };
    SendMessageW(
        list,
        LVM_SETCALLBACKMASK,
        Some(WPARAM(
            (LVIS_CUT.0 | if enabled { LVIS_STATEIMAGEMASK.0 } else { 0 }) as usize,
        )),
        None,
    );
}

/// Exactly two native Boolean state images. File lists hide unchecked slots
/// (including hover); the Choose Details dialog uses actual option checkboxes.
pub(crate) unsafe fn check_images(t: &Theme, dpi: i32, selection_only: bool) -> HIMAGELIST {
    let slot = if selection_only {
        crate::layout::LIST_CHECK_SLOT_DIP
    } else {
        16
    };
    let g = (slot * dpi / 96).max(1);
    let il = ImageList_Create(g, g, ILC_COLOR32 | ILC_MASK, 2, 0);
    if il.0 == 0 {
        return il;
    }
    // COLORREF is 0x00BBGGRR, DIB pixels 0x00RRGGBB.
    let rgb = |c: u32| (c & 0x00FF00) | (c & 0xFF) << 16 | (c >> 16) & 0xFF;
    let colors = [rgb(t.accent), rgb(theme::field_edge(t)), rgb(theme::on_accent(t))];
    for state in 0..2 {
        let Some((bmp, bits)) = views::dib(g, g) else {
            let _ = ImageList_Destroy(Some(il));
            return HIMAGELIST::default();
        };
        let px = std::slice::from_raw_parts_mut(bits as *mut u32, (g * g) as usize);
        for y in 0..g {
            for x in 0..g {
                px[(y * g + x) as usize] = state_pixel(x, y, g, state == 1, selection_only, colors);
            }
        }
        // An entirely transparent 32-bit DIB may be treated as opaque RGB by
        // comctl32; the explicit mask makes the blank slot unconditionally invisible.
        let index = if state == 0 && selection_only {
            ImageList_AddMasked(il, bmp, COLORREF(0))
        } else {
            ImageList_Add(il, bmp, None)
        };
        let _ = DeleteObject(bmp.into());
        if index != state {
            let _ = ImageList_Destroy(Some(il));
            return HIMAGELIST::default();
        }
    }
    il
}

fn state_pixel(x: i32, y: i32, g: i32, on: bool, selection_only: bool, colors: [u32; 3]) -> u32 {
    if selection_only && !on {
        0
    } else {
        let edge = if selection_only {
            (crate::layout::LIST_CHECK_SLOT_DIP - crate::layout::LIST_CHECK_GLYPH_DIP) as f32
                / (2.0 * crate::layout::LIST_CHECK_SLOT_DIP as f32)
        } else {
            1.0 / 6.0
        };
        check_pixel(x, y, g, on, edge, colors)
    }
}

/// One check-box pixel, premultiplied ARGB: a rounded square (accent fill and a
/// white tick when on, a secondary ring when off), 4x4 supersampled. Pure.
fn check_pixel(x: i32, y: i32, g: i32, on: bool, edge_fraction: f32, colors: [u32; 3]) -> u32 {
    let [accent, ring, ink] = colors;
    let (mut covered, mut tick_n, mut inner_n) = (0u32, 0u32, 0u32);
    let edge = g as f32 * edge_fraction;
    let radius = g as f32 / 8.0;
    let inset = g as f32 / 14.0;
    let tick = [(0.30, 0.54), (0.45, 0.69), (0.72, 0.34)];
    let seg = |px: f32, py: f32, a: (f32, f32), b: (f32, f32)| {
        let (ax, ay, bx, by) = (
            a.0 * g as f32,
            a.1 * g as f32,
            b.0 * g as f32,
            b.1 * g as f32,
        );
        let (dx, dy) = (bx - ax, by - ay);
        let s = ((px - ax) * dx + (py - ay) * dy) / (dx * dx + dy * dy);
        let s = s.clamp(0.0, 1.0);
        ((px - ax - s * dx).powi(2) + (py - ay - s * dy).powi(2)).sqrt()
    };
    // Signed distance to a rounded rect spanning [lo, hi] with corner radius r.
    let rr = |px: f32, py: f32, lo: f32, hi: f32, r: f32| {
        let (cx, cy) = ((lo + hi) / 2.0, (lo + hi) / 2.0);
        let (qx, qy) = (
            (px - cx).abs() - ((hi - lo) / 2.0 - r),
            (py - cy).abs() - ((hi - lo) / 2.0 - r),
        );
        (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) - r
    };
    for j in 0..4 {
        for i in 0..4 {
            let (sx, sy) = (
                x as f32 + (i as f32 + 0.5) / 4.0,
                y as f32 + (j as f32 + 0.5) / 4.0,
            );
            if rr(sx, sy, edge, g as f32 - edge, radius) <= 0.0 {
                covered += 1;
                if rr(
                    sx,
                    sy,
                    edge + inset,
                    g as f32 - edge - inset,
                    (radius - inset).max(0.0),
                ) <= 0.0
                {
                    inner_n += 1;
                }
                if on
                    && seg(sx, sy, tick[0], tick[1]).min(seg(sx, sy, tick[1], tick[2]))
                        <= g as f32 / 16.0
                {
                    tick_n += 1;
                }
            }
        }
    }
    // Each of the 16 samples contributes its actual color or zero. Blend
    // tick/ink into the accent (or ring into transparency) before rounding.
    let (fill_n, ink_n, fill) = if on {
        (covered - tick_n, tick_n, accent)
    } else {
        (covered - inner_n, 0, ring)
    };
    let a = ((fill_n + ink_n) * 255 + 8) / 16;
    let pm = |shift: u32| {
        (((fill >> shift & 0xFF) * fill_n + (ink >> shift & 0xFF) * ink_n + 8) / 16).min(a)
    };
    a << 24 | pm(16) << 16 | pm(8) << 8 | pm(0)
}

pub(crate) unsafe fn apply_theme(app: *mut App) {
    let t = &(*app).theme;
    theme::set_line_font(t);
    theme::set_menu_theme(t.dark);
    theme::set_menu_line_icons(t.contrast.is_none());
    theme::apply_window((*app).hwnd, t);
    theme::apply_list((*app).list, t, true);
    if let Some(l) = crate::dual::other_list(app) {
        theme::apply_list(l, t, true);
    }
    theme::apply_control((*app).addr, t);
    theme::apply_control((*app).search, t);
    tabs::set_theme((*app).strip, t);
    sidebar::set_theme((*app).sidebar, t);
    breadcrumb::set_theme((*app).crumbs, t);
    toolbar::set_theme((*app).nav, t);
    toolbar::set_theme((*app).tools, t);
    toolbar::set_theme((*app).cmdbar, t);
    home::set_theme((*app).home, t);
    crate::usage::set_theme((*app).usage, t);
    statusbar::set_theme((*app).status, t);
    preview_pane::set_theme((*app).panes.preview, t);
    // The preview's text Edit (its scroll bar) follows the theme too.
    if let Ok(edit) = FindWindowExW(Some((*app).panes.preview), None, WC_EDITW, PCWSTR::null()) {
        theme::apply_scroll_control(edit, t, t.surface, false);
    }
    panes::theme_tree(app);
}

/// A system color or contrast change (and ImmersiveColorSet), a theme switch, or a font edit
/// (`settings_font`): rebuilds the theme from the profile's theme name (a `system` theme follows
/// Windows' app mode) and the contrast theme, and swaps it in when it differs. A font field change
/// goes through `rescale`: the tall image list's height, the columns and both panes' metrics are
/// derived from the measured line, so `apply_font` + `layout` alone would leave the old row height
/// in the lists. A colour-only change keeps the cheap path and rebuilds nothing.
// shortcut: the icon theme stays what startup loaded and open modal dialogs keep their colours; a restart picks both up.
pub(crate) unsafe fn refresh_theme(app: *mut App) {
    use windows::Win32::Graphics::Gdi::{
        RDW_ALLCHILDREN,
        RDW_ERASE,
        RDW_FRAME,
        RDW_INVALIDATE,
        RedrawWindow,
    };
    let name = settings::resolve_theme_name(
        &(*app).profile.theme,
        fm_core::import_explorer::apps_use_dark(),
    );
    let base = Settings::load().theme(name).clone();
    let theme = theme::effective_theme(&base, theme::high_contrast_on(), theme::sys_color);
    if theme == (*app).theme {
        return;
    }
    let font_changed = theme.font != (*app).theme.font || theme.font_size != (*app).theme.font_size;
    palette::close((*app).palette);
    (*app).palette = HWND::default();
    let brushes = theme::Brushes::new(&theme);
    // The class brush first: the old brushes are deleted when they are replaced below.
    SetClassLongPtrW(
        (*app).hwnd,
        GCLP_HBRBACKGROUND,
        brushes.background.0 as isize,
    );
    (*app).theme = theme;
    (*app).brushes = brushes;
    // `apply_theme` first either way: it installs the line font `rescale` measures from.
    apply_theme(app);
    if font_changed {
        // Fonts, tall lists, columns/header and view spacing for both panes, sidebar, layout.
        rescale(app);
    } else {
        sync_list_style(app);
        layout(app);
    }
    let _ = RedrawWindow(
        Some((*app).hwnd),
        None,
        None,
        RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN | RDW_FRAME,
    );
}

/// (Re)creates the UI font for the window's current DPI.
pub(crate) unsafe fn apply_font(app: *mut App) {
    let was_transitioning = (*app).panes.applied_metrics.transitioning;
    (*app).panes.applied_metrics.transitioning = true;
    let (scale, style, controls) = {
        let a = &*app;
        (
            theme::window_scale(GetDpiForWindow(a.hwnd)),
            a.theme.clone(),
            [
                a.list, a.addr, a.search, a.strip, a.crumbs, a.status, a.sidebar, a.cmdbar, a.home,
                a.usage, a.nav, a.tools,
            ]
            .into_iter()
            .chain(a.dual.as_ref().map(|d| d.list))
            .collect::<Vec<_>>(),
        )
    };
    // The palette borrows this font. Close it before deleting that font;
    // address/search suggestions are also projected at their captured scale.
    palette::close((*app).palette);
    (*app).palette = HWND::default();
    suggest_list::close(app);
    let font = theme::ui_font(&style, scale.raw());
    for h in controls {
        SendMessageW(
            h,
            WM_SETFONT,
            Some(WPARAM(font.0 as usize)),
            Some(LPARAM(1)),
        );
    }
    list::invalidate_derived_fonts();
    let old = std::mem::replace(&mut (*app).font, font);
    if !old.is_invalid() {
        let _ = DeleteObject(old.into());
    }
    panes::set_preview_fonts(app);
    (*app).panes.applied_metrics.record(scale, &style.font, style.font_size);
    (*app).panes.applied_metrics.transitioning = was_transitioning;
}

/// After a DPI change (WM_DPICHANGED), a Windows text size change, or a theme font change
/// (`refresh_theme`): fonts, image lists, columns, view spacing and layout again, then a full
/// repaint for the children whose size did not change.
pub(crate) unsafe fn rescale(app: *mut App) {
    use windows::Win32::Graphics::Gdi::{RDW_ALLCHILDREN, RDW_ERASE, RDW_INVALIDATE, RedrawWindow};
    if (*app).panes.applied_metrics.transitioning {
        (*app).panes.layout_pending = true;
        return;
    }
    (*app).panes.applied_metrics.transitioning = true;
    apply_font(app);
    sync_list_style(app);
    let rescale_list = |app: *mut App| {
        views::rebuild_tall(app);
        if let Some(s) = nav::source(app) {
            nav::set_columns(app, &s.columns());
            nav::apply_layout(app);
        }
        views::apply_scale(app);
        list::refresh_group_band(app);
    };
    rescale_list(app);
    // Dual pane: the other list's rows, columns and remembered widths follow the new scale too.
    crate::dual::lend(app, rescale_list);
    // Sidebar icons are made for one display scale.
    panes::refresh_sidebar(app);
    (*app).panes.applied_metrics.transitioning = false;
    // Another broadcast may have arrived during a native font/list call.
    // Let the existing relayout timer process it, rather than recurse.
    if window_metrics_stale(app) {
        SetTimer(Some((*app).hwnd), crate::TIMER_RELAYOUT, 1, None);
    } else {
        layout(app);
    }
    let _ = RedrawWindow(
        Some((*app).hwnd),
        None,
        None,
        RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN,
    );
}

pub(crate) fn native_rect(r: crate::layout::Rect) -> RECT {
    RECT {
        left: r.x,
        top: r.y,
        right: r.right(),
        bottom: r.bottom(),
    }
}

/// Native rectangle projection of the shared row-visual geometry.
pub(crate) fn row_highlight_rect(bounds: RECT, clip: RECT, dpi: u32, tile: bool) -> RECT {
    let logical = |r: RECT| crate::layout::Rect::from_edges(r.left, r.top, r.right, r.bottom);
    native_rect(crate::layout::row_highlight_rect(
        logical(bounds),
        logical(clip),
        dpi,
        tile,
    ))
}

unsafe fn window_metrics_stale(app: *mut App) -> bool {
    let a = &*app;
    a.panes.applied_metrics.needs_font(
        theme::window_scale(GetDpiForWindow(a.hwnd)),
        &a.theme.font,
        a.theme.font_size,
    )
}

/// Coalesce layout requests that arrive while native projection pumps messages.
pub(crate) unsafe fn layout(app: *mut App) {
    // WM_SIZE may arrive before WM_CREATE has installed the first font.
    if (*app).font.is_invalid() {
        return;
    }
    if (*app).panes.applied_metrics.transitioning || (*app).panes.layout_active {
        (*app).panes.layout_pending = true;
        return;
    }
    if window_metrics_stale(app) {
        rescale(app);
        return;
    }
    (*app).panes.layout_active = true;
    (*app).panes.layout_pending = false;
    layout_once(app);
    (*app).panes.layout_active = false;
    if std::mem::take(&mut (*app).panes.layout_pending) {
        SetTimer(Some((*app).hwnd), crate::TIMER_RELAYOUT, 1, None);
    }
}

/// Measure the current client and produce one immutable full-window layout.
unsafe fn layout_once(app: *mut App) {
    // A native/COM measurement can pump messages. Carry the tab identity and
    // listing generation, not a borrowed source or mere tab index.
    let stamp = |app: *mut App| {
        let a = &*app;
        let mut client = RECT::default();
        let _ = GetClientRect(a.hwnd, &mut client);
        let scale = theme::window_scale(GetDpiForWindow(a.hwnd));
        (
            a.active,
            a.list,
            a.views.view,
            scale,
            a.panes.applied_metrics.epoch(),
            client,
            a.tabs.get(a.active).map(|t| {
                (
                    std::sync::Arc::as_ptr(&t.latest),
                    t.latest.load(std::sync::atomic::Ordering::Relaxed),
                    t.source.as_ref().map(Source::content_generation),
                )
            }),
        )
    };
    // Retain the allocation behind the captured pointer: a closed/replaced tab
    // cannot acquire the old address before the comparison completes.
    let _tab_identity = {
        let a = &*app;
        a.tabs.get(a.active).map(|t| t.latest.clone())
    };
    let before = stamp(app);
    let current = |app: *mut App| {
        let ok = before == stamp(app) && !(*app).panes.layout_pending;
        if !ok {
            (*app).panes.layout_pending = true;
        }
        ok
    };
    let hwnd = (*app).hwnd;
    let mut rc = RECT::default();
    let _ = GetClientRect(hwnd, &mut rc);
    let dpi = GetDpiForWindow(hwnd).max(1);
    let metrics = crate::layout::Metrics {
        dpi,
        font_em: theme::font_em(),
        line_px: theme::line(dpi),
    };
    let density =
        crate::layout::Density::resolve(&(*app).profile.density, (*app).profile.compact_view);
    let (show_status, show_folder_title, sidebar, tree) = {
        let a = &*app;
        (
            a.profile.show_status,
            a.profile.show_folder_title,
            a.session.show_sidebar,
            a.session.show_tree && a.panes.tree.is_some(),
        )
    };
    let workspace = panes::measure_layout(app, metrics, density);
    let plan = crate::layout::window_plan(&crate::layout::WindowInput {
        width_px: rc.right - rc.left,
        height_px: rc.bottom - rc.top,
        metrics,
        chrome_density: density,
        status: show_status,
        folder_title: show_folder_title,
        navigation_px: toolbar::width((*app).nav),
        tools_px: toolbar::width((*app).tools),
        scrollbar_px: windows::Win32::UI::HiDpi::GetSystemMetricsForDpi(SM_CYHSCROLL, dpi),
        sidebar,
        tree,
        workspace,
    });
    if !current(app) {
        return;
    }
    let place = |window: HWND, r: crate::layout::Rect| {
        let _ = MoveWindow(window, r.x, r.y, r.w, r.h, true);
    };
    place((*app).strip, plan.tabs);
    place((*app).nav, plan.navigation);
    place((*app).tools, plan.tools);
    place((*app).crumbs, plan.breadcrumbs);
    place((*app).addr, plan.address);
    let field = native_rect(plan.search_field);
    let old_search = std::mem::replace(&mut (*app).search_field, field);
    if field != old_search {
        let _ = InvalidateRect(Some((*app).hwnd), Some(&old_search), true);
        let _ = InvalidateRect(Some((*app).hwnd), Some(&field), true);
    }
    place((*app).search, plan.search);
    place((*app).cmdbar, plan.commands);
    let _ = ShowWindow(
        (*app).status,
        if plan.status.h > 0 { SW_SHOW } else { SW_HIDE },
    );
    place((*app).status, plan.status);
    let lists = [Some((*app).list), crate::dual::other_list(app)]
        .map(|l| l.filter(|&l| IsWindowVisible(l).as_bool()));
    let shown = lists.map(|l| l.and_then(|l| shown_focus_row(l)));
    let title_rect = native_rect(plan.folder_title);
    let old_title = std::mem::replace(&mut (*app).title_rect, title_rect);
    if old_title != title_rect {
        let _ = InvalidateRect(Some((*app).hwnd), Some(&old_title), true);
        invalidate_title(app);
    }
    if !current(app) {
        return;
    }
    panes::layout(app, &plan.workspace, metrics);
    if !current(app) {
        return;
    }
    nav::resize_defaults(app, (*app).list, (*app).active);
    if !current(app) {
        return;
    }
    if let (Some(list), Some(tab)) = (crate::dual::other_list(app), crate::dual::other_tab(app)) {
        nav::resize_defaults(app, list, tab);
    }
    if !current(app) {
        return;
    }
    // A focused (else first selected) row that was in view stays wholly in view after the resize.
    for (l, i) in lists.into_iter().zip(shown) {
        if let (Some(l), Some(i)) = (l, i) {
            SendMessageW(
                l,
                LVM_ENSUREVISIBLE,
                Some(WPARAM(i as usize)),
                Some(LPARAM(0)),
            );
        }
    }
    // The first Details sizing pass can establish a current column measurement.
    // Re-solve once with that real task floor rather than keeping the initial
    // fallback until the user resizes again.
    if current(app) && workspace.hierarchy.is_none() && (*app).views.view == views::View::Details {
        let measured =
            crate::column_layout::cached_task_min(app, (*app).list, (*app).active, metrics);
        if current(app) && measured.is_some() && measured != workspace.task_min {
            (*app).panes.layout_pending = true;
        }
    }
}

/// The list's focused row (else its first selected one) when some of it is in view.
unsafe fn shown_focus_row(list: HWND) -> Option<i32> {
    let next = |flags: u32| {
        SendMessageW(
            list,
            LVM_GETNEXTITEM,
            Some(WPARAM(usize::MAX)),
            Some(LPARAM(flags as isize)),
        )
        .0 as i32
    };
    let i = Some(next(LVNI_FOCUSED))
        .filter(|&i| i >= 0)
        .or_else(|| Some(next(LVNI_SELECTED)).filter(|&i| i >= 0))?;
    let mut r = RECT {
        left: LVIR_BOUNDS as i32,
        ..Default::default()
    };
    let mut c = RECT::default();
    let _ = GetClientRect(list, &mut c);
    let got = SendMessageW(
        list,
        LVM_GETITEMRECT,
        Some(WPARAM(i as usize)),
        Some(LPARAM(&mut r as *mut RECT as isize)),
    )
    .0 != 0;
    (got && r.bottom > c.top && r.top < c.bottom).then_some(i)
}

/// The window keyboard focus goes to for the active tab: the Home page or Disk usage when it shows, else the list.
pub(crate) unsafe fn view_hwnd(app: *mut App) -> HWND {
    if IsWindowVisible((*app).usage).as_bool() {
        return (*app).usage;
    }
    if IsWindowVisible((*app).home).as_bool() {
        (*app).home
    } else {
        (*app).list
    }
}

/// F6 / Shift+F6: the pane after (before) `at` among `n`; the first when focus is in none of them.
fn next_pane(at: Option<usize>, n: usize, back: bool) -> usize {
    match at {
        Some(i) if back => (i + n - 1) % n,
        Some(i) => (i + 1) % n,
        None => 0,
    }
}

/// The panes in F6 order; the crumbs, the left panes (sidebar, folder tree), the strip and the toolbars (navigation,
/// tools, command bar) are left out when hidden.
#[allow(clippy::too_many_arguments)] // one per pane, in the F6 order: a struct would only rename them
fn panes_in_order<T>(
    view: T,
    second: Option<T>,
    inspector: Option<T>,
    crumbs: Option<T>,
    addr: T,
    search: T,
    left: [Option<T>; 2],
    strip: Option<T>,
    bars: [Option<T>; 3],
) -> Vec<T> {
    let [nav, tools, cmds] = bars;
    let [side, tree] = left;
    [
        Some(view),
        second,
        inspector,
        crumbs,
        Some(addr),
        Some(search),
        side,
        tree,
        strip,
        nav,
        tools,
        cmds,
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// Moves the keyboard focus (F6, Tab) around the view, the breadcrumb, the address bar, the search box, the left
/// panes (the sidebar and the folder tree, when shown), the tab strip and the toolbars.
pub(crate) unsafe fn cycle_focus(app: *mut App, back: bool) {
    let view = source::browser_hwnd(app).unwrap_or_else(|| view_hwnd(app));
    let tree = (*app)
        .panes
        .tree
        .as_ref()
        .filter(|t| IsWindowVisible(t.hwnd()).as_bool())
        .map(|t| t.hwnd());
    let shown = |h: HWND| IsWindowVisible(h).as_bool().then_some(h);
    let left = [shown((*app).sidebar), tree];
    // The address Edit covers the breadcrumb while it is shown.
    let crumbs = shown((*app).crumbs).filter(|_| !IsWindowVisible((*app).addr).as_bool());
    let bars = [(*app).nav, (*app).tools, (*app).cmdbar].map(shown);
    // Dual pane: the first pane's view, then the second's, whichever has the focus.
    let (view, second) = match (
        crate::dual::other_list(app),
        crate::dual::on(app).map(|d| d.focused),
    ) {
        (Some(other), Some(crate::dual::Side::Second)) => (other, Some(view)),
        (other, _) => (view, other),
    };
    let panes = panes_in_order(
        view,
        second,
        shown((*app).panes.preview),
        crumbs,
        (*app).addr,
        (*app).search,
        left,
        shown((*app).strip),
        bars,
    );
    let focus = GetFocus();
    let at = panes.iter().position(|&h| h == focus || IsChild(h, focus).as_bool());
    let h = panes[next_pane(at, panes.len(), back)];
    if crate::dual::other_list(app) == Some(h) {
        // The other pane becomes the focused one first: its Home page or Disk usage may show in its place.
        if crate::dual::focus_list(app, h) {
            let _ = SetFocus(Some(
                source::browser_hwnd(app).unwrap_or_else(|| view_hwnd(app)),
            ));
        }
    } else if h == (*app).addr {
        show_edit(app);
    } else {
        let _ = SetFocus(Some(h));
        if h == (*app).search {
            SendMessageW(h, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1)));
        }
    }
}

/// Alt or F10 pressed and released alone: SC_KEYMENU with no key (Alt+letter and Alt+Space carry theirs). Shift+F10
/// is the context menu's.
pub(crate) fn is_bare_menu_key(wparam: usize, lparam: isize, shift: bool) -> bool {
    wparam & 0xFFF0 == SC_KEYMENU as usize && lparam == 0 && !shift
}

/// Alt or F10: Explorer has no menu bar, so the keyboard goes to the command bar; again, back to the view.
pub(crate) unsafe fn focus_command_bar(app: *mut App) {
    let bar = (*app).cmdbar;
    let to = if GetFocus() == bar || !IsWindowVisible(bar).as_bool() {
        source::browser_hwnd(app).unwrap_or_else(|| view_hwnd(app))
    } else {
        bar
    };
    let _ = SetFocus(Some(to));
}

/// WM_PAINT of the main window: the frame color everywhere the children leave, and the search field.
pub(crate) unsafe fn paint(app: *mut App) {
    let hwnd = (*app).hwnd;
    let mut ps = PAINTSTRUCT::default();
    let dc = BeginPaint(hwnd, &mut ps);
    let t = &(*app).theme;
    FillRect(dc, &ps.rcPaint, (*app).brushes.background);
    crate::panes::paint_dividers(app, dc, GetDpiForWindow(hwnd));
    crate::dual::paint(app, dc);
    paint_title(app, dc);
    let f = (*app).search_field;
    if f.right > f.left {
        let dpi = GetDpiForWindow(hwnd);
        let radius = theme::chrome_radius(dpi);
        theme::fill_round(dc, &f, t.surface, radius);
        // A 1 px edge, the secondary text under the pointer, 2 px in the focus colour while the box has the focus.
        let edge = RECT {
            right: f.right - 1,
            bottom: f.bottom - 1,
            ..f
        };
        if GetFocus() == (*app).search {
            theme::outline_round(
                dc,
                &edge,
                theme::focus_color(t, t.surface),
                radius,
                scale(2, dpi).max(1),
            );
        } else {
            let hot = if (*app).search_hot {
                t.contrast.map_or(t.secondary_text, |c| c.hot)
            } else {
                theme::field_edge(t)
            };
            theme::outline_round(dc, &edge, hot, radius, 1);
        }
        let glyphs = theme::icon_font(dpi, 16);
        let old = SelectObject(dc, glyphs.into());
        SetBkMode(dc, TRANSPARENT);
        SetTextColor(dc, COLORREF(t.secondary_text));
        let mut r = RECT {
            left: f.left + scale(8, dpi),
            right: f.left + scale(28, dpi),
            ..f
        };
        if t.contrast.is_some()
            || !crate::line_icons::draw(dc, 0xE721, &r, scale(16, dpi), t.secondary_text)
        {
            let mut g: Vec<u16> = "\u{E721}".encode_utf16().collect();
            DrawTextW(
                dc,
                &mut g,
                &mut r,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );
        }
        SelectObject(dc, old);
        let _ = DeleteObject(glyphs.into());
    }
    let _ = EndPaint(hwnd, &ps);
    crate::instance::signal_painted(hwnd);
}

// ---- address Edit over the breadcrumb ----------------------------------------------------------

/// Crumb names and folder icon of the active tab.
pub(crate) unsafe fn set_crumbs(app: *mut App) {
    let tab = cur(app);
    let names: Vec<String> = match &tab.loading {
        Some(l) => vec![l.name.clone()],
        None => tab.crumbs.iter().map(|c| crate::connect::redact(&c.name)).collect(),
    };
    let editing = IsWindowVisible((*app).addr).as_bool();
    breadcrumb::set_crumbs((*app).crumbs, if editing { &[] } else { &names });
    let old = std::mem::take(&mut (*app).crumb_icon);
    // While loading, a plain folder icon: the destination's own may need disk or network access.
    let (himl, index) = if tab.loading.is_some() {
        source::sys_icon("folder", true)
    } else {
        tab.icon
    };
    if himl != 0 && (tab.source.is_some() || tab.loading.is_some()) {
        (*app).crumb_icon = ImageList_GetIcon(HIMAGELIST(himl as isize), index, ILD_NORMAL);
    }
    let icon = (*app).crumb_icon;
    breadcrumb::set_icon((*app).crumbs, (!icon.is_invalid()).then_some(icon));
    if !old.is_invalid() {
        let _ = DestroyIcon(old);
    }
}

pub(crate) unsafe fn show_edit(app: *mut App) {
    let addr = (*app).addr;
    breadcrumb::set_crumbs((*app).crumbs, &[]);
    let _ = SetWindowPos(
        addr,
        Some(HWND_TOP),
        0,
        0,
        0,
        0,
        SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
    );
    let _ = SetFocus(Some(addr));
    SendMessageW(addr, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1)));
}

/// Right-click on the breadcrumb, or Shift+F10 and the Menu key with it focused: Copy address and Edit address.
/// `at`: the screen point of a keyboard-opened menu, else the cursor.
pub(crate) unsafe fn crumbs_menu(app: *mut App, at: Option<POINT>) {
    let pt = at.unwrap_or_else(|| {
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        pt
    });
    let entries = [
        Entry::new(CMD_COPY_ADDRESS as usize, tr("menu.crumb.copy"), 0xE8C8),
        Entry::new(CMD_ADDRESS as usize, tr("menu.crumb.edit"), 0xE70F),
    ];
    if let Some(id) = pick_entries(app, &entries, pt.x, pt.y) {
        on_command(app, id as u16);
    }
}

/// Copy address: the text the bar shows for the place, to the clipboard. A password in an FTP address is not in it.
pub(crate) unsafe fn copy_address(app: *mut App) {
    let Some(text) = source(app)
        .map(|s| crate::connect::redact(&s.editing_name()))
        .filter(|t| !t.is_empty())
    else {
        return;
    };
    if fm_core::dragdrop::set_clipboard_text((*app).hwnd, &text).is_err() {
        let _ = MessageBeep(MB_OK);
    }
}

/// F4, Explorer's address dropdown: the bar opens for typing with the places last gone to listed under it, newest
/// first; a pick goes there.
pub(crate) unsafe fn address_history(app: *mut App) {
    show_edit(app);
    let places: Vec<String> = (*app).recent.items().iter().take(16).cloned().collect();
    if places.is_empty() {
        return;
    }
    let entries: Vec<(usize, String)> =
        places.iter().enumerate().map(|(i, p)| (i + 1, p.replace('&', "&&"))).collect();
    let mut r = RECT::default();
    let _ = GetWindowRect((*app).crumbs, &mut r);
    let picked = popup(app, &entries, &[], crate::rtl::menu_x(&r), r.bottom);
    if let Some(place) = picked.checked_sub(1).and_then(|i| places.get(i)) {
        go(app, Target::Name(place.clone()), nav::History::Push);
        let _ = SetFocus(Some(view_hwnd(app)));
    }
}

/// On EN_KILLFOCUS: whatever was typed and not entered is dropped.
pub(crate) unsafe fn hide_edit(app: *mut App) {
    if let Some(l) = &cur(app).loading {
        set_text((*app).addr, &crate::connect::redact(&l.parsing));
    } else if let Some(s) = source(app) {
        set_text((*app).addr, &crate::connect::redact(&s.editing_name()));
    }
    let _ = ShowWindow((*app).addr, SW_HIDE);
    set_crumbs(app);
}

// ---- popup menus -------------------------------------------------------------------------------

/// Menu entry id of a greyed heading.
const HEADING: usize = usize::MAX;
/// More-menu ids of the Quick access entries start here.
const QUICK: usize = 0x1000;

/// Shows `entries` (id, text; id 0 = separator, HEADING = greyed text), the ids in `checked` with a check mark,
/// and returns the picked id, 0 when dismissed.
pub(crate) unsafe fn popup(
    app: *mut App,
    entries: &[(usize, String)],
    checked: &[usize],
    x: i32,
    y: i32,
) -> usize {
    popup_aligned(app, entries, checked, x, y, false)
}

/// The status-bar menu opens above its anchor rather than over the lower edge.
pub(crate) unsafe fn popup_aligned(
    app: *mut App,
    entries: &[(usize, String)],
    checked: &[usize],
    x: i32,
    y: i32,
    above: bool,
) -> usize {
    let owner = (*app).hwnd;
    if (*app).active_menu.is_none()
        && let Some(picked) = crate::owned_menu::show_text(
            owner,
            POINT { x, y },
            owned_menu_density(app),
            &(*app).theme,
            entries,
            checked,
            |menu| track_aligned(menu, owner, x, y, above),
        )
    {
        return picked;
    }
    let dpi = theme::point_dpi(POINT { x, y }, owner);
    let geometry = owned_menu_geometry(app, dpi);
    let mut bitmaps = Vec::new();
    let menu = build_text_menu_with_geometry(entries, checked, geometry, &mut bitmaps);
    let picked = if menu.is_invalid() {
        0
    } else {
        let picked = track_aligned(menu, owner, x, y, above);
        let _ = DestroyMenu(menu);
        picked
    };
    for b in bitmaps {
        let _ = DeleteObject(b.into());
    }
    picked
}

/// Text-only menus keep their unshifted command IDs, including their native
/// checked/disabled states, and share the owned menu's bitmap request.
unsafe fn build_text_menu_with_geometry(
    entries: &[(usize, String)],
    checked: &[usize],
    geometry: crate::layout::MenuBitmapGeometry,
    bitmaps: &mut Vec<HBITMAP>,
) -> HMENU {
    let Ok(menu) = CreatePopupMenu() else {
        return HMENU::default();
    };
    let mut spacer = None;
    for (id, text) in entries {
        if *id == 0 {
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            continue;
        }
        let h = HSTRING::from(text.as_str());
        let (flags, command) = if *id == HEADING {
            (MF_STRING | MF_GRAYED, 0)
        } else {
            let mark = if checked.contains(id) {
                MF_CHECKED
            } else {
                MF_UNCHECKED
            };
            (MF_STRING | mark, *id)
        };
        if AppendMenuW(menu, flags, command, PCWSTR(h.as_ptr())).is_ok()
            && let Some(b) = menu_spacer(geometry, bitmaps, &mut spacer)
        {
            let pos = GetMenuItemCount(Some(menu)) - 1;
            if pos >= 0 {
                attach_menu_bitmap(menu, pos as u32, b);
            }
        }
    }
    menu
}

/// Shows our own popup `menu` and returns the picked id, 0 when dismissed. Opened by a key on a toolbar button
/// (`toolbar::by_key`), its first entry is selected at once: the menu's own loop reads the Down posted here as a press.
unsafe fn track(menu: HMENU, owner: HWND, x: i32, y: i32) -> usize {
    track_aligned(menu, owner, x, y, false)
}

unsafe fn track_aligned(menu: HMENU, owner: HWND, x: i32, y: i32, above: bool) -> usize {
    let key = toolbar::take_by_key();
    if key {
        let _ = PostMessageW(
            Some(owner),
            WM_KEYDOWN,
            WPARAM(VK_DOWN.0 as usize),
            LPARAM(0),
        );
    }
    // Without the fade-in: Windows now and then never paints a menu it fades in, which stays white until hovered.
    let picked = TrackPopupMenu(
        menu,
        TPM_RETURNCMD
            | TPM_RIGHTBUTTON
            | TPM_NOANIMATION
            | crate::rtl::menu()
            | if above { TPM_BOTTOMALIGN } else { TPM_TOPALIGN },
        x,
        y,
        None,
        owner,
        None,
    )
    .0 as usize;
    // A menu that did not open (no entries) left the Down queued: it must not reach the window. Ours only (a posted
    // message is read before typed keys and has no key data), never a key the user typed.
    let mut m = MSG::default();
    let ours = |m: &MSG| m.hwnd == owner && m.wParam.0 == VK_DOWN.0 as usize && m.lParam.0 == 0;
    if key
        && PeekMessageW(&mut m, Some(owner), WM_KEYDOWN, WM_KEYDOWN, PM_NOREMOVE).as_bool()
        && ours(&m)
    {
        let _ = PeekMessageW(&mut m, Some(owner), WM_KEYDOWN, WM_KEYDOWN, PM_REMOVE);
    }
    picked
}

/// An entry of a context menu built by `build_menu`: id 0 with no children is a separator; children make a
/// submenu; `glyph` is a Segoe Fluent Icons code point drawn as the item's icon, 0 for none.
pub(crate) struct Entry {
    pub id: usize,
    pub text: String,
    pub glyph: u16,
    pub enabled: bool,
    pub checked: bool,
    pub sub: Vec<Entry>,
}

impl Entry {
    pub fn new(id: usize, text: &str, glyph: u16) -> Entry {
        Entry {
            id,
            text: text.to_string(),
            glyph,
            enabled: true,
            checked: false,
            sub: Vec::new(),
        }
    }

    pub fn sep() -> Entry {
        Entry::new(0, "", 0)
    }

    pub fn enabled(mut self, on: bool) -> Entry {
        self.enabled = on;
        self
    }

    /// A submenu from `popup`-style entries (id, text) with the ids in `checked` ticked, each id offset by `base`.
    pub fn submenu(
        text: &str,
        glyph: u16,
        entries: &[(usize, String)],
        checked: &[usize],
        base: usize,
    ) -> Entry {
        let mut e = Entry::new(0, text, glyph);
        e.sub = entries
            .iter()
            .map(|(id, t)| match *id {
                0 => Entry::sep(),
                id => Entry {
                    checked: checked.contains(&id),
                    ..Entry::new(base + id, t, 0)
                },
            })
            .collect();
        e
    }
}

/// The menu font belongs to USER32, not to the content density or app font.
unsafe fn menu_geometry(
    dpi: u32,
    policy: crate::layout::MenuMetricPolicy,
) -> crate::layout::MenuBitmapGeometry {
    let policy = policy.with_high_contrast(theme::high_contrast_on());
    let line = if policy.needs_menu_line() {
        menu_line_height(dpi)
    } else {
        0
    };
    crate::layout::menu_bitmap_geometry(dpi, line, policy)
}

unsafe fn owned_menu_density(app: *mut App) -> crate::layout::Density {
    // Use the profile density, not a transient automatic file-view preset.
    crate::layout::Density::resolve(&(*app).profile.density, (*app).profile.compact_view)
}

unsafe fn owned_menu_geometry(app: *mut App, dpi: u32) -> crate::layout::MenuBitmapGeometry {
    use crate::layout::MenuMetricPolicy;
    let policy = if crate::owned_menu::native_required() || (*app).active_menu.is_some() {
        MenuMetricPolicy::NativeShell
    } else {
        MenuMetricPolicy::AppOwned(owned_menu_density(app))
    };
    menu_geometry(dpi, policy)
}

/// A popup menu of `entries`, every non-zero id offset by `menu::OWN_FIRST` so the shell's own ids (below it)
/// can share the menu. Glyph bitmaps are pushed to `bitmaps`: delete them after the menu closes.
pub(crate) unsafe fn build_menu(
    owner: HWND,
    entries: &[Entry],
    bitmaps: &mut Vec<HBITMAP>,
) -> HMENU {
    let dpi = GetDpiForWindow(owner);
    use crate::layout::MenuMetricPolicy;
    let policy = if entries.is_empty() {
        MenuMetricPolicy::NativeShell
    } else {
        MenuMetricPolicy::MixedShell
    };
    let geometry = menu_geometry(dpi, policy);
    build_menu_with_geometry(
        entries,
        bitmaps,
        geometry,
        dpi,
        theme::menu_line_icons(),
        &mut None,
    )
}

unsafe fn build_menu_with_geometry(
    entries: &[Entry],
    bitmaps: &mut Vec<HBITMAP>,
    geometry: crate::layout::MenuBitmapGeometry,
    dpi: u32,
    line_icons: bool,
    spacer: &mut Option<HBITMAP>,
) -> HMENU {
    let Ok(menu) = CreatePopupMenu() else {
        return HMENU::default();
    };
    insert_entries_with_geometry(menu, entries, bitmaps, geometry, dpi, line_icons, spacer);
    menu
}

/// `build_menu`'s entries at the top of an existing, potentially mixed Shell menu.
pub(crate) unsafe fn insert_entries(
    owner: HWND,
    menu: HMENU,
    entries: &[Entry],
    bitmaps: &mut Vec<HBITMAP>,
) {
    let dpi = GetDpiForWindow(owner);
    let geometry = menu_geometry(dpi, crate::layout::MenuMetricPolicy::MixedShell);
    insert_entries_with_geometry(
        menu,
        entries,
        bitmaps,
        geometry,
        dpi,
        theme::menu_line_icons(),
        &mut None,
    );
}

unsafe fn insert_entries_with_geometry(
    menu: HMENU,
    entries: &[Entry],
    bitmaps: &mut Vec<HBITMAP>,
    geometry: crate::layout::MenuBitmapGeometry,
    dpi: u32,
    line_icons: bool,
    spacer: &mut Option<HBITMAP>,
) {
    for (pos, e) in entries.iter().enumerate() {
        let at = pos as u32;
        if e.id == 0 && e.sub.is_empty() {
            let _ = InsertMenuW(menu, at, MF_BYPOSITION | MF_SEPARATOR, 0, PCWSTR::null());
            continue;
        }
        let text = HSTRING::from(e.text.as_str());
        let mut flags = MF_STRING
            | if e.enabled { MF_ENABLED } else { MF_GRAYED }
            | if e.checked { MF_CHECKED } else { MF_UNCHECKED };
        let submenu = if e.sub.is_empty() {
            None
        } else {
            flags |= MF_POPUP;
            Some(build_menu_with_geometry(
                &e.sub, bitmaps, geometry, dpi, line_icons, spacer,
            ))
        };
        let id = submenu.map_or(fm_core::menu::OWN_FIRST as usize + e.id, |m| m.0 as usize);
        if InsertMenuW(menu, at, MF_BYPOSITION | flags, id, PCWSTR(text.as_ptr())).is_err() {
            if let Some(submenu) = submenu {
                let _ = DestroyMenu(submenu);
            }
            continue;
        }
        let bitmap = if e.glyph != 0 {
            glyph_at(
                e.glyph,
                crate::line_icons::menu_glyph(e.id, e.glyph),
                dpi,
                line_icons,
                geometry,
            )
            .inspect(|&b| bitmaps.push(b))
        } else {
            menu_spacer(geometry, bitmaps, spacer)
        };
        if let Some(b) = bitmap {
            attach_menu_bitmap(menu, at, b);
        }
    }
}

/// Share one transparent request across all ordinary non-glyph rows and
/// submenus. Native/mixed/high-contrast menus request no spacer at all.
unsafe fn menu_spacer(
    geometry: crate::layout::MenuBitmapGeometry,
    bitmaps: &mut Vec<HBITMAP>,
    spacer: &mut Option<HBITMAP>,
) -> Option<HBITMAP> {
    if geometry.height <= geometry.icon {
        return None;
    }
    if spacer.is_none() {
        *spacer = views::dib(geometry.icon, geometry.height)
            .map(|(b, _)| b)
            .inspect(|&b| bitmaps.push(b));
    }
    *spacer
}

/// Attaching a bitmap does not write command IDs, check marks or state.
unsafe fn attach_menu_bitmap(menu: HMENU, pos: u32, b: HBITMAP) {
    let mii = MENUITEMINFOW {
        cbSize: size_of::<MENUITEMINFOW>() as u32,
        fMask: MIIM_BITMAP,
        hbmpItem: b,
        ..Default::default()
    };
    let _ = SetMenuItemInfoW(menu, pos, true, &mii);
}

/// Measure the system's menu font, not Filebox's content font. USER32 will
/// still grow each native row for its own text metrics and accessibility.
unsafe fn menu_line_height(dpi: u32) -> i32 {
    use windows::Win32::Graphics::Gdi::{CreateFontIndirectW, GetTextMetricsW, TEXTMETRICW};
    use windows::Win32::UI::HiDpi::SystemParametersInfoForDpi;
    let mut ncm = NONCLIENTMETRICSW {
        cbSize: size_of::<NONCLIENTMETRICSW>() as u32,
        ..Default::default()
    };
    if SystemParametersInfoForDpi(
        SPI_GETNONCLIENTMETRICS.0,
        ncm.cbSize,
        Some(&mut ncm as *mut _ as *mut c_void),
        0,
        dpi,
    )
    .is_err()
    {
        return 0;
    }
    let font = CreateFontIndirectW(&ncm.lfMenuFont);
    if font.is_invalid() {
        return 0;
    }
    let dc = CreateCompatibleDC(None);
    if dc.is_invalid() {
        let _ = DeleteObject(font.into());
        return 0;
    }
    let old = SelectObject(dc, font.into());
    let mut tm = TEXTMETRICW::default();
    let line = if GetTextMetricsW(dc, &mut tm).as_bool() {
        tm.tmHeight + tm.tmExternalLeading
    } else {
        0
    };
    SelectObject(dc, old);
    let _ = DeleteDC(dc);
    let _ = DeleteObject(font.into());
    line
}

/// Shows `entries` as a popup at screen point (x, y) and returns the picked entry's id (None when dismissed).
/// This menu contains only Filebox commands. The mixed Shell path above keeps
/// native bitmap sizing; high contrast also keeps native spacing.
pub(crate) unsafe fn pick_entries(
    app: *mut App,
    entries: &[Entry],
    x: i32,
    y: i32,
) -> Option<usize> {
    let owner = (*app).hwnd;
    if (*app).active_menu.is_none()
        && let Some(picked) = crate::owned_menu::show_entries(
            owner,
            POINT { x, y },
            owned_menu_density(app),
            &(*app).theme,
            entries,
            |menu| track(menu, owner, x, y),
        )
    {
        return picked.checked_sub(fm_core::menu::OWN_FIRST as usize);
    }
    let mut bitmaps = Vec::new();
    let dpi = theme::point_dpi(POINT { x, y }, owner);
    let geometry = owned_menu_geometry(app, dpi);
    let menu = build_menu_with_geometry(
        entries,
        &mut bitmaps,
        geometry,
        dpi,
        theme::menu_line_icons(),
        &mut None,
    );
    let picked = track(menu, owner, x, y);
    let _ = DestroyMenu(menu);
    for b in bitmaps {
        let _ = DeleteObject(b.into());
    }
    picked.checked_sub(fm_core::menu::OWN_FIRST as usize)
}

/// A 16 DIP glyph centered in an optionally padded native menu bitmap.
/// Draw only within the original icon square; the padding stays transparent.
unsafe fn glyph_at(
    glyph: u16,
    line: u32,
    dpi: u32,
    line_icons: bool,
    geometry: crate::layout::MenuBitmapGeometry,
) -> Option<HBITMAP> {
    let size = geometry.icon;
    let (bmp, bits) = views::dib(size, geometry.height)?;
    let color = if theme::menus_dark() {
        0x00FF_FFFF
    } else {
        GetSysColor(COLOR_MENUTEXT)
    };
    let icon_bytes = (size * size * 4) as usize;
    let icon_bits = bits.add((geometry.top * size * 4) as usize);
    if line_icons
        && crate::line_icons::raster_menu(
            line,
            size,
            std::slice::from_raw_parts_mut(icon_bits, icon_bytes),
            color,
        )
    {
        return Some(bmp);
    }
    let dc = CreateCompatibleDC(None);
    let old = SelectObject(dc, bmp.into());
    let font = theme::icon_font(dpi, 14);
    let old_font = SelectObject(dc, font.into());
    SetBkMode(dc, TRANSPARENT);
    SetTextColor(dc, COLORREF(0x00FF_FFFF));
    let mut text = [glyph];
    let mut r = RECT {
        left: 0,
        top: geometry.top,
        right: size,
        bottom: geometry.top + size,
    };
    let flags = DT_CENTER | DT_VCENTER | DT_SINGLELINE;
    DrawTextW(
        dc,
        &mut text,
        &mut r,
        if geometry.height == size {
            flags | DT_NOCLIP
        } else {
            flags
        },
    );
    let _ = GdiFlush();
    SelectObject(dc, old_font);
    let _ = DeleteObject(font.into());
    SelectObject(dc, old);
    let _ = DeleteDC(dc);
    // Font fallback uses the same menu text color as the outline renderer.
    let (cr, cg, cb) = (color & 0xFF, (color >> 8) & 0xFF, (color >> 16) & 0xFF);
    let px = std::slice::from_raw_parts_mut(icon_bits, icon_bytes);
    for p in px.as_chunks_mut::<4>().0 {
        let a = p[0].max(p[1]).max(p[2]) as u32;
        p[0] = (cb * a / 255) as u8;
        p[1] = (cg * a / 255) as u8;
        p[2] = (cr * a / 255) as u8;
        p[3] = a as u8;
    }
    Some(bmp)
}

/// A crumb's subfolders, listed by a worker: (display name, absolute PIDL), or None when the folder failed.
pub(crate) struct CrumbItems {
    token: u64,
    generation: u64,
    at: POINT,
    keyboard: bool,
    items: Option<Vec<(String, Pidl)>>,
}

/// The newest dropdown request: an older listing that arrives late is dropped.
static CRUMB_TOKEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Breadcrumb chevron: the subfolders of crumb `index` (`breadcrumb::ROOT`: the desktop's places, as Explorer's
/// leftmost chevron), listed off the UI thread: This PC, a network or a dead share can take seconds.
/// `at`: the screen point of a keyboard-opened menu (which beeps when the crumb has no dropdown); else the cursor.
pub(crate) unsafe fn crumb_dropdown(app: *mut App, index: usize, at: Option<POINT>) {
    let pidl = if index == breadcrumb::ROOT {
        ShellFolder::desktop().ok().map(|d| d.pidl)
    } else {
        cur(app).crumbs.get(index).and_then(|c| c.pidl.clone())
    };
    // Archive and search crumbs have no shell folder behind them.
    let Some(pidl) = pidl else {
        if at.is_some() {
            let _ = MessageBeep(MB_OK);
        }
        return;
    };
    let mut pt = POINT::default();
    let _ = GetCursorPos(&mut pt);
    let at_pt = at.unwrap_or(pt);
    let token = CRUMB_TOKEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
    let (hwnd, generation, keyboard) = ((*app).hwnd.0 as isize, (*app).generation, at.is_some());
    let show = ((*app).profile.show_hidden, (*app).profile.show_protected);
    std::thread::spawn(move || {
        background_priority();
        let _com = ComInit::mta();
        let items = ShellFolder::from_pidl(&pidl).ok().and_then(|folder| {
            let items = crumb_folders(&folder, show)?;
            Some(items.iter().map(|it| (it.display_name(), folder.child_pidl(it))).collect())
        });
        let _ = CRUMB_ITEMS.post(
            hwnd,
            WM_CRUMB_ITEMS,
            CrumbItems {
                token,
                generation,
                at: at_pt,
                keyboard,
                items,
            },
        );
    });
}

/// The subfolders a breadcrumb's drop-down lists: those the list shows under the two settings `show` (hidden,
/// protected), in the folder's order, at most 500.
fn crumb_folders(folder: &ShellFolder, show: (bool, bool)) -> Option<Vec<ShellItem>> {
    let mut items = folder.subfolders_up_to(2000).ok()?;
    items.retain(|i| i.is_folder() && i.is_shown(show.0, show.1));
    fm_core::folder::stable_sort_by(&mut items, |a, b| folder.compare(0, a, b));
    // shortcut: a menu past a few hundred entries is unusable anyway; a scrolling flyout would replace it
    items.truncate(500);
    Some(items)
}

/// Listed dropdowns, for WM_CRUMB_ITEMS.
pub(crate) static CRUMB_ITEMS: crate::mailbox::Mailbox<CrumbItems> = crate::mailbox::Mailbox::new();

/// A dropdown's listing is in: shown unless a newer one was asked for, the tab navigated, or the window lost the
/// foreground meanwhile.
pub(crate) unsafe fn on_crumb_items(app: *mut App, done: CrumbItems) {
    let current = done.token == CRUMB_TOKEN.load(std::sync::atomic::Ordering::Relaxed)
        && done.generation == (*app).generation;
    if !current || GetForegroundWindow() != (*app).hwnd {
        return;
    }
    let items = done.items.unwrap_or_default();
    if items.is_empty() {
        if done.keyboard {
            let _ = MessageBeep(MB_OK);
        }
        return;
    }
    let entries: Vec<(usize, String)> =
        items.iter().enumerate().map(|(i, (name, _))| (i + 1, name.clone())).collect();
    let picked = popup(app, &entries, &[], done.at.x, done.at.y);
    if let Some((_, pidl)) = picked.checked_sub(1).and_then(|i| items.get(i)) {
        go(app, Target::Pidl(pidl.clone()), nav::History::Push);
    }
}

pub(crate) unsafe fn more_menu(app: *mut App) {
    // --register registers the installed copy, whichever copy runs this menu.
    let exe = fm_core::install::default_dir().join("filebox.exe");
    let reg = if register::is_registered(
        &fm_core::install::classes(&fm_core::install::reg_base()),
        &exe,
    ) {
        (
            CMD_UNREGISTER as usize,
            tr("menu.more.unregister").to_string(),
        )
    } else {
        (CMD_REGISTER as usize, tr("menu.more.register").to_string())
    };
    let mut entries = vec![
        (
            CMD_SELECT_ALL as usize,
            hinted("menu.more.select_all", "Ctrl+A"),
        ),
        (
            CMD_SELECT_NONE as usize,
            tr("menu.more.select_none").to_string(),
        ),
        (CMD_INVERT as usize, hinted("menu.more.invert", "Ctrl+I")),
        (CMD_KEEP_ONE as usize, tr("menu.more.keep_one").to_string()),
        (
            CMD_PROPERTIES as usize,
            hinted("menu.more.properties", "Alt+Enter"),
        ),
        (0, String::new()),
        (
            CMD_FIND_DUPS as usize,
            tr("menu.more.find_dups").to_string(),
        ),
        (
            CMD_DISK_USAGE as usize,
            tr("menu.more.disk_usage").to_string(),
        ),
        (
            CMD_FOLDER_TREE as usize,
            tr("menu.view.folder_tree").to_string(),
        ),
        (0, String::new()),
        (CMD_PIN as usize, hinted("menu.more.pin_home", "Ctrl+D")),
        (
            CMD_EXPLORER as usize,
            hinted("menu.more.open_explorer", "Ctrl+Shift+E"),
        ),
        reg,
        (CMD_INSTALL as usize, tr("menu.more.install").to_string()),
        (
            CMD_UNINSTALL as usize,
            tr("menu.more.uninstall").to_string(),
        ),
        (
            CMD_SETTINGS as usize,
            tr("menu.more.folder_options").to_string(),
        ),
        (0, String::new()),
        (CMD_ABOUT as usize, tr("menu.more.about").to_string()),
    ];
    // Left out where they cannot run, as a menu entry cannot be greyed here.
    let (find, keep) = (crate::dups::can_start(app), crate::dups::showing(app));
    entries.retain(|e| {
        (e.0 != CMD_FIND_DUPS as usize || find) && (e.0 != CMD_KEEP_ONE as usize || keep)
    });
    // Only in dual mode, as a menu entry cannot be greyed here.
    if crate::dual::on(app).is_some() {
        let at = entries
            .iter()
            .position(|e| e.0 == CMD_FOLDER_TREE as usize)
            .unwrap_or(entries.len());
        let pane = [
            (
                CMD_COPY_TO_OTHER as usize,
                hinted("menu.more.copy_to_other", "Shift+F5"),
            ),
            (
                CMD_MOVE_TO_OTHER as usize,
                hinted("menu.more.move_to_other", "Shift+F7"),
            ),
            (
                CMD_SWAP_PANES as usize,
                tr("menu.more.swap_panes").to_string(),
            ),
        ];
        entries.splice(at..at, pane);
    }
    // Left out where it cannot run, as a menu entry cannot be greyed here.
    if !crate::usage::can_start(app) {
        entries.retain(|e| e.0 != CMD_DISK_USAGE as usize);
    }
    // The open Recycle Bin's whole contents; left out elsewhere, as a menu entry cannot be greyed here.
    if list::bin_has_items(app) {
        entries.insert(
            4,
            (
                CMD_RESTORE_ALL as usize,
                tr("menu.more.restore_all").to_string(),
            ),
        );
    }
    // Left out without two or more items it can rename, as an entry cannot be greyed here.
    if list::several_to_rename(app).is_some() {
        entries.insert(
            4,
            (
                CMD_RENAME_SEVERAL as usize,
                hinted("menu.more.rename_several", "Shift+F2"),
            ),
        );
    }
    // Left out without a selected file in a file system folder, as an entry cannot be greyed here.
    if crate::own_cols::can_copy(app) {
        entries.insert(
            4,
            (
                CMD_COPY_SHA256 as usize,
                tr("menu.more.copy_sha256").to_string(),
            ),
        );
    }
    // Left out without a selection that can carry tags (or, for Remove, has some), as an entry cannot be greyed here.
    if crate::tags::selection(app).is_some() {
        if crate::tags::can_remove(app) {
            entries.insert(
                4,
                (
                    CMD_REMOVE_TAGS as usize,
                    tr("menu.more.remove_tags").to_string(),
                ),
            );
        }
        entries.insert(
            4,
            (CMD_TAGS as usize, hinted("menu.more.tags", "Ctrl+Shift+T")),
        );
    }
    // A menu entry cannot be greyed here: with nothing to undo it is left out.
    if (*app).undo.can_undo() {
        entries.insert(0, (CMD_UNDO as usize, hinted("menu.more.undo", "Ctrl+Z")));
    }
    // The keyboard's way to the update notice: Update now, or the release page.
    if let Some(v) = UPDATE.get() {
        match crate::notice() {
            crate::Notice::Install => entries.push((
                CMD_UPDATE as usize,
                trf("menu.more.update_install", &[("version", v)]),
            )),
            crate::Notice::Page | crate::Notice::Failed(_) => entries.push((
                CMD_UPDATE as usize,
                trf("menu.more.update", &[("version", v)]),
            )),
            crate::Notice::Installing | crate::Notice::Installed => {}
        }
    }
    // Quick access: profile bookmarks, then cloud-sync roots.
    let quick: Vec<(String, String)> = (*app)
        .profile
        .bookmarks
        .iter()
        .chain(CLOUD.get().into_iter().flatten())
        .cloned()
        .collect();
    if !quick.is_empty() {
        entries.push((0, String::new()));
        entries.push((HEADING, tr("menu.more.quick_access").to_string()));
        entries.extend(quick.iter().enumerate().map(|(i, (label, _))| (QUICK + i, label.clone())));
    }
    let r = toolbar::button_rect((*app).cmdbar, CMD_MORE).unwrap_or_default();
    let tree_on = if (*app).session.show_tree && panes::navigation_visible(app) {
        &[CMD_FOLDER_TREE as usize][..]
    } else {
        &[]
    };
    let keyboard = toolbar::is_by_key();
    let overflow = toolbar::overflow_entries((*app).cmdbar);
    // Keep the pre-existing More commands and their order. Overflow is a
    // projection of the toolbar's live semantic commands; native menus own
    // their keyboard/accessibility/checked/disabled presentation.
    let mut menu: Vec<Entry> = overflow
        .iter()
        .map(|b| {
            if b.cmd == 0 {
                Entry::sep()
            } else {
                Entry {
                    checked: b.checked,
                    ..Entry::new(b.cmd as usize, &b.text, b.glyph).enabled(b.enabled)
                }
            }
        })
        .collect();
    if !menu.is_empty() {
        menu.push(Entry::sep());
    }
    menu.extend(entries.into_iter().map(|(id, text)| match id {
        0 => Entry::sep(),
        // A safe, non-command ID for the disabled quick-access heading.
        HEADING => Entry::new(QUICK - 1, &text, 0).enabled(false),
        id => Entry {
            checked: tree_on.contains(&id),
            ..Entry::new(id, &text, 0)
        },
    }));
    let identity = ((*app).active, (*app).generation, (*app).list);
    let Some(picked) = pick_entries(app, &menu, crate::rtl::menu_x(&r), r.bottom) else {
        return;
    };
    if let Some(item) = overflow.iter().find(|b| b.cmd != 0 && b.cmd as usize == picked) {
        // The native menu pumps messages. Never send a file command to a
        // different active tab or reuse a stale enabled state after that loop.
        if identity != ((*app).active, (*app).generation, (*app).list)
            || !item.enabled
            || !toolbar::command_enabled((*app).cmdbar, item.cmd)
        {
            return;
        }
        if keyboard {
            toolbar::by_key(|| on_command(app, item.cmd));
        } else {
            on_command(app, item.cmd);
        }
    } else if let Some((_, target)) = picked.checked_sub(QUICK).and_then(|i| quick.get(i)) {
        go(app, Target::Name(target.clone()), nav::History::Push);
    } else if picked != QUICK - 1 && picked != 0 {
        on_command(app, picked as u16);
    }
}

/// --register / --unregister and the More menu: make filebox the default file manager (journaled in the install
/// folder's takeover.txt) or give folders back to Windows Explorer. Confirms unless `quiet`, reports, and like
/// install_flow offers (or with `quiet` runs) the rollback of a failed take-over.
/// Without `confirm` (the setup window has asked) there is no question and only a failure is reported.
pub(crate) unsafe fn register_flow(
    owner: Option<HWND>,
    unregister: bool,
    confirm: bool,
    quiet: bool,
) -> InstallOutcome {
    use fm_core::install;
    let (dir, base) = (install::default_dir(), install::reg_base());
    // Giving back needs no exe; taking over registers the installed copy only.
    let exe = match install::registered_exe(&dir) {
        Ok(exe) => exe,
        Err(_) if unregister => std::path::PathBuf::new(),
        Err(e) => {
            if !quiet {
                let t = HSTRING::from(e.message());
                MessageBoxW(
                    owner,
                    PCWSTR(t.as_ptr()),
                    fm_core::PRODUCT_NAME_W,
                    crate::rtl::message_box() | MB_OK | MB_ICONERROR,
                );
            }
            return InstallOutcome::Failed;
        }
    };
    if confirm && !quiet {
        let question = if unregister {
            tr("dlg.register.stop").to_string()
        } else {
            trf(
                "dlg.register.start",
                &[("plan", &install::takeover_plan(&base, &exe))],
            )
        };
        let q = HSTRING::from(question);
        if MessageBoxW(
            owner,
            PCWSTR(q.as_ptr()),
            fm_core::PRODUCT_NAME_W,
            crate::rtl::message_box() | MB_YESNO | MB_ICONQUESTION,
        ) != IDYES
        {
            return InstallOutcome::Cancelled;
        }
    }
    // The desktop helper is part of taking over; a test base (FILEBOX_REG_BASE) leaves the real one alone.
    let real = base == install::REAL_REG_BASE;
    let (report, outcome) = if unregister {
        let _ = real && crate::desktop::stop();
        match install::give_back(&dir, &base) {
            Ok(s) => (
                Some((
                    format!("{}\n\n{s}", tr("dlg.register.stopped")),
                    MB_ICONINFORMATION,
                )),
                InstallOutcome::Done,
            ),
            Err(e) => (
                Some((
                    trf("err.registry", &[("error", &e.message())]),
                    MB_ICONERROR,
                )),
                InstallOutcome::Failed,
            ),
        }
    } else {
        match install::take_over(&dir, &base, &exe) {
            Ok(s) => {
                if real {
                    let _ = std::process::Command::new(&exe).arg("--desktop").spawn();
                }
                (
                    Some((
                        format!("{}\n\n{s}", tr("dlg.register.started")),
                        MB_ICONINFORMATION,
                    )),
                    InstallOutcome::Done,
                )
            }
            Err(f) if !f.rollback.is_empty() => {
                if quiet {
                    let _ = f.rollback.run();
                } else {
                    offer_rollback(owner, &f.error, f.rollback, &dir);
                }
                (None, InstallOutcome::Failed)
            }
            Err(f) => (
                Some((
                    trf("err.registry", &[("error", &f.error.message())]),
                    MB_ICONERROR,
                )),
                InstallOutcome::Failed,
            ),
        }
    };
    if let Some((text, icon)) =
        report.filter(|(_, icon)| !quiet && (confirm || *icon == MB_ICONERROR))
    {
        let t = HSTRING::from(text);
        MessageBoxW(
            owner,
            PCWSTR(t.as_ptr()),
            fm_core::PRODUCT_NAME_W,
            crate::rtl::message_box() | MB_OK | icon,
        );
    }
    outcome
}

pub(crate) enum InstallOutcome {
    Done,
    Cancelled,
    Failed,
}

/// --install / --uninstall and the More menu: optionally confirm (listing what changes), run, report. A failed
/// install offers to roll back what it changed. Without `confirm` (the setup window has asked) there is no question and
/// only a failure is reported. `quiet` (a package manager's `--quiet`): no dialog at all, a failed
/// install rolls back, the outcome is the only report.
pub(crate) unsafe fn install_flow(
    owner: Option<HWND>,
    uninstall: bool,
    confirm: bool,
    quiet: bool,
    check_updates: Option<bool>,
) -> InstallOutcome {
    use fm_core::install;
    use fm_core::update::{Setup, setup};
    let dir = install::default_dir();
    let base = install::reg_base();
    let decided = setup(check_updates, quiet, install::is_installed(&dir));
    let mut answer = match decided {
        Setup::Set(on) if !uninstall => Some(on),
        _ => None,
    };
    if confirm && !quiet {
        let question = if uninstall {
            let listed = install::recorded(&dir);
            let listed = if listed.is_empty() {
                tr("dlg.uninstall.nothing").to_string()
            } else {
                listed.join("\n")
            };
            trf(
                "dlg.uninstall.confirm",
                &[("record", &dir.join("install.txt").display()), ("listed", &listed)],
            )
        } else {
            trf(
                "dlg.install.confirm",
                &[("plan", &install::plan(&dir, &base))],
            )
        };
        // A standalone install changes no association any more: an ordinary question, Yes by default.
        let confirmed = if uninstall {
            let q = HSTRING::from(question);
            MessageBoxW(
                owner,
                PCWSTR(q.as_ptr()),
                fm_core::PRODUCT_NAME_W,
                crate::rtl::message_box() | MB_YESNO | MB_ICONQUESTION,
            ) == IDYES
        } else {
            let asked = install_question(owner, &question, decided == Setup::Ask);
            if decided == Setup::Ask {
                answer = asked;
            }
            asked.is_some()
        };
        if !confirmed {
            return InstallOutcome::Cancelled;
        }
    }
    // A running desktop helper holds the installed exe: close it before replacing or removing it, and start it
    // again afterwards. A test base (FILEBOX_REG_BASE) leaves the real helper alone.
    let real = base == install::REAL_REG_BASE;
    let helper_was_running = real && crate::desktop::stop();
    // The icons view may hold the installed exe too; it is opt-in, so it is not started again afterwards.
    let _ = real && crate::desktop_icons::stop();
    let r = if uninstall {
        install::uninstall(&dir, &base).map_err(|e| (e, None))
    } else {
        install::install(&dir, &base).map_err(|f| (f.error, Some(f.rollback)))
    };
    let (report, outcome) = match r {
        Ok(s) => {
            if let Some(on) = answer {
                save_check_updates(on);
            }
            (Some((s, MB_ICONINFORMATION)), InstallOutcome::Done)
        }
        Err((e, Some(rollback))) if !rollback.is_empty() => {
            if quiet {
                let _ = rollback.run();
            } else {
                offer_rollback(owner, &e, rollback, &dir);
            }
            (None, InstallOutcome::Failed)
        }
        Err((e, _)) => {
            let key = if uninstall {
                "err.uninstall"
            } else {
                "err.install"
            };
            (
                Some((trf(key, &[("error", &e.message())]), MB_ICONERROR)),
                InstallOutcome::Failed,
            )
        }
    };
    // A standalone install starts no helper (that is --register's); one that was running comes back after an update or
    // a failure, on whichever copy is in place, but not after an uninstall.
    let restart = helper_was_running && !(uninstall && matches!(outcome, InstallOutcome::Done));
    let exe = dir.join(fm_core::PRODUCT_EXE);
    if restart && exe.is_file() {
        // From the install folder: started in Update now's folder, it would keep that folder from being deleted.
        let _ = std::process::Command::new(exe).arg("--desktop").current_dir(&dir).spawn();
    }
    if let Some((text, icon)) =
        report.filter(|(_, icon)| !quiet && (confirm || *icon == MB_ICONERROR))
    {
        let t = HSTRING::from(text);
        MessageBoxW(
            owner,
            PCWSTR(t.as_ptr()),
            fm_core::PRODUCT_NAME_W,
            crate::rtl::message_box() | MB_OK | icon,
        );
    }
    outcome
}

/// The install question, Yes by default; with `check_box`, also "Look for new versions", unchecked, so Enter never
/// turns the check on. None when not confirmed, else whether the box was checked.
unsafe fn install_question(owner: Option<HWND>, text: &str, check_box: bool) -> Option<bool> {
    let (content, check) = (
        HSTRING::from(text),
        HSTRING::from(tr("dlg.install.check_updates")),
    );
    let config = TASKDIALOGCONFIG {
        cbSize: size_of::<TASKDIALOGCONFIG>() as u32,
        hwndParent: owner.unwrap_or_default(),
        dwFlags: TDF_ALLOW_DIALOG_CANCELLATION | crate::rtl::task_dialog(),
        dwCommonButtons: TDCBF_YES_BUTTON | TDCBF_NO_BUTTON,
        pszWindowTitle: fm_core::PRODUCT_NAME_W,
        pszContent: PCWSTR(content.as_ptr()),
        nDefaultButton: IDYES.0,
        pszVerificationText: if check_box {
            PCWSTR(check.as_ptr())
        } else {
            PCWSTR::null()
        },
        ..Default::default()
    };
    let (mut picked, mut checked) = (0, windows::core::BOOL(0));
    if TaskDialogIndirect(&config, Some(&mut picked), None, Some(&mut checked)).is_ok() {
        return (picked == IDYES.0).then_some(checked.as_bool());
    }
    // Without the task dialog: the plain question, and the check stays off.
    (MessageBoxW(
        owner,
        PCWSTR(content.as_ptr()),
        fm_core::PRODUCT_NAME_W,
        crate::rtl::message_box() | MB_YESNO | MB_ICONQUESTION,
    ) == IDYES)
        .then_some(false)
}

/// The install question's answer, into the profile filebox starts with. A first install writes the default files
/// first, as the first start would, so that profile is whole.
unsafe fn save_check_updates(on: bool) {
    let dir = settings::dir();
    Settings::ensure_files(&dir);
    crate::views::save_profile_key(
        &Settings::load_from(&dir).active_profile().name,
        "check_updates",
        &on.to_string(),
    );
}

/// After a failed install: Roll back (the default) or Keep changes, then report the roll back.
unsafe fn offer_rollback(
    owner: Option<HWND>,
    error: &windows::core::Error,
    rollback: fm_core::install::Rollback,
    dir: &std::path::Path,
) {
    const ROLL_BACK: i32 = 100;
    let content = HSTRING::from(trf("dlg.rollback.content", &[("error", &error.message())]));
    let (roll_text, keep_text, title) = (
        HSTRING::from(tr("dlg.rollback.roll_back")),
        HSTRING::from(tr("dlg.rollback.keep")),
        HSTRING::from(tr("dlg.rollback.title")),
    );
    let buttons = [
        TASKDIALOG_BUTTON {
            nButtonID: ROLL_BACK,
            pszButtonText: PCWSTR(roll_text.as_ptr()),
        },
        TASKDIALOG_BUTTON {
            nButtonID: 101,
            pszButtonText: PCWSTR(keep_text.as_ptr()),
        },
    ];
    let config = TASKDIALOGCONFIG {
        cbSize: size_of::<TASKDIALOGCONFIG>() as u32,
        hwndParent: owner.unwrap_or_default(),
        dwFlags: TDF_USE_COMMAND_LINKS | crate::rtl::task_dialog(),
        pszWindowTitle: fm_core::PRODUCT_NAME_W,
        Anonymous1: TASKDIALOGCONFIG_0 {
            pszMainIcon: TD_WARNING_ICON,
        },
        pszMainInstruction: PCWSTR(title.as_ptr()),
        pszContent: PCWSTR(content.as_ptr()),
        cButtons: buttons.len() as u32,
        pButtons: buttons.as_ptr(),
        nDefaultButton: ROLL_BACK,
        ..Default::default()
    };
    let mut picked = 0;
    let roll_back = if TaskDialogIndirect(&config, Some(&mut picked), None, None).is_ok() {
        picked == ROLL_BACK
    } else {
        let q = HSTRING::from(trf("dlg.rollback.question", &[("error", &error.message())]));
        MessageBoxW(
            owner,
            PCWSTR(q.as_ptr()),
            fm_core::PRODUCT_NAME_W,
            crate::rtl::message_box() | MB_YESNO | MB_ICONWARNING,
        ) == IDYES
    };
    if roll_back {
        let (text, icon) = match rollback.run() {
            Ok(s) => (s, MB_ICONINFORMATION),
            Err(e) => (e.message(), MB_ICONERROR),
        };
        let t = HSTRING::from(text);
        MessageBoxW(
            owner,
            PCWSTR(t.as_ptr()),
            fm_core::PRODUCT_NAME_W,
            crate::rtl::message_box() | MB_OK | icon,
        );
    } else {
        rollback.commit(dir);
    }
}

/// --import-explorer: copies Windows Explorer's settings (read only) into the profile's keys in settings.ini,
/// after a dated backup, and reports what was imported and skipped (unless `quiet`). True unless writing failed.
pub(crate) unsafe fn import_explorer_flow(
    profile: Option<&str>,
    overwrite: bool,
    quiet: bool,
) -> bool {
    use fm_core::import_explorer as ie;
    let dir = settings::dir();
    Settings::ensure_files(&dir);
    let s = Settings::load_from(&dir);
    let p = profile
        .and_then(|n| s.profiles.iter().find(|p| p.name == n))
        .unwrap_or_else(|| s.active_profile());
    let mapped = ie::map(&ie::read());
    let found = mapped.len();
    let (write, skip) = ie::decide(p, mapped, overwrite);
    let ini = dir.join("settings.ini");
    let t = windows::Win32::System::SystemInformation::GetLocalTime();
    let day = format!(
        "settings.ini.bak-{:04}-{:02}-{:02}",
        t.wYear, t.wMonth, t.wDay
    );
    // Never reuse an existing backup: it may predate values set by hand since.
    let bak = (1..u32::MAX)
        .map(|n| {
            dir.join(if n == 1 {
                day.clone()
            } else {
                format!("{day}-{n}")
            })
        })
        .find(|b| !b.exists());
    let ok = write.is_empty()
        || bak.as_ref().is_some_and(|b| {
            std::fs::copy(&ini, b).is_ok() && views::try_save_profile_keys(&p.name, &write).is_ok()
        });
    let list = |v: Vec<String>| {
        if v.is_empty() {
            format!("  {}", tr("dlg.import.none"))
        } else {
            v.join("\n")
        }
    };
    let text = if !ok {
        trf("dlg.import.failed", &[("path", &ini.display())])
    } else {
        let backup = match bak {
            Some(b) if !write.is_empty() => b.display().to_string(),
            _ => tr("dlg.import.not_needed").to_string(),
        };
        trf(
            "dlg.import.report",
            &[
                ("profile", &p.name),
                ("set", &write.len()),
                ("found", &found),
                (
                    "written",
                    &list(write.iter().map(|(k, v)| format!("  {k} = {v}")).collect()),
                ),
                (
                    "skipped",
                    &list(skip.iter().map(|(k, why)| format!("  {k}: {}", tr(why))).collect()),
                ),
                ("backup", &backup),
            ],
        )
    };
    if !quiet {
        let h = HSTRING::from(text);
        MessageBoxW(
            None,
            PCWSTR(h.as_ptr()),
            fm_core::PRODUCT_NAME_W,
            crate::rtl::message_box() | MB_OK | if ok { MB_ICONINFORMATION } else { MB_ICONERROR },
        );
    }
    ok
}

pub(crate) unsafe fn about(app: *mut App) {
    // While a Windows contrast theme is on, its colors are in use, not the named theme's.
    let theme = if (*app).theme.contrast.is_some() {
        tr("dlg.about.contrast")
    } else {
        (*app).theme.name.as_str()
    };
    let text = trf(
        "dlg.about",
        &[
            ("version", &env!("CARGO_PKG_VERSION")),
            ("profile", &(*app).profile.name),
            ("theme", &theme),
            ("dir", &settings::dir().display()),
        ],
    );
    let h = HSTRING::from(text);
    MessageBoxW(
        Some((*app).hwnd),
        PCWSTR(h.as_ptr()),
        fm_core::PRODUCT_NAME_W,
        crate::rtl::message_box() | MB_OK | MB_ICONINFORMATION,
    );
}

// ---- palette, terminal, status -----------------------------------------------------------------

/// The palette row that opens "Rename several" (no folder parses as this).
const RENAME_SEVERAL: &str = "::filebox-rename-several";
const COPY_SHA256: &str = "::filebox-copy-sha256";
const TAGS: &str = "::filebox-tags";
/// A palette entry that runs a command: this, then the command's id.
const PALETTE_COMMAND: &str = "::filebox-command-";
/// The dual pane's compare and sync commands the palette offers while dual pane is on.
const PALETTE_DUAL: [(&str, u16); 4] = [
    ("menu.view.compare", CMD_COMPARE),
    ("menu.view.sync", CMD_SYNC),
    ("menu.view.differences_only", CMD_DIFFERENCES_ONLY),
    ("menu.view.compare_content", CMD_COMPARE_CONTENT),
];

pub(crate) unsafe fn open_palette(app: *mut App) {
    let a = &mut *app;
    // A recent place is its address, except a `::{GUID}` or `shell:` one, which is shown by the folder's name.
    let mut c: Vec<Candidate> = a
        .recent
        .items()
        .iter()
        .map(|r| Candidate {
            text: nav::shown_name(r),
            target: r.clone(),
        })
        .collect();
    let pairs = a.profile.bookmarks.iter().chain(CLOUD.get().into_iter().flatten());
    c.extend(pairs.map(|(label, target)| Candidate {
        text: label.clone(),
        target: target.clone(),
    }));
    if let Some(l) = listing(app) {
        c.extend(l.items.iter().filter(|i| i.is_folder()).map(|i| Candidate {
            text: i.display_name(),
            target: i.parsing_name(),
        }));
    }
    // The palette's commands: a `::` target shows no address beside it, and is no place to go.
    if list::several_to_rename(app).is_some() {
        c.insert(
            0,
            Candidate {
                text: tr("menu.more.rename_several").to_string(),
                target: RENAME_SEVERAL.into(),
            },
        );
    }
    if crate::dups::can_start(app) {
        c.push(Candidate {
            text: tr("menu.more.find_dups").to_string(),
            target: crate::dups::PALETTE.to_string(),
        });
    }
    if crate::own_cols::can_copy(app) {
        c.push(Candidate {
            text: tr("menu.more.copy_sha256").to_string(),
            target: COPY_SHA256.into(),
        });
    }
    if crate::tags::selection(app).is_some() {
        c.push(Candidate {
            text: tr("menu.more.tags").to_string(),
            target: TAGS.into(),
        });
    }
    if crate::usage::can_start(app) {
        c.push(Candidate {
            text: tr("menu.more.disk_usage").to_string(),
            target: crate::usage::PALETTE.to_string(),
        });
    }
    if crate::dual::on(app).is_some() {
        for (key, cmd) in PALETTE_DUAL {
            c.push(Candidate {
                text: tr(key).to_string(),
                target: format!("{PALETTE_COMMAND}{cmd}"),
            });
        }
    }
    palette::close(a.palette);
    if let Ok(p) = palette::open(a.hwnd, ID_PALETTE, c, &a.theme, a.font) {
        a.palette = p;
    }
}

pub(crate) unsafe fn on_palette(app: *mut App, hdr: &NMHDR) {
    let picked = if hdr.code == palette::PN_PICK {
        palette::picked(hdr.hwndFrom)
    } else {
        None
    };
    if picked.as_deref() == Some(RENAME_SEVERAL) {
        let _ = SetFocus(Some(ui::view_hwnd(app)));
        return list::rename_several(app);
    }
    if picked.as_deref() == Some(COPY_SHA256) {
        let _ = SetFocus(Some(ui::view_hwnd(app)));
        return crate::own_cols::copy(app);
    }
    if picked.as_deref() == Some(TAGS) {
        let _ = SetFocus(Some(ui::view_hwnd(app)));
        return crate::tags::edit(app);
    }
    if let Some(cmd) = picked
        .as_deref()
        .and_then(|p| p.strip_prefix(PALETTE_COMMAND))
        .and_then(|c| c.parse::<u16>().ok())
    {
        let _ = SetFocus(Some(ui::view_hwnd(app)));
        let _ = PostMessageW(
            Some((*app).hwnd),
            WM_COMMAND,
            WPARAM(cmd as usize),
            LPARAM(0),
        );
        return;
    }
    if picked.as_deref() == Some(crate::dups::PALETTE) {
        crate::dups::start(app, (*app).active, true);
    } else if picked.as_deref() == Some(crate::usage::PALETTE) {
        crate::usage::start(app, true);
    } else if let Some(target) = picked {
        go(app, Target::Name(target), nav::History::Push);
    }
    let _ = SetFocus(Some(ui::view_hwnd(app)));
}

pub(crate) unsafe fn open_terminal(app: *mut App) {
    let Some(p) = listing(app).map(|l| l.folder.parsing_name.clone()).filter(|p| is_fs_path(p))
    else {
        let _ = MessageBeep(MB_OK);
        return;
    };
    let kind = (*app).profile.terminal;
    let hwnd = (*app).hwnd.0 as isize;
    // Snapshot the chosen profile and folder; activation can be slow.
    std::thread::spawn(move || {
        let _com = ComInit::sta();
        if let Err(error) = crate::terminal::open(std::path::Path::new(&p), kind) {
            crate::source::post_worker_error(
                hwnd,
                "terminal",
                trf(
                    "err.open",
                    &[("name", &crate::terminal::name(kind)), ("error", &error)],
                ),
            );
        }
    });
}

/// F11: the window covers its monitor without borders, or returns to its placement.
pub(crate) unsafe fn toggle_fullscreen(app: *mut App) {
    let hwnd = (*app).hwnd;
    if let Some((placement, style)) = (*app).fullscreen.take() {
        SetWindowLongPtrW(hwnd, GWL_STYLE, style);
        let _ = SetWindowPlacement(hwnd, &placement);
        let _ = SetWindowPos(
            hwnd,
            None,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_FRAMECHANGED,
        );
        return;
    }
    let mut placement = WINDOWPLACEMENT {
        length: size_of::<WINDOWPLACEMENT>() as u32,
        ..Default::default()
    };
    let mut mi = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if GetWindowPlacement(hwnd, &mut placement).is_err()
        || !GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut mi).as_bool()
    {
        return;
    }
    let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
    (*app).fullscreen = Some((placement, style));
    SetWindowLongPtrW(hwnd, GWL_STYLE, style & !(WS_OVERLAPPEDWINDOW.0 as isize));
    let r = mi.rcMonitor;
    let _ = SetWindowPos(
        hwnd,
        None,
        r.left,
        r.top,
        r.right - r.left,
        r.bottom - r.top,
        SWP_FRAMECHANGED | SWP_NOOWNERZORDER,
    );
}

/// The summed size of the selected files; None when it is not worth asking (see below) or no file has a size.
pub(crate) unsafe fn selected_bytes(app: *mut App, selected: usize) -> Option<u64> {
    // Remote folders are skipped: sizing up to 500 rows would stall on the network.
    match source(app) {
        Some(Source::Shell(l))
            if (1..=500).contains(&selected) && !is_remote(&l.folder.parsing_name) =>
        {
            let sizes: Vec<u64> = list::selected_indices((*app).list)
                .iter()
                .filter_map(|&i| l.items.get(i))
                .filter(|it| !it.is_folder())
                .filter_map(|it| it.size())
                .collect();
            (!sizes.is_empty()).then(|| sizes.iter().sum())
        }
        // The walk sized every result already.
        Some(Source::Search(s)) => {
            let sizes: Vec<u64> = list::selected_indices((*app).list)
                .iter()
                .filter_map(|&i| s.rows.get(i))
                .filter(|r| !r.is_folder)
                .filter_map(|r| r.bytes)
                .collect();
            (!sizes.is_empty()).then(|| sizes.iter().sum())
        }
        _ => None,
    }
}

/// The status bar's two view buttons: shown unless Home is, the one for the view in force marked.
pub(crate) unsafe fn sync_view_buttons(app: *mut App) {
    let active = match (*app).views.view {
        views::View::Details if !crate::column_browser::enabled(app) => Some(0),
        views::View::Icons => Some(1),
        _ => None,
    };
    // In Disk usage they switch between its list (Details) and its map (Large icons).
    let usage = crate::usage::view_button(app);
    let home = IsWindowVisible((*app).home).as_bool();
    if !home
        && usage.is_none()
        && (crate::column_browser::requested(app) || crate::dual::on(app).is_some())
    {
        statusbar::set_menu_buttons((*app).status, commands::sort_available(app));
    } else {
        statusbar::set_view_buttons((*app).status, !home, usage.unwrap_or(active));
    }
}

/// The status bar and the command bar's enabled states.
pub(crate) unsafe fn update_status(app: *mut App) {
    commands::update(app);
    // The title row's name and subtitle follow the same listing the status
    // bar counts; without this they lag a navigation behind it.
    invalidate_title(app);
    sync_view_buttons(app);
    let right = match UPDATE.get() {
        Some(v) => {
            let notice = match crate::notice() {
                crate::Notice::Install => trf("status.update.install", &[("version", v)]),
                crate::Notice::Installing => trf("status.update.running", &[("version", v)]),
                crate::Notice::Installed => trf("status.update.done", &[("version", v)]),
                crate::Notice::Page => trf("status.update", &[("version", v)]),
                crate::Notice::Failed(key) => trf(
                    "status.update.failed",
                    &[("version", v), ("reason", &tr(key))],
                ),
            };
            format!("{notice}  \u{b7}  {}", (*app).profile.name)
        }
        None => (*app).profile.name.clone(),
    };
    if let Some(l) = &cur(app).loading {
        // "Esc to stop" only where Esc stops it.
        let slow = if nav::stoppable(cur(app)) {
            "status.loading_slow"
        } else {
            "status.loading_named"
        };
        let left = if l.slow() {
            trf(slow, &[("name", &l.name)])
        } else {
            tr("status.loading").to_string()
        };
        return statusbar::set_text((*app).status, &left, &right);
    }
    let count = source(app).map_or(0, |s| s.len());
    let selected = SendMessageW((*app).list, LVM_GETSELECTEDCOUNT, None, None).0 as usize;
    let held = listing(app).map_or(0, |l| l.held.len());
    let mut left = statusbar::summary(count, held, selected, selected_bytes(app, selected));
    // The content heading is optional, but its useful context remains
    // available on the existing status strip when the heading is hidden.
    if !(*app).profile.show_folder_title
        && let Some(l) = listing(app)
    {
        if selected == 0
            && held == 0
            && let Some((folders, files)) = l.title_counts()
            && folders.saturating_add(files) == count as u64
        {
            left = title_stats(folders, files);
        }
        let density = l.presentation.density().unwrap_or_else(|| {
            crate::layout::Density::resolve(&(*app).profile.density, (*app).profile.compact_view)
        });
        if let Some(badge) = crate::presentation::viewbar::badge(
            l.presentation.view_auto() && !crate::column_browser::enabled(app),
            tr("tb.auto_view_label"),
            tr(crate::presentation::viewbar::density_label_key(density)),
        ) {
            left.push_str("  \u{b7}  ");
            left.push_str(&badge);
        }
    }
    if let Some(Source::Shell(l)) = source(app)
        && let Some(e) = &l.denied
    {
        left = trf("status.access_denied", &[("error", e)]);
    }
    if matches!(source(app), Some(Source::Shell(l)) if crate::places::is_network(&l.folder.parsing_name))
    {
        left = crate::places::status(&left, count);
    }
    if let Some(Source::Usage(u)) = source(app) {
        left = crate::usage::status(u);
    }
    if let Some(Source::Sftp(v)) = source(app)
        && v.hidden > 0
    {
        left = format!(
            "{left}  \u{b7}  {}",
            trf("status.sftp_hidden", &[("count", &v.hidden)])
        );
    }
    if let Some(Source::Search(s)) = source(app) {
        if s.dups.is_some() {
            left = crate::dups::status(&left, s);
        } else if s.running && s.rows.is_empty() {
            left = tr("status.searching").to_string();
        } else {
            left.push_str("  \u{b7}  ");
            left.push_str(tr(if s.running {
                "status.search_running"
            } else {
                match s.outcome {
                    Some(crate::source::SearchOutcome::Capped) => "status.search_capped",
                    Some(crate::source::SearchOutcome::Cancelled) => "status.search_cancelled",
                    Some(crate::source::SearchOutcome::Partial) => "status.search_partial",
                    _ => "status.search_done",
                }
            }));
        }
    }
    if let Some(v) = crate::verify::status() {
        left = format!("{left}  \u{b7}  {v}");
    }
    if let Some(c) = crate::compare_view::status(app) {
        left = format!("{left}  \u{b7}  {c}");
    }
    if let Some(r) = crate::dual::report(app) {
        left = format!("{left}  \u{b7}  {r}");
    }
    statusbar::set_text((*app).status, &left, &right);
}

#[cfg(test)]
#[path = "ui_tests.rs"]
mod tests;

/// The title row repaints: its name, count and Auto badge follow the
/// active tab and view state, which change without a resize.
pub(crate) unsafe fn invalidate_title(app: *mut App) {
    let a = &*app;
    if a.title_rect.right > a.title_rect.left {
        let _ = InvalidateRect(Some(a.hwnd), Some(&a.title_rect as *const RECT), true);
    }
}

/// The title row's subtitle: "3 folders \u{b7} 12 files" (design v0.4
/// content head). Pure apart from the language table.
pub(crate) fn title_stats(folders: u64, files: u64) -> String {
    format!(
        "{} \u{b7} {}",
        trn("title.folders", folders),
        trn("title.files", files)
    )
}

/// Folder title row: name + folder/file subtitle left, Auto badge right (design v0.4
/// content head). The badge shows only while the view is an auto proposal
/// (`view_auto`), naming the effective density; a manual view choice
/// clears it and the badge goes with it.
unsafe fn paint_title(app: *mut App, dc: windows::Win32::Graphics::Gdi::HDC) {
    if !(*app).profile.show_folder_title {
        return;
    }
    use windows::Win32::Graphics::Gdi::{
        DT_CENTER,
        DT_END_ELLIPSIS,
        DT_LEFT,
        DT_NOPREFIX,
        DT_SINGLELINE,
        DT_VCENTER,
        DrawTextW,
        GetTextExtentPoint32W,
    };
    // Copy everything the paint needs out first, then draw from owned
    // values: no reference into `app` is held while drawing (POLICY,
    // pointer convention).
    let (r, hwnd, font, text_color, muted, accent, selection, name, stats, badge) = {
        let a = &*app;
        let tab = a.tabs.get(a.active);
        let loading = tab.and_then(|t| t.loading.as_ref());
        // While navigating, the previous listing may still be retained
        // but its counts and badge must not describe the destination.
        let listing = if loading.is_none() {
            listing(app)
        } else {
            None
        };
        let density = listing.and_then(|l| l.presentation.density()).unwrap_or_else(|| {
            crate::layout::Density::resolve(&a.profile.density, a.profile.compact_view)
        });
        let badge = crate::presentation::viewbar::badge(
            listing.is_some_and(|l| l.presentation.view_auto())
                && !crate::column_browser::enabled(app),
            tr("tb.auto_view_label"),
            tr(crate::presentation::viewbar::density_label_key(density)),
        );
        // Snapshot of the displayed filesystem rows (after filters). No
        // Shell/COM calls or per-item iteration in WM_PAINT.
        let stats = listing
            .and_then(|l| l.title_counts())
            .map(|(folders, files)| title_stats(folders, files));
        let name = loading
            .map(|l| l.name.clone())
            .or_else(|| tab.and_then(|t| t.crumbs.last()).map(|c| c.name.clone()))
            .unwrap_or_default();
        (
            a.title_rect,
            a.hwnd,
            a.font,
            a.theme.text,
            a.theme.secondary_text,
            a.theme.accent,
            a.theme.selection,
            name,
            stats,
            badge,
        )
    };
    if r.right <= r.left {
        return;
    }
    let dpi = GetDpiForWindow(hwnd);
    let font = if font.is_invalid() {
        HFONT(GetStockObject(DEFAULT_GUI_FONT).0)
    } else {
        font
    };
    let old = SelectObject(dc, font.into());
    SetBkMode(dc, TRANSPARENT);
    // The badge pill first, measured with the real font: the name yields
    // to it (ellipsis), never the other way round.
    let mut name_right = r.right;
    if let Some(badge) = &badge {
        let wide: Vec<u16> = badge.encode_utf16().collect();
        let mut size = windows::Win32::Foundation::SIZE::default();
        let _ = GetTextExtentPoint32W(dc, &wide, &mut size);
        // Design badge padding 6x4 DIP, single micro radius, selection
        // fill with accent text: it reads as state, not as a button.
        let (pad_x, pad_y) = (scale(6, dpi), scale(4, dpi));
        let h = size.cy + 2 * pad_y;
        let pill = RECT {
            left: (r.right - size.cx - 2 * pad_x).max(r.left),
            top: r.top + ((r.bottom - r.top - h) / 2).max(0),
            right: r.right,
            bottom: r.top + ((r.bottom - r.top - h) / 2).max(0) + h,
        };
        theme::fill_round(dc, &pill, selection, theme::pill_radius(dpi));
        SetTextColor(dc, COLORREF(accent));
        let mut rect = pill;
        let mut wide = wide;
        DrawTextW(
            dc,
            &mut wide,
            &mut rect,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
        name_right = (pill.left - scale(8, dpi)).max(r.left);
    }
    SetTextColor(dc, COLORREF(text_color));
    let mut wide: Vec<u16> = name.encode_utf16().collect();
    let mut size = windows::Win32::Foundation::SIZE::default();
    let _ = GetTextExtentPoint32W(dc, &wide, &mut size);
    // The name yields to the badge first, then the subtitle yields to the
    // name: the subtitle is drawn only in the room the name leaves.
    let gap = scale(8, dpi);
    let stats_w = stats.as_ref().map_or(0, |st| {
        let w: Vec<u16> = st.encode_utf16().collect();
        let mut sz = windows::Win32::Foundation::SIZE::default();
        let _ = GetTextExtentPoint32W(dc, &w, &mut sz);
        sz.cx
    });
    let show_stats = stats.is_some() && size.cx + gap + stats_w <= name_right - r.left;
    let mut rect = RECT {
        right: if show_stats {
            r.left + size.cx
        } else {
            name_right
        },
        ..r
    };
    DrawTextW(
        dc,
        &mut wide,
        &mut rect,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    if show_stats && let Some(st) = &stats {
        SetTextColor(dc, COLORREF(muted));
        let mut wide: Vec<u16> = st.encode_utf16().collect();
        let mut rect = RECT {
            left: r.left + size.cx + gap,
            right: name_right,
            ..r
        };
        DrawTextW(
            dc,
            &mut wide,
            &mut rect,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    }
    SelectObject(dc, old);
}

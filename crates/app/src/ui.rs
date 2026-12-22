//! Window chrome: child controls, theme and fonts, layout, the address Edit, popup menus, palette and status.
//!
//! Top to bottom: the tab strip; the header bar (Back / Forward segment, Up, Refresh, the path bar, the
//! search field, Terminal, Connect); the command bar (commands.rs); the sidebar (or tree) beside the list
//! (or Home page) and preview cards; the status bar. The frame, header, sidebar and status bar share `theme.background`; cards and fields are
//! `theme.surface`.

use rexplorer_core::i18n::{tr, trf};
use windows::Win32::Foundation::COLORREF;
use windows::Win32::Graphics::Gdi::{
    BeginPaint,
    COLOR_MENUTEXT,
    CreateCompatibleDC,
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
const SEARCH_W: i32 = 220;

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
    let _ = rexplorer_core::access::set_name((*app).search, tr("tb.search_cue"));
    let _ = rexplorer_core::access::set_name((*app).addr, tr("tb.address_name"));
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
    if (*app).session.show_preview || (*app).session.show_details {
        let _ = ShowWindow((*app).panes.preview, SW_SHOW);
    }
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
    let _ = rexplorer_core::access::set_name(list, tr("tb.items_name"));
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
    }) | if p.item_checkboxes {
        LVS_EX_CHECKBOXES
    } else {
        0
    } | if p.item_tips { LVS_EX_INFOTIP } else { 0 }
}

/// Sets the profile's extended list styles; the check boxes' state images come from our own dispinfo answers.
pub(crate) unsafe fn sync_list_style(app: *mut App) {
    sync_list_style_of(app, (*app).list);
    if let Some(l) = crate::dual::other_list(app) {
        sync_list_style_of(app, l);
    }
}

/// `sync_list_style` for one list.
pub(crate) unsafe fn sync_list_style_of(app: *mut App, list: HWND) {
    let p = &(*app).profile;
    // The control owns the state image list it holds even with LVS_SHAREIMAGELISTS: it destroys it when the check
    // box style is cleared or the theme changes. So each list we hand it is a fresh one, never kept on our side.
    SendMessageW(
        list,
        LVM_SETEXTENDEDLISTVIEWSTYLE,
        Some(WPARAM(LIST_EX_PROFILE as usize)),
        Some(LPARAM(list_ex(p) as isize)),
    );
    // LVIS_CUT: cut files show a faded icon (fill_dispinfo).
    SendMessageW(
        list,
        LVM_SETCALLBACKMASK,
        Some(WPARAM(
            (LVIS_CUT.0
                | if p.item_checkboxes {
                    LVIS_STATEIMAGEMASK.0
                } else {
                    0
                }) as usize,
        )),
        None,
    );
    if p.item_checkboxes {
        let checks = check_images(
            &(*app).theme,
            theme::text_dpi(GetDpiForWindow((*app).hwnd)) as i32,
        );
        let auto = HIMAGELIST(
            SendMessageW(
                list,
                LVM_SETIMAGELIST,
                Some(WPARAM(LVSIL_STATE as usize)),
                Some(LPARAM(checks.0)),
            )
            .0,
        );
        if auto.0 != 0 && auto != checks {
            let _ = ImageList_Destroy(Some(auto));
        }
    }
}

/// The list's check box state images (1 unchecked, 2 checked) in the theme's colors: the system's stay light
/// on the dark list, and keep their size at a larger text size. Pass the text DPI (`theme::text_dpi`).
pub(crate) unsafe fn check_images(t: &Theme, dpi: i32) -> HIMAGELIST {
    let g = 16 * dpi / 96;
    let il = ImageList_Create(g, g, ILC_COLOR32, 2, 0);
    let dc = CreateCompatibleDC(None);
    // COLORREF is 0x00BBGGRR, DIB pixels 0x00RRGGBB.
    let rgb = |c: u32| (c & 0x00FF00) | (c & 0xFF) << 16 | (c >> 16) & 0xFF;
    for on in [false, true] {
        let Some((bmp, bits)) = views::dib(g, g) else {
            continue;
        };
        let old = SelectObject(dc, bmp.into());
        let _ = GdiFlush();
        // Per-pixel antialiased (4x4 supersampled coverage, premultiplied alpha):
        // RoundRect plus a binary key color gave visibly jagged corners.
        let px = std::slice::from_raw_parts_mut(bits as *mut u32, (g * g) as usize);
        for y in 0..g {
            for x in 0..g {
                px[(y * g + x) as usize] =
                    check_pixel(x, y, g, on, rgb(t.accent), rgb(t.secondary_text));
            }
        }
        SelectObject(dc, old);
        ImageList_Add(il, bmp, None);
        let _ = DeleteObject(bmp.into());
    }
    let _ = DeleteDC(dc);
    il
}

/// One check-box pixel, premultiplied ARGB: a rounded square (accent fill and a
/// white tick when on, a secondary ring when off), 4x4 supersampled. Pure.
fn check_pixel(x: i32, y: i32, g: i32, on: bool, accent: u32, ring: u32) -> u32 {
    let (mut covered, mut tick_n, mut inner_n) = (0u32, 0u32, 0u32);
    let radius = g as f32 / 4.0;
    let inset = (g as f32 / 16.0).max(1.0);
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
            if rr(sx, sy, 0.5, g as f32 - 0.5, radius) <= 0.0 {
                covered += 1;
                if rr(
                    sx,
                    sy,
                    0.5 + inset,
                    g as f32 - 0.5 - inset,
                    (radius - inset).max(0.0),
                ) <= 0.0
                {
                    inner_n += 1;
                }
                if on
                    && seg(sx, sy, tick[0], tick[1]).min(seg(sx, sy, tick[1], tick[2]))
                        <= g as f32 / 11.0
                {
                    tick_n += 1;
                }
            }
        }
    }
    if covered == 0 {
        return 0;
    }
    let color = if tick_n * 2 >= covered {
        0xFF_FFFF
    } else if on || inner_n * 2 < covered {
        if on { accent } else { ring }
    } else {
        // Off and inside the ring: transparent, only the ring's coverage counts.
        let a = ((covered - inner_n) as f32 / 16.0 * 255.0).round() as u32;
        let pm = |c: u32| c * a / 255;
        return a << 24 | pm(ring >> 16 & 0xFF) << 16 | pm(ring >> 8 & 0xFF) << 8 | pm(ring & 0xFF);
    };
    let a = (covered as f32 / 16.0 * 255.0).round() as u32;
    let pm = |c: u32| c * a / 255;
    a << 24 | pm(color >> 16 & 0xFF) << 16 | pm(color >> 8 & 0xFF) << 8 | pm(color & 0xFF)
}

pub(crate) unsafe fn apply_theme(app: *mut App) {
    let t = &(*app).theme;
    theme::set_line_font(t);
    theme::set_menu_theme(t.dark);
    theme::apply_window((*app).hwnd, t);
    theme::apply_list((*app).list, t);
    if let Some(l) = crate::dual::other_list(app) {
        theme::apply_list(l, t);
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
        theme::apply_control(edit, t);
    }
    panes::theme_tree(app);
}

/// A system color or contrast change (and ImmersiveColorSet): rebuilds the theme from the profile's theme name
/// (a `system` theme follows Windows' app mode) and the contrast theme, and swaps it in when it differs.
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
        rexplorer_core::import_explorer::apps_use_dark(),
    );
    let base = Settings::load().theme(name).clone();
    let theme = theme::effective_theme(&base, theme::high_contrast_on(), theme::sys_color);
    if theme == (*app).theme {
        return;
    }
    let brushes = theme::Brushes::new(&theme);
    // The class brush first: the old brushes are deleted when they are replaced below.
    SetClassLongPtrW(
        (*app).hwnd,
        GCLP_HBRBACKGROUND,
        brushes.background.0 as isize,
    );
    (*app).theme = theme;
    (*app).brushes = brushes;
    apply_theme(app);
    sync_list_style(app);
    apply_font(app);
    layout(app);
    let _ = RedrawWindow(
        Some((*app).hwnd),
        None,
        None,
        RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN | RDW_FRAME,
    );
}

/// (Re)creates the UI font for the window's current DPI.
pub(crate) unsafe fn apply_font(app: *mut App) {
    let font = theme::ui_font(&(*app).theme, GetDpiForWindow((*app).hwnd));
    let a = &*app;
    // The two glyph toolbars take it for their tooltips.
    for h in [
        a.list, a.addr, a.search, a.strip, a.crumbs, a.status, a.sidebar, a.cmdbar, a.home,
        a.usage, a.nav, a.tools,
    ]
    .into_iter()
    .chain(a.dual.as_ref().map(|d| d.list))
    {
        SendMessageW(
            h,
            WM_SETFONT,
            Some(WPARAM(font.0 as usize)),
            Some(LPARAM(1)),
        );
    }
    if !(*app).font.is_invalid() {
        let _ = DeleteObject((*app).font.into());
    }
    (*app).font = font;
    panes::set_preview_fonts(app);
}

/// After a DPI change (WM_DPICHANGED) or a Windows text size change: fonts, image lists, columns, view spacing
/// and layout again, then a full repaint for the children whose size did not change.
pub(crate) unsafe fn rescale(app: *mut App) {
    use windows::Win32::Graphics::Gdi::{RDW_ALLCHILDREN, RDW_ERASE, RDW_INVALIDATE, RedrawWindow};
    apply_font(app);
    sync_list_style(app);
    let rescale_list = |app: *mut App| {
        views::rebuild_tall(app);
        if let Some(s) = nav::source(app) {
            nav::set_columns(app, &s.columns());
            nav::apply_layout(app);
        }
        views::apply(app);
        list::refresh_group_band(app);
    };
    rescale_list(app);
    // Dual pane: the other list's rows, columns and remembered widths follow the new scale too.
    crate::dual::lend(app, rescale_list);
    // Sidebar icons are made for one display scale.
    panes::refresh_sidebar(app);
    layout(app);
    let _ = RedrawWindow(
        Some((*app).hwnd),
        None,
        None,
        RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN,
    );
}

pub(crate) unsafe fn layout(app: *mut App) {
    let mut rc = RECT::default();
    let _ = GetClientRect((*app).hwnd, &mut rc);
    let dpi = GetDpiForWindow((*app).hwnd);
    let w = rc.right;
    // One geometric authority: outer margin and chrome band heights come from the
    // layout solver (logical px, converted here); no bar adds padding of its own.
    // When the window is too short for a list header, two rows and a scroll bar under
    // them, the bands keep only 4 px a side around their controls and the controls
    // 2 px around their line.
    let density =
        crate::layout::Density::resolve(&(*app).profile.density, (*app).profile.compact_view);
    let spacing = crate::layout::spacing(
        w * 96 / dpi.max(1) as i32,
        theme::font_em(),
        theme::line(dpi) * 96 / dpi.max(1) as i32,
        density,
    );
    let chrome = crate::layout::chrome(
        rc.bottom * 96 / dpi.max(1) as i32,
        theme::font_em(),
        &spacing,
    );
    let pad = scale(spacing.outer_x, dpi);
    let show_status = (*app).profile.show_status;
    let sh = if show_status {
        scale(chrome.status, dpi)
    } else {
        0
    };
    let (mut th, mut hh, mut nh) = (
        scale(chrome.tabs, dpi),
        scale(chrome.header, dpi),
        scale(chrome.control, dpi),
    );
    let need = theme::band(32, 8, dpi)
        + 2 * views::row_px(dpi)
        + windows::Win32::UI::HiDpi::GetSystemMetricsForDpi(SM_CYHSCROLL, dpi);
    if rc.bottom - sh - th - 2 * hh < need {
        let line = theme::line(dpi);
        nh = nh.min(line + scale(4, dpi));
        hh = hh.min(nh + scale(8, dpi));
        th = th.min(line + scale(8, dpi));
    }
    let _ = MoveWindow((*app).strip, 0, 0, w, th, true);

    // The header bar: its controls centered in it.
    let y = th + (hh - nh) / 2;
    let nw = toolbar::width((*app).nav);
    let tw = toolbar::width((*app).tools);
    let _ = MoveWindow((*app).nav, pad, y, nw, nh, true);
    let _ = MoveWindow((*app).tools, (w - pad - tw).max(0), y, tw, nh, true);
    let cx = 2 * pad + nw;
    // The search field keeps 220 px right of the path bar; below 160 px of path bar it gives up to 92 of them, then
    // the path bar gives way (its own overflow).
    let room = (w - tw - 3 * pad - cx).max(0);
    let sw = scale(SEARCH_W, dpi).min(room);
    let sw = sw.min((room - scale(160, dpi)).max(scale(128, dpi))).min(room);
    let cw = (room - sw).max(0);
    let _ = MoveWindow((*app).crumbs, cx, y, cw, nh, true);
    // A single-line Edit draws its text at the top, so size it to one line and center it in the field,
    // right of the breadcrumb's icon (8 + 16 + 4 px).
    let eh = theme::line(dpi) + scale(2, dpi);
    let ex = scale(28, dpi);
    let _ = MoveWindow(
        (*app).addr,
        cx + ex,
        y + (nh - eh) / 2,
        (cw - ex - 2 * pad).max(0),
        eh,
        true,
    );
    // The search Edit sits in a rounded field the window paints, right of a magnifier glyph.
    let field = RECT {
        left: cx + cw + pad,
        top: y,
        right: cx + cw + pad + sw,
        bottom: y + nh,
    };
    if field != (*app).search_field {
        let _ = InvalidateRect(
            Some((*app).hwnd),
            Some(&(*app).search_field as *const RECT),
            true,
        );
        let _ = InvalidateRect(Some((*app).hwnd), Some(&field as *const RECT), true);
        (*app).search_field = field;
    }
    let gx = scale(32, dpi);
    let _ = MoveWindow(
        (*app).search,
        field.left + gx,
        y + (nh - eh) / 2,
        (sw - gx - pad).max(0),
        eh,
        true,
    );

    // The command bar: a second header-height row, its spacer pushing Preview to the right edge.
    let _ = MoveWindow(
        (*app).cmdbar,
        pad,
        th + hh + (hh - nh) / 2,
        (w - 2 * pad).max(0),
        nh,
        true,
    );

    let _ = ShowWindow((*app).status, if show_status { SW_SHOW } else { SW_HIDE });
    let _ = MoveWindow((*app).status, 0, rc.bottom - sh, w, sh, true);
    let lists = [Some((*app).list), crate::dual::other_list(app)]
        .map(|l| l.filter(|&l| IsWindowVisible(l).as_bool()));
    let shown = lists.map(|l| l.and_then(|l| shown_focus_row(l)));
    panes::layout(app, th + 2 * hh, rc.bottom - sh, w);
    nav::resize_defaults(app, (*app).list, (*app).active);
    if let (Some(list), Some(tab)) = (crate::dual::other_list(app), crate::dual::other_tab(app)) {
        nav::resize_defaults(app, list, tab);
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
        .filter(|_| (*app).session.show_tree)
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
    crate::dual::paint(app, dc);
    let f = (*app).search_field;
    if f.right > f.left {
        let dpi = GetDpiForWindow(hwnd);
        theme::fill_round(dc, &f, t.surface, scale(8, dpi));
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
                scale(8, dpi),
                scale(2, dpi).max(1),
            );
        } else {
            let hot = if (*app).search_hot {
                t.contrast.map_or(t.secondary_text, |c| c.hot)
            } else {
                theme::field_edge(t)
            };
            theme::outline_round(dc, &edge, hot, scale(8, dpi), 1);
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
        let mut g: Vec<u16> = "\u{E721}".encode_utf16().collect();
        DrawTextW(
            dc,
            &mut g,
            &mut r,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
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
    if rexplorer_core::dragdrop::set_clipboard_text((*app).hwnd, &text).is_err() {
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
    let Ok(menu) = CreatePopupMenu() else {
        return 0;
    };
    for (id, text) in entries {
        if *id == 0 {
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        } else if *id == HEADING {
            let h = HSTRING::from(text.as_str());
            let _ = AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, PCWSTR(h.as_ptr()));
        } else {
            let h = HSTRING::from(text.as_str());
            let mark = if checked.contains(id) {
                MF_CHECKED
            } else {
                MF_UNCHECKED
            };
            let _ = AppendMenuW(menu, MF_STRING | mark, *id, PCWSTR(h.as_ptr()));
        }
    }
    let picked = track(menu, (*app).hwnd, x, y);
    let _ = DestroyMenu(menu);
    picked
}

/// Shows our own popup `menu` and returns the picked id, 0 when dismissed. Opened by a key on a toolbar button
/// (`toolbar::by_key`), its first entry is selected at once: the menu's own loop reads the Down posted here as a press.
unsafe fn track(menu: HMENU, owner: HWND, x: i32, y: i32) -> usize {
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
        TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NOANIMATION | crate::rtl::menu(),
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

/// A popup menu of `entries`, every non-zero id offset by `menu::OWN_FIRST` so the shell's own ids (below it)
/// can share the menu. Glyph bitmaps are pushed to `bitmaps`: delete them after the menu closes.
pub(crate) unsafe fn build_menu(
    owner: HWND,
    entries: &[Entry],
    bitmaps: &mut Vec<HBITMAP>,
) -> HMENU {
    let Ok(menu) = CreatePopupMenu() else {
        return HMENU::default();
    };
    insert_entries(owner, menu, entries, bitmaps);
    menu
}

/// `build_menu`'s entries at the top of an existing `menu`.
pub(crate) unsafe fn insert_entries(
    owner: HWND,
    menu: HMENU,
    entries: &[Entry],
    bitmaps: &mut Vec<HBITMAP>,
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
        let id = if e.sub.is_empty() {
            rexplorer_core::menu::OWN_FIRST as usize + e.id
        } else {
            flags |= MF_POPUP;
            build_menu(owner, &e.sub, bitmaps).0 as usize
        };
        let _ = InsertMenuW(menu, at, MF_BYPOSITION | flags, id, PCWSTR(text.as_ptr()));
        if e.glyph != 0
            && let Some(b) = glyph_bitmap(owner, e.glyph)
        {
            bitmaps.push(b);
            let mii = MENUITEMINFOW {
                cbSize: size_of::<MENUITEMINFOW>() as u32,
                fMask: MIIM_BITMAP,
                hbmpItem: b,
                ..Default::default()
            };
            let _ = SetMenuItemInfoW(menu, at, true, &mii);
        }
    }
}

/// Shows `entries` as a popup at screen point (x, y) and returns the picked entry's id (None when dismissed).
/// For pages whose background menu is all our own (Home, the future Desktop).
pub(crate) unsafe fn pick_entries(
    app: *mut App,
    entries: &[Entry],
    x: i32,
    y: i32,
) -> Option<usize> {
    let mut bitmaps = Vec::new();
    let menu = build_menu((*app).hwnd, entries, &mut bitmaps);
    let picked = track(menu, (*app).hwnd, x, y);
    let _ = DestroyMenu(menu);
    for b in bitmaps {
        let _ = DeleteObject(b.into());
    }
    picked.checked_sub(rexplorer_core::menu::OWN_FIRST as usize)
}

unsafe fn glyph_bitmap(owner: HWND, glyph: u16) -> Option<HBITMAP> {
    glyph_at(glyph, GetDpiForWindow(owner))
}

/// A 16 px (at 96 DPI) premultiplied ARGB bitmap of `glyph` in the menu text color, for a menu item. The glyph
/// is drawn white on black and that gray becomes the alpha, since GDI text leaves a DIB's alpha untouched.
unsafe fn glyph_at(glyph: u16, dpi: u32) -> Option<HBITMAP> {
    let size = (16 * dpi / 96) as i32;
    let (bmp, bits) = views::dib(size, size)?;
    let dc = CreateCompatibleDC(None);
    let old = SelectObject(dc, bmp.into());
    let font = theme::icon_font(dpi, 14);
    let old_font = SelectObject(dc, font.into());
    SetBkMode(dc, TRANSPARENT);
    SetTextColor(dc, COLORREF(0x00FF_FFFF));
    let mut text = [glyph];
    let mut r = RECT {
        left: 0,
        top: 0,
        right: size,
        bottom: size,
    };
    DrawTextW(
        dc,
        &mut text,
        &mut r,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOCLIP,
    );
    let _ = GdiFlush();
    SelectObject(dc, old_font);
    let _ = DeleteObject(font.into());
    SelectObject(dc, old);
    let _ = DeleteDC(dc);
    // The glyph takes the menu's text color: white on dark menus, the system's menu text otherwise.
    let color = if theme::menus_dark() {
        0x00FF_FFFF
    } else {
        GetSysColor(COLOR_MENUTEXT)
    };
    let (cr, cg, cb) = (color & 0xFF, (color >> 8) & 0xFF, (color >> 16) & 0xFF);
    let px = std::slice::from_raw_parts_mut(bits, (size * size * 4) as usize);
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
    rexplorer_core::folder::stable_sort_by(&mut items, |a, b| folder.compare(0, a, b));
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
    let exe = rexplorer_core::install::default_dir().join("rexplorer.exe");
    let reg = if register::is_registered(
        &rexplorer_core::install::classes(&rexplorer_core::install::reg_base()),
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
            CMD_FOLDER_OPTIONS as usize,
            tr("menu.more.folder_options").to_string(),
        ),
        (
            CMD_SETTINGS as usize,
            tr("menu.more.settings_folder").to_string(),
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
    let tree_on = if (*app).session.show_tree {
        &[CMD_FOLDER_TREE as usize][..]
    } else {
        &[]
    };
    let picked = popup(app, &entries, tree_on, crate::rtl::menu_x(&r), r.bottom);
    if let Some((_, target)) = picked.checked_sub(QUICK).and_then(|i| quick.get(i)) {
        go(app, Target::Name(target.clone()), nav::History::Push);
    } else if picked != 0 {
        on_command(app, picked as u16);
    }
}

/// --register / --unregister and the More menu: make rexplorer the default file manager (journaled in the install
/// folder's takeover.txt) or give folders back to Windows Explorer. Confirms unless `quiet`, reports, and like
/// install_flow offers (or with `quiet` runs) the rollback of a failed take-over.
/// Without `confirm` (the setup window has asked) there is no question and only a failure is reported.
pub(crate) unsafe fn register_flow(
    owner: Option<HWND>,
    unregister: bool,
    confirm: bool,
    quiet: bool,
) -> InstallOutcome {
    use rexplorer_core::install;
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
                    w!("rexplorer"),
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
            w!("rexplorer"),
            crate::rtl::message_box() | MB_YESNO | MB_ICONQUESTION,
        ) != IDYES
        {
            return InstallOutcome::Cancelled;
        }
    }
    // The desktop helper is part of taking over; a test base (REXPLORER_REG_BASE) leaves the real one alone.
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
            w!("rexplorer"),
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
    use rexplorer_core::install;
    use rexplorer_core::update::{Setup, setup};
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
                w!("rexplorer"),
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
    // again afterwards. A test base (REXPLORER_REG_BASE) leaves the real helper alone.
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
    let exe = dir.join("rexplorer.exe");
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
            w!("rexplorer"),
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
        pszWindowTitle: w!("rexplorer"),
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
        w!("rexplorer"),
        crate::rtl::message_box() | MB_YESNO | MB_ICONQUESTION,
    ) == IDYES)
        .then_some(false)
}

/// The install question's answer, into the profile rexplorer starts with. A first install writes the default files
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
    rollback: rexplorer_core::install::Rollback,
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
        pszWindowTitle: w!("rexplorer"),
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
            w!("rexplorer"),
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
            w!("rexplorer"),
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
    use rexplorer_core::import_explorer as ie;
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
            w!("rexplorer"),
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
        w!("rexplorer"),
        crate::rtl::message_box() | MB_OK | MB_ICONINFORMATION,
    );
}

// ---- palette, terminal, status -----------------------------------------------------------------

/// The palette row that opens "Rename several" (no folder parses as this).
const RENAME_SEVERAL: &str = "::rexplorer-rename-several";
const COPY_SHA256: &str = "::rexplorer-copy-sha256";
const TAGS: &str = "::rexplorer-tags";
/// A palette entry that runs a command: this, then the command's id.
const PALETTE_COMMAND: &str = "::rexplorer-command-";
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
    // The click returns at once; ShellExecute on an app alias (wt.exe) can take a while.
    std::thread::spawn(move || {
        let _com = ComInit::sta();
        if instance::open_terminal(std::path::Path::new(&p)).is_err() {
            let _ = MessageBeep(MB_OK);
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
        views::View::Details => Some(0),
        views::View::Icons => Some(1),
        _ => None,
    };
    // In Disk usage they switch between its list (Details) and its map (Large icons).
    let active = crate::usage::view_button(app).unwrap_or(active);
    statusbar::set_view_buttons(
        (*app).status,
        !IsWindowVisible((*app).home).as_bool(),
        active,
    );
}

/// The status bar and the command bar's enabled states.
pub(crate) unsafe fn update_status(app: *mut App) {
    commands::update(app);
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
                "status.search_done"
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
mod tests {
    use windows::Win32::UI::WindowsAndMessaging::{SC_CLOSE, SC_KEYMENU};

    use super::check_pixel;

    #[test]
    fn check_pixels_are_antialiased() {
        let corner = check_pixel(1, 1, 16, true, 0x245B9C, 0x526075);
        assert!(
            corner >> 24 > 0 && corner >> 24 < 255,
            "corner blends: {corner:#x}"
        );
        assert_eq!(check_pixel(8, 8, 16, true, 0x245B9C, 0x526075) >> 24, 255);
        assert_eq!(check_pixel(8, 8, 16, false, 0x245B9C, 0x526075), 0);
        assert!(check_pixel(0, 8, 16, false, 0x245B9C, 0x526075) >> 24 > 0);
    }

    use super::{crumb_folders, is_bare_menu_key, is_fs_path, next_pane, panes_in_order};

    thread_local! {
        /// The menu `track_owner` looks at, and whether its first entry was lit when the menu's loop went idle.
        static TRACKED: std::cell::Cell<(isize, Option<bool>)> = const { std::cell::Cell::new((0, None)) };
    }

    unsafe extern "system" fn track_owner(
        hwnd: windows::Win32::Foundation::HWND,
        msg: u32,
        wparam: windows::Win32::Foundation::WPARAM,
        lparam: windows::Win32::Foundation::LPARAM,
    ) -> windows::Win32::Foundation::LRESULT {
        use windows::Win32::UI::WindowsAndMessaging::*;
        // Idle: every queued message, the posted Down too, was read. The timer only ends a menu that never idles.
        if msg == WM_ENTERIDLE || msg == WM_TIMER {
            let (m, _) = TRACKED.get();
            if msg == WM_ENTERIDLE {
                TRACKED.set((
                    m,
                    Some(GetMenuState(HMENU(m as *mut _), 0, MF_BYPOSITION) & MF_HILITE.0 != 0),
                ));
            }
            let _ = EndMenu();
            return windows::Win32::Foundation::LRESULT(0);
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }

    #[test]
    fn a_menu_opened_by_a_key_selects_its_first_entry() {
        use windows::Win32::Foundation::HWND;
        use windows::Win32::System::LibraryLoader::GetModuleHandleW;
        use windows::Win32::UI::Input::KeyboardAndMouse::VK_DOWN;
        use windows::Win32::UI::WindowsAndMessaging::*;
        use windows::core::{PCWSTR, w};
        unsafe {
            let hinst = GetModuleHandleW(None).unwrap().into();
            let wc = WNDCLASSW {
                lpfnWndProc: Some(track_owner),
                hInstance: hinst,
                lpszClassName: w!("RexTrackTestOwner"),
                ..Default::default()
            };
            RegisterClassW(&wc);
            let owner: HWND = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("RexTrackTestOwner"),
                PCWSTR::null(),
                WS_OVERLAPPEDWINDOW,
                0,
                0,
                200,
                200,
                None,
                None,
                Some(hinst),
                None,
            )
            .unwrap();
            for key in [false, true] {
                let menu = CreatePopupMenu().unwrap();
                let _ = AppendMenuW(menu, MF_STRING, 1, w!("first"));
                let _ = AppendMenuW(menu, MF_STRING, 2, w!("second"));
                TRACKED.set((menu.0 as isize, None));
                SetTimer(Some(owner), 9, 5000, None);
                let mut picked = usize::MAX;
                if key {
                    crate::toolbar::by_key(|| picked = super::track(menu, owner, 0, 0));
                } else {
                    picked = super::track(menu, owner, 0, 0);
                }
                let _ = KillTimer(Some(owner), 9);
                let _ = DestroyMenu(menu);
                assert_eq!(picked, 0);
                assert_eq!(
                    TRACKED.get().1,
                    Some(key),
                    "opened by a key: the first entry lit; by the mouse: none"
                );
            }
            // No entries, no menu: the Down posted for it must not stay queued for the window (the list would move).
            let empty = CreatePopupMenu().unwrap();
            crate::toolbar::by_key(|| {
                super::track(empty, owner, 0, 0);
            });
            let _ = DestroyMenu(empty);
            let mut m = MSG::default();
            let left =
                PeekMessageW(&mut m, Some(owner), WM_KEYDOWN, WM_KEYDOWN, PM_REMOVE).as_bool();
            assert!(
                !left || m.wParam.0 != VK_DOWN.0 as usize,
                "a Down was left for the window"
            );
            DestroyWindow(owner).unwrap();
        }
    }

    #[test]
    fn a_crumbs_drop_down_shows_the_folders_the_list_shows() {
        use windows::Win32::Storage::FileSystem::{
            FILE_ATTRIBUTE_HIDDEN,
            FILE_ATTRIBUTE_SYSTEM,
            SetFileAttributesW,
        };
        let _com = rexplorer_core::com::ComInit::mta();
        let dir =
            std::env::temp_dir().join(format!("rexplorer-crumb-folders-{}", std::process::id()));
        for d in ["plain", "hidden", "protected"] {
            std::fs::create_dir_all(dir.join(d)).unwrap();
        }
        let set = |d: &str, a| {
            unsafe { SetFileAttributesW(&windows::core::HSTRING::from(dir.join(d).as_os_str()), a) }
                .unwrap()
        };
        set("hidden", FILE_ATTRIBUTE_HIDDEN);
        set("protected", FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM);
        let folder = rexplorer_core::ShellFolder::parse(&dir.display().to_string()).unwrap();
        let names = |show| {
            crumb_folders(&folder, show)
                .unwrap()
                .iter()
                .map(|i| i.file_name())
                .collect::<Vec<_>>()
        };
        let got = [names((false, false)), names((true, false)), names((true, true))];
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(got[0], ["plain"]);
        assert_eq!(got[1], ["hidden", "plain"]);
        assert_eq!(got[2], ["hidden", "plain", "protected"]);
    }

    #[test]
    fn alt_or_f10_alone_is_the_menu_key() {
        let k = SC_KEYMENU as usize;
        assert!(is_bare_menu_key(k, 0, false));
        assert!(
            is_bare_menu_key(k | 3, 0, false),
            "the low four bits are the system's own"
        );
        assert!(
            !is_bare_menu_key(k, ' ' as isize, false),
            "Alt+Space: the window menu"
        );
        assert!(!is_bare_menu_key(k, 'f' as isize, false), "Alt+letter");
        assert!(!is_bare_menu_key(k, 0, true), "Shift+F10: the context menu");
        assert!(!is_bare_menu_key(SC_CLOSE as usize, 0, false));
    }

    #[test]
    fn fs_paths() {
        assert!(is_fs_path("C:\\Users"));
        assert!(is_fs_path("d:"));
        assert!(is_fs_path("\\\\server\\share"));
        assert!(!is_fs_path("::{20D04FE0-3AEA-1069-A2D8-08002B30309D}"));
        assert!(!is_fs_path("shell:Desktop"));
        assert!(!is_fs_path("C"));
    }

    #[test]
    fn f6_cycles_panes() {
        assert_eq!(next_pane(Some(0), 4, false), 1);
        assert_eq!(next_pane(Some(3), 4, false), 0);
        assert_eq!(next_pane(Some(0), 4, true), 3);
        assert_eq!(next_pane(Some(2), 3, true), 1);
        assert_eq!(
            (next_pane(None, 3, false), next_pane(None, 3, true)),
            (0, 0)
        );
        let bars = [Some("nav"), Some("tools"), Some("cmds")];
        let order = panes_in_order(
            "view",
            None,
            Some("crumbs"),
            "addr",
            "search",
            [Some("side"), Some("tree")],
            Some("strip"),
            bars,
        );
        assert_eq!(
            order,
            [
                "view", "crumbs", "addr", "search", "side", "tree", "strip", "nav", "tools", "cmds"
            ]
        );
        let walked: Vec<_> =
            std::iter::successors(Some(0), |&i| Some(next_pane(Some(i), order.len(), false)))
                .take(11)
                .map(|i| order[i])
                .collect();
        assert_eq!(
            walked,
            [
                "view", "crumbs", "addr", "search", "side", "tree", "strip", "nav", "tools",
                "cmds", "view"
            ]
        );
        assert_eq!(
            panes_in_order(
                "view",
                None,
                None,
                "addr",
                "search",
                [None, None],
                None,
                [None, Some("tools"), None]
            ),
            ["view", "addr", "search", "tools"],
            "hidden panes are skipped"
        );
        assert_eq!(
            panes_in_order(
                "view",
                None,
                None,
                "addr",
                "search",
                [None, Some("tree")],
                None,
                [None; 3]
            ),
            ["view", "addr", "search", "tree"]
        );
    }

    #[test]
    fn f6_cycles_two_lists() {
        // Dual pane: the first pane's list, then the second's, then the breadcrumb, whichever pane has the focus.
        let order = panes_in_order(
            "first",
            Some("second"),
            Some("crumbs"),
            "addr",
            "search",
            [None, None],
            None,
            [None; 3],
        );
        assert_eq!(order, ["first", "second", "crumbs", "addr", "search"]);
        let walked: Vec<_> =
            std::iter::successors(Some(0), |&i| Some(next_pane(Some(i), order.len(), false)))
                .take(6)
                .map(|i| order[i])
                .collect();
        assert_eq!(
            walked,
            ["first", "second", "crumbs", "addr", "search", "first"]
        );
        assert_eq!(
            order[next_pane(Some(1), order.len(), true)],
            "first",
            "Shift+F6 from the second list goes back to the first"
        );
    }
}

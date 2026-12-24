//! Applies a `fm_core::settings::Theme` to the main window and the common controls.

use fm_core::settings::{CORNER_RADIUS_DEFAULT, Contrast, Theme, valid_corner_radius};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, HSTRING, PCSTR, PCWSTR, w};

pub struct Brushes {
    pub background: HBRUSH,
    pub surface: HBRUSH,
    pub selection: HBRUSH,
    pub accent: HBRUSH,
}

impl Brushes {
    pub fn new(t: &Theme) -> Brushes {
        unsafe {
            Brushes {
                background: CreateSolidBrush(COLORREF(t.background)),
                surface: CreateSolidBrush(COLORREF(t.surface)),
                selection: CreateSolidBrush(COLORREF(t.selection)),
                accent: CreateSolidBrush(COLORREF(t.accent)),
            }
        }
    }
}

impl Drop for Brushes {
    fn drop(&mut self) {
        unsafe {
            for b in [self.background, self.surface, self.selection, self.accent] {
                let _ = DeleteObject(b.into());
            }
        }
    }
}

static MENUS_DARK: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

thread_local! {
    // Applied with the active UI theme. Desktop-only helpers use line icons unless system high contrast is on.
    static MENU_LINE_ICONS: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
}

pub fn set_menu_line_icons(on: bool) {
    MENU_LINE_ICONS.set(on);
}

pub fn menu_line_icons() -> bool {
    MENU_LINE_ICONS.get() && !high_contrast_on()
}

/// Dark or light popup menus for the whole process, through uxtheme's unnamed SetPreferredAppMode (ordinal 135;
/// 2 forces dark, 3 forces light) and FlushMenuThemes (ordinal 136), as Explorer and Notepad do. Windows 11 also
/// rounds their corners. Builds without the ordinals keep the classic menus.
pub fn set_menu_theme(dark: bool) {
    use windows::Win32::System::LibraryLoader::{
        GetProcAddress,
        LOAD_LIBRARY_SEARCH_SYSTEM32,
        LoadLibraryExW,
    };
    MENUS_DARK.store(dark, std::sync::atomic::Ordering::Relaxed);
    unsafe {
        let Ok(ux) = LoadLibraryExW(w!("uxtheme.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32) else {
            return;
        };
        let (Some(set), Some(flush)) = (
            GetProcAddress(ux, PCSTR(135 as *const u8)),
            GetProcAddress(ux, PCSTR(136 as *const u8)),
        ) else {
            return;
        };
        let set: unsafe extern "system" fn(i32) -> i32 = std::mem::transmute(set);
        let flush: unsafe extern "system" fn() = std::mem::transmute(flush);
        set(if dark { 2 } else { 3 });
        flush();
    }
}

/// How often a menu that just opened is painted again, and how many times: past the end of its fade-in (200 ms).
/// Few and gentle: an erase-every-20-ms repaint is itself visible flicker on builds without the white-menu bug.
// One repaint after the fade would end (~200ms): repainting during the
// submenu fade is itself the flicker. TPM_NOANIMATION covers top menus only.
const REPAINT_MS: u32 = 250;
const REPAINTS: u8 = 1;

thread_local! {
    /// Menu windows still to be painted again, with the times left, and the timer that does it (0: none).
    static OPENED: std::cell::RefCell<Vec<(HWND, u8)>> = const { std::cell::RefCell::new(Vec::new()) };
    static REPAINT_TIMER: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Windows (seen on build 26300) at times never paints a menu it fades in: it stays white until the pointer passes
/// over each entry. TPM_NOANIMATION spares our own menus the fade but not their submenus, nor the menus Windows opens
/// itself (a text box's, the title bar's). So every menu this thread opens is painted again while it would fade.
pub fn keep_menus_painted() {
    use windows::Win32::System::Threading::{GetCurrentProcessId, GetCurrentThreadId};
    use windows::Win32::UI::Accessibility::SetWinEventHook;
    // Never removed: it lives as long as the thread, which is the process's main one.
    let _ = unsafe {
        SetWinEventHook(
            EVENT_SYSTEM_MENUPOPUPSTART,
            EVENT_SYSTEM_MENUPOPUPSTART,
            None,
            Some(menu_opened),
            GetCurrentProcessId(),
            GetCurrentThreadId(),
            WINEVENT_OUTOFCONTEXT,
        )
    };
}

unsafe extern "system" fn menu_opened(
    _: windows::Win32::UI::Accessibility::HWINEVENTHOOK,
    _: u32,
    hwnd: HWND,
    _: i32,
    _: i32,
    _: u32,
    _: u32,
) {
    if hwnd.is_invalid() {
        return; // RedrawWindow without a window repaints the whole screen
    }
    OPENED.with(|o| o.borrow_mut().push((hwnd, REPAINTS)));
    if REPAINT_TIMER.get() == 0 {
        REPAINT_TIMER.set(unsafe { SetTimer(None, 0, REPAINT_MS, Some(repaint_menus)) });
    }
}

unsafe extern "system" fn repaint_menus(_: HWND, _: u32, id: usize, _: u32) {
    // Taken out first: painting sends messages, and nothing may be borrowed while they run.
    let open = OPENED.take();
    for (hwnd, _) in &open {
        // A menu closed meanwhile is no window any more, and this does nothing.
        let _ = unsafe { RedrawWindow(Some(*hwnd), None, None, RDW_INVALIDATE | RDW_UPDATENOW) };
    }
    OPENED.with(|o| {
        o.borrow_mut()
            .extend(open.into_iter().filter(|(_, left)| *left > 1).map(|(h, left)| (h, left - 1)))
    });
    if OPENED.with(|o| o.borrow().is_empty()) {
        let _ = unsafe { KillTimer(None, id) };
        REPAINT_TIMER.set(0);
    }
}

/// What `set_menu_theme` last chose: menu glyphs are drawn in the matching text color.
pub fn menus_dark() -> bool {
    MENUS_DARK.load(std::sync::atomic::Ordering::Relaxed)
}

fn dwm_set<T>(hwnd: HWND, attr: DWMWINDOWATTRIBUTE, v: &T) -> bool {
    // Older builds reject some attributes. Only a successful backdrop
    // request may replace the solid caption with the system material.
    unsafe { DwmSetWindowAttribute(hwnd, attr, v as *const T as *const _, size_of::<T>() as u32) }
        .is_ok()
}

/// System material selection, separated from the window mutation.
fn backdrop_type(t: &Theme) -> DWM_SYSTEMBACKDROP_TYPE {
    if !t.mica || t.contrast.is_some() {
        DWMSBT_NONE
    } else if t.mac_inspired() {
        DWMSBT_TABBEDWINDOW
    } else {
        DWMSBT_MAINWINDOW
    }
}

fn caption_color(t: &Theme, backdrop_applied: bool) -> COLORREF {
    if t.mac_inspired() && t.mica && backdrop_applied {
        COLORREF(DWMWA_COLOR_DEFAULT)
    } else {
        COLORREF(t.background)
    }
}

pub fn apply_window(hwnd: HWND, t: &Theme) {
    if t.contrast.is_some() {
        // Plain system frame; also resets what a normal theme set before a live switch.
        dwm_set(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &BOOL::from(false));
        dwm_set(hwnd, DWMWA_SYSTEMBACKDROP_TYPE, &DWMSBT_NONE);
        dwm_set(hwnd, DWMWA_CAPTION_COLOR, &COLORREF(DWMWA_COLOR_DEFAULT));
        dwm_set(hwnd, DWMWA_BORDER_COLOR, &COLORREF(DWMWA_COLOR_DEFAULT));
        let _ = unsafe {
            SetWindowPos(
                hwnd,
                None,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_FRAMECHANGED,
            )
        };
        return;
    }
    dwm_set(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &BOOL::from(t.dark));
    let applied = dwm_set(hwnd, DWMWA_SYSTEMBACKDROP_TYPE, &backdrop_type(t));
    // Only the native non-client caption exposes the system backdrop.
    // GDI children deliberately keep their opaque, readable work surfaces.
    dwm_set(hwnd, DWMWA_CAPTION_COLOR, &caption_color(t, applied));
    let border = if t.mac_inspired() && t.mica && applied {
        COLORREF(DWMWA_COLOR_DEFAULT)
    } else {
        COLORREF(t.background)
    };
    dwm_set(hwnd, DWMWA_BORDER_COLOR, &border);
    let _ = unsafe {
        SetWindowPos(
            hwnd,
            None,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_FRAMECHANGED,
        )
    };
}

pub fn apply_control(hwnd: HWND, t: &Theme) {
    let name = if t.dark {
        w!("DarkMode_Explorer")
    } else {
        w!("Explorer")
    };
    let _ = unsafe { SetWindowTheme(hwnd, name, None) };
}

/// Owned scrolling surfaces share the same visual adapter, never Shell HWNDs.
pub fn apply_scroll_control(hwnd: HWND, t: &Theme, surface: u32, card: bool) {
    if t.contrast.is_some() {
        let _ = unsafe { SetWindowTheme(hwnd, PCWSTR::null(), PCWSTR::null()) };
    } else {
        apply_control(hwnd, t);
    }
    crate::scrollbar::apply(hwnd, t, surface, card);
}

pub fn apply_list(list: HWND, t: &Theme, card: bool) {
    // Native ListView selection, input and scrolling remain authoritative.
    // Filebox owns highlighted item drawing via CDRF_SKIPDEFAULT, not HWND theming.
    if t.contrast.is_some() {
        let _ = unsafe { SetWindowTheme(list, PCWSTR::null(), PCWSTR::null()) };
    } else {
        apply_control(list, t);
    }
    unsafe {
        // No background of its own: the list's custom draw paints the card, and icons then draw transparently
        // (with a color, the icon views paint it behind each icon, over the selection pill).
        for (msg, c) in [
            (LVM_SETBKCOLOR, CLR_NONE as u32),
            (LVM_SETTEXTBKCOLOR, CLR_NONE as u32),
            (LVM_SETTEXTCOLOR, t.text),
        ] {
            SendMessageW(list, msg, Some(WPARAM(0)), Some(LPARAM(c as isize)));
        }
        let header = HWND(SendMessageW(list, LVM_GETHEADER, None, None).0 as *mut _);
        if !header.is_invalid() {
            let name = if t.dark {
                w!("DarkMode_ItemsView")
            } else {
                w!("ItemsView")
            };
            if t.contrast.is_some() {
                let _ = SetWindowTheme(header, PCWSTR::null(), PCWSTR::null());
            } else {
                let _ = SetWindowTheme(header, name, None);
            }
        }
        let _ = InvalidateRect(Some(list), None, true);
    }
    crate::scrollbar::apply(list, t, t.surface, card);
}

/// The main window's Edits (address, search) sit on surface-colored fields.
pub fn ctl_color(hdc: HDC, t: &Theme, b: &Brushes) -> HBRUSH {
    unsafe {
        SetTextColor(hdc, COLORREF(t.text));
        SetBkColor(hdc, COLORREF(t.surface));
    }
    b.surface
}

/// Fills `r` with `color`, corners rounded by `radius` pixels (no outline).
pub unsafe fn fill_round(dc: HDC, r: &RECT, color: u32, radius: i32) {
    unsafe {
        if r.right <= r.left || r.bottom <= r.top {
            return;
        }
        let brush = CreateSolidBrush(COLORREF(color));
        if radius <= 0 {
            FillRect(dc, r, brush);
            let _ = DeleteObject(brush.into());
            return;
        }
        let (ob, op) = (
            SelectObject(dc, brush.into()),
            SelectObject(dc, GetStockObject(NULL_PEN)),
        );
        // With a null pen RoundRect leaves the right and bottom edge out.
        let _ = RoundRect(
            dc,
            r.left,
            r.top,
            r.right + 1,
            r.bottom + 1,
            2 * radius,
            2 * radius,
        );
        SelectObject(dc, ob);
        SelectObject(dc, op);
        let _ = DeleteObject(brush.into());
    }
}

/// DrawTextW of `s`, skipped when it is empty: an empty Vec<u16> hands DrawTextW a dangling pointer, which it read
/// and faulted on (the preview pane crash, 2026-11-11). An empty text measures (DT_CALCRECT) zero wide.
pub unsafe fn draw_text(dc: HDC, s: &str, r: &mut RECT, flags: DRAW_TEXT_FORMAT) {
    if s.is_empty() {
        if flags.0 & DT_CALCRECT.0 != 0 {
            r.right = r.left;
        }
        return;
    }
    let mut v: Vec<u16> = s.encode_utf16().collect();
    let f = crate::rtl::text(dc, &v, flags);
    unsafe { DrawTextW(dc, &mut v, r, f) };
}

/// Share of pixel (x, y) of a corner square `r` px wide that lies inside the quarter circle of radius `r` centered
/// at (r, r), the square's inner corner: 1 inside the card, 0 in the frame. 4x4 samples per pixel.
pub fn coverage(x: i32, y: i32, r: i32) -> f32 {
    let r = r as f32;
    let mut inside = 0;
    for i in 0..4 {
        for j in 0..4 {
            let (sx, sy) = (
                x as f32 + (i as f32 + 0.5) / 4.0,
                y as f32 + (j as f32 + 0.5) / 4.0,
            );
            if (r - sx).powi(2) + (r - sy).powi(2) <= r * r {
                inside += 1;
            }
        }
    }
    inside as f32 / 16.0
}

/// Rounds the corners of the card `rect` (in `dc`'s coordinates) by painting what lies outside a `radius` arc in
/// `outer`, the frame color, antialiased: an arc pixel blends `outer` with the color at its corner's innermost pixel
/// (r - 1, r - 1), which this never writes, so painting again gives the same result. A corner whose innermost pixel
/// is clipped out of `dc` (another window or DC owns that corner) is left alone.
pub unsafe fn paint_corners(dc: HDC, rect: &RECT, radius: i32, outer: u32) {
    let r = radius.min((rect.right - rect.left) / 2).min((rect.bottom - rect.top) / 2);
    if r <= 0 {
        return;
    }
    // Each corner square goes through a 32-bit DIB (BitBlt out, blend, BitBlt back): GetPixel on a memory DC
    // returned other pixels' colors on the development machine.
    unsafe {
        let mem = CreateCompatibleDC(Some(dc));
        if mem.is_invalid() {
            return;
        }
        let header = BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: r,
            biHeight: -r,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        let Ok(bmp) = CreateDIBSection(
            Some(mem),
            &BITMAPINFO {
                bmiHeader: header,
                ..Default::default()
            },
            DIB_RGB_COLORS,
            &mut bits,
            None,
            0,
        ) else {
            let _ = DeleteDC(mem);
            return;
        };
        if bits.is_null() {
            let _ = DeleteObject(bmp.into());
            let _ = DeleteDC(mem);
            return;
        }
        let old = SelectObject(mem, bmp.into());
        if old.is_invalid() {
            let _ = DeleteObject(bmp.into());
            let _ = DeleteDC(mem);
            return;
        }
        let px = std::slice::from_raw_parts_mut(bits as *mut u32, (r * r) as usize);
        // DIB pixels are 0x00RRGGBB, a COLORREF 0x00BBGGRR; `blend` works on either as long as both match.
        let outer = (outer & 0x00FF00) | (outer & 0xFF) << 16 | (outer >> 16) & 0xFF;
        for (right, bottom) in [(false, false), (true, false), (false, true), (true, true)] {
            let (left, top) = (
                if right { rect.right - r } else { rect.left },
                if bottom { rect.bottom - r } else { rect.top },
            );
            // Corner-local (x, y), (0, 0) the outermost pixel, to an index into the square.
            let at = |x: i32, y: i32| {
                ((if bottom { r - 1 - y } else { y }) * r + if right { r - 1 - x } else { x })
                    as usize
            };
            let inner_at = (
                left + if right { 0 } else { r - 1 },
                top + if bottom { 0 } else { r - 1 },
            );
            if !PtVisible(dc, inner_at.0, inner_at.1).as_bool() {
                continue;
            }
            if BitBlt(mem, 0, 0, r, r, Some(dc), left, top, SRCCOPY).is_err() {
                continue;
            }
            let _ = GdiFlush();
            let inner = px[at(r - 1, r - 1)] & 0xFF_FFFF;
            for y in 0..r {
                for x in 0..r {
                    let c = coverage(x, y, r);
                    if c < 1.0 {
                        px[at(x, y)] = blend(outer, inner, c);
                    }
                }
            }
            let _ = BitBlt(dc, left, top, r, r, Some(mem), 0, 0, SRCCOPY);
        }
        SelectObject(mem, old);
        let _ = DeleteObject(bmp.into());
        let _ = DeleteDC(mem);
    }
}

/// The profile's corner radius in DIP (0, 3 or 6; UI-POLICY), the one radius every card, field,
/// pill and tab reads. An atomic, like the text scale: painting reads it on the UI thread, and a
/// settings apply stores the new value before invalidating the windows that paint with it.
static CORNER_RADIUS_DIP: std::sync::atomic::AtomicU32 =
    std::sync::atomic::AtomicU32::new(CORNER_RADIUS_DEFAULT);

/// Stores the profile's corner radius (validated: 0, 3 or 6 DIP, else the default 3).
pub fn set_corner_radius(dip: u32) {
    CORNER_RADIUS_DIP.store(
        valid_corner_radius(dip),
        std::sync::atomic::Ordering::Relaxed,
    );
}

/// The corner radius in DIP currently in force.
pub fn corner_radius_dip() -> u32 {
    CORNER_RADIUS_DIP.load(std::sync::atomic::Ordering::Relaxed)
}

/// `dip` (0, 3 or 6, else the default) at `dpi`, in pixels. Pure, so the three steps are testable
/// without touching the process-wide setting other tests paint with.
fn radius_px(dip: u32, dpi: u32) -> i32 {
    valid_corner_radius(dip) as i32 * dpi as i32 / 96
}

/// The single corner radius (UI-POLICY): the profile's 0, 3 or 6 DIP on cards, fields and pills alike.
pub fn card_radius(dpi: u32) -> i32 {
    radius_px(corner_radius_dip(), dpi)
}

/// Fields and segmented commands share the same corner radius.
pub fn chrome_radius(dpi: u32) -> i32 {
    card_radius(dpi)
}

/// Independent controls, tabs and suggestion cards share the corner radius.
/// File and navigation rows use a rectangular highlight instead.
pub fn pill_radius(dpi: u32) -> i32 {
    card_radius(dpi)
}

/// Paints the corners of the card window `card` on `dc`, a DC of `owner` (the card itself, or a child of it such as
/// the list's header) in `owner`'s client coordinates. Call at the end of the owner's painting.
pub unsafe fn paint_card_corners(card: HWND, owner: HWND, dc: HDC, outer: u32) {
    unsafe {
        let mut wr = RECT::default();
        if GetWindowRect(card, &mut wr).is_err() {
            return;
        }
        let mut o = POINT::default();
        let _ = ClientToScreen(owner, &mut o);
        let rect = crate::rtl::screen_to_local(wr, o, crate::rtl::mirrored(owner));
        paint_corners(dc, &rect, card_radius(GetDpiForWindow(card)), outer);
    }
}

/// Only a captionless child card may paint its own non-client corners.
pub(crate) fn card_frame_allowed(style: WINDOW_STYLE) -> bool {
    style.contains(WS_CHILD) && !style.contains(WS_POPUP) && !style.contains(WS_CAPTION)
}

/// Fallback for Home and ListView when the scrollbar adapter is unavailable.
/// If attached, it owns the *entire* non-client card edge, even when no bar
/// exists or native painting was necessary. High contrast keeps the native
/// non-client frame; client-owned card geometry has its separate painter.
pub unsafe fn card_message(card: HWND, msg: u32, outer: u32, round: bool) {
    unsafe {
        if crate::scrollbar::repaint_message(msg) && !crate::scrollbar::owns_card_frame(card) {
            card_frame_message(card, msg, outer, round);
        }
    }
}

/// The one non-client corner completion, after native/frame lane drawing.
/// Resize also invalidates the old frame so both the new edge and client
/// corners are repainted. Never paint a top-level/DWM frame.
pub(crate) unsafe fn card_frame_message(card: HWND, msg: u32, outer: u32, round: bool) {
    unsafe {
        if !card_frame_allowed(WINDOW_STYLE(GetWindowLongW(card, GWL_STYLE) as u32))
            || !crate::scrollbar::repaint_message(msg)
        {
            return;
        }
        if msg == WM_SIZE {
            let _ = RedrawWindow(Some(card), None, None, RDW_INVALIDATE | RDW_FRAME);
        }
        if round {
            paint_frame_corners(card, card_radius(GetDpiForWindow(card)), outer);
        }
    }
}

/// The corners of a card that fall outside its client area. The client
/// painter still owns client pixels, including its own rounded corners.
unsafe fn paint_frame_corners(hwnd: HWND, radius: i32, outer: u32) {
    unsafe {
        if radius <= 0 || !IsWindowVisible(hwnd).as_bool() {
            return;
        }
        let (mut wr, mut cr) = (RECT::default(), RECT::default());
        if GetWindowRect(hwnd, &mut wr).is_err() || GetClientRect(hwnd, &mut cr).is_err() {
            return;
        }
        let mut origin = POINT::default();
        if !ClientToScreen(hwnd, &mut origin).as_bool() {
            return;
        }
        // A mirrored window DC's (0, 0) is the window's top-right corner.
        let rtl = crate::rtl::mirrored(hwnd);
        let corner = POINT {
            x: if rtl { wr.right } else { wr.left },
            y: wr.top,
        };
        let at = crate::rtl::screen_to_local(
            RECT {
                left: origin.x,
                top: origin.y,
                right: origin.x,
                bottom: origin.y,
            },
            corner,
            rtl,
        );
        let (ox, oy) = (at.left, at.top);
        let (w, h) = (wr.right - wr.left, wr.bottom - wr.top);
        // No non-client pixels: skip the window DC and per-corner DIB
        // entirely. This is common when a short list has no scrollbars.
        if ox == 0 && oy == 0 && cr.right == w && cr.bottom == h {
            return;
        }
        let dc = GetWindowDC(Some(hwnd));
        if dc.is_invalid() {
            return;
        }
        let clip = ExcludeClipRect(dc, ox, oy, ox + cr.right, oy + cr.bottom);
        if clip == SIMPLEREGION || clip == COMPLEXREGION {
            paint_corners(
                dc,
                &RECT {
                    left: 0,
                    top: 0,
                    right: w,
                    bottom: h,
                },
                radius,
                outer,
            );
        }
        ReleaseDC(Some(hwnd), dc);
    }
}

/// Clips a child window to a rounded rectangle of its current size (a "card"); call again after each resize.
/// Jagged (a region has no partial pixels): only for windows that cannot paint their own corners (the embedded
/// Explorer view, the palette popup).
pub fn round_corners(hwnd: HWND, radius: i32) {
    unsafe {
        if radius <= 0 {
            let _ = SetWindowRgn(hwnd, None, true);
            return;
        }
        let mut r = RECT::default();
        if GetWindowRect(hwnd, &mut r).is_ok() {
            // The region belongs to the window from here on.
            let rgn = CreateRoundRectRgn(
                0,
                0,
                r.right - r.left + 1,
                r.bottom - r.top + 1,
                2 * radius,
                2 * radius,
            );
            SetWindowRgn(hwnd, Some(rgn), true);
        }
    }
}

/// Windows' Settings > Accessibility > Text size in percent; 0 until first read.
static TEXT_SCALE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// The text size (100 to 225 percent), read on first use and again by `refresh_text_scale`.
pub fn text_scale() -> u32 {
    match TEXT_SCALE.load(std::sync::atomic::Ordering::Relaxed) {
        0 => {
            refresh_text_scale();
            TEXT_SCALE.load(std::sync::atomic::Ordering::Relaxed)
        }
        s => s,
    }
}

/// Re-reads the text size (on WM_SETTINGCHANGE); returns the current value. `FILEBOX_TEXT_SCALE` (a percentage) stands
/// in for the Windows setting, so a test can lay the app out at 225 % without changing the user's settings; as
/// `@<file>` it is read from that file, so a test can change it while the app runs.
pub fn refresh_text_scale() -> u32 {
    let forced = std::env::var("FILEBOX_TEXT_SCALE").ok().map(|v| match v.strip_prefix('@') {
        Some(file) => std::fs::read_to_string(file).unwrap_or_default(),
        None => v,
    });
    let forced = forced.and_then(|v| v.trim().parse().ok());
    let s = clamp_text_scale(forced.or_else(|| {
        fm_core::import_explorer::dword("Software\\Microsoft\\Accessibility", "TextScaleFactor")
    }));
    TEXT_SCALE.store(s, std::sync::atomic::Ordering::Relaxed);
    s
}

/// The registry value, absent meaning 100 %; out-of-range values are clamped to what Settings offers.
fn clamp_text_scale(raw: Option<u32>) -> u32 {
    raw.unwrap_or(100).clamp(100, 225)
}

/// `dpi` grown by `pct` percent of text size.
fn scaled_dpi(dpi: u32, pct: u32) -> u32 {
    crate::layout::DpiScale::new(dpi, pct).text_dpi()
}

/// `dpi` grown by the text size: pass it for fonts and for metrics that hold text (rows, bars, tiles, dialogs),
/// never for glyph or icon sizes.
pub fn text_dpi(dpi: u32) -> u32 {
    scaled_dpi(dpi, text_scale())
}

/// Shared cache read, independent per-window applied baseline.
pub(crate) fn window_scale(raw_dpi: u32) -> crate::layout::DpiScale {
    crate::layout::DpiScale::new(raw_dpi, text_scale())
}

/// Native dialogs share the same event translation. Re-read on every
/// setting broadcast, but rebuild only if this dialog's own scale changed.
pub(crate) unsafe fn scale_event(
    applied: &mut crate::layout::DpiScale,
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
) -> Option<crate::layout::DpiScale> {
    let raw = if msg == WM_DPICHANGED {
        (wparam.0 & 0xffff) as u32
    } else {
        GetDpiForWindow(hwnd)
    };
    let text = if msg == WM_SETTINGCHANGE {
        refresh_text_scale()
    } else {
        text_scale()
    };
    let next = crate::layout::DpiScale::new(raw, text);
    if *applied == next {
        return None;
    }
    *applied = next;
    Some(next)
}

/// DPI changes supply a rectangle; text-scale broadcasts do not.
pub(crate) unsafe fn scale_rect(hwnd: HWND, msg: u32, lparam: LPARAM) -> RECT {
    if msg == WM_DPICHANGED && lparam.0 != 0 {
        *(lparam.0 as *const RECT)
    } else {
        let mut r = RECT::default();
        let _ = GetWindowRect(hwnd, &mut r);
        r
    }
}

/// Move a modal to its resolved rectangle. If the work-area constraint leaves
/// its client size unchanged, no WM_SIZE is guaranteed: explicitly run its
/// existing layout entry point after fonts change. No dialog-state borrow
/// is carried through a second layout call.
pub(crate) unsafe fn apply_scale_rect(hwnd: HWND, r: RECT) {
    let mut before = RECT::default();
    let _ = GetClientRect(hwnd, &mut before);
    let _ = SetWindowPos(
        hwnd,
        None,
        r.left,
        r.top,
        r.right - r.left,
        r.bottom - r.top,
        SWP_NOZORDER | SWP_NOACTIVATE,
    );
    let mut after = RECT::default();
    let _ = GetClientRect(hwnd, &mut after);
    if before == after {
        SendMessageW(hwnd, WM_SIZE, None, None);
    }
}

/// Native metrics are expressed at the owning monitor's raw scale.
pub(crate) unsafe fn system_metric(hwnd: HWND, index: SYSTEM_METRICS_INDEX) -> i32 {
    use windows::Win32::UI::HiDpi::GetSystemMetricsForDpi;
    GetSystemMetricsForDpi(
        index,
        crate::layout::DpiScale::new(GetDpiForWindow(hwnd), 100).raw(),
    )
}

/// The desktop hook receives physical screen coordinates; its target shell
/// ListView can span monitors, so resolve the actual press point's monitor.
pub(crate) unsafe fn point_dpi(point: POINT, fallback: HWND) -> u32 {
    use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
    let monitor = MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST);
    let (mut x, mut y) = (0, 0);
    if GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut x, &mut y).is_ok() && x != 0 {
        x
    } else {
        crate::layout::DpiScale::new(GetDpiForWindow(fallback), 100).raw()
    }
}

/// A manifest may already have set PMv2; a failed request alone does not mean
/// the resulting context is wrong. Record observed context for each process.
pub(crate) unsafe fn enable_per_monitor_v2() {
    use windows::Win32::UI::HiDpi::{
        AreDpiAwarenessContextsEqual,
        DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        GetThreadDpiAwarenessContext,
        SetProcessDpiAwarenessContext,
    };
    let requested = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    let active = AreDpiAwarenessContextsEqual(
        GetThreadDpiAwarenessContext(),
        DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
    )
    .as_bool();
    fm_core::diag::event(
        "dpi_context",
        format!("requested={}; pmv2={active}", requested.is_ok()),
    );
}

/// LOGFONT height of a `pt`-point font at `dpi` and `pct` percent text size.
fn font_height(pt: i32, dpi: u32, pct: u32) -> i32 {
    -muldiv(pt, scaled_dpi(dpi, pct) as i32, 72)
}

/// Section headers: the theme's face, semibold.
pub fn header_font(t: &Theme, dpi: u32, pt: i32) -> HFONT {
    let f = HSTRING::from(t.font.as_str());
    unsafe {
        CreateFontW(
            font_height(pt, dpi, text_scale()),
            0,
            0,
            0,
            FW_SEMIBOLD.0 as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            FONT_OUTPUT_PRECISION(0),
            FONT_CLIP_PRECISION(0),
            CLEARTYPE_QUALITY,
            0,
            PCWSTR(f.as_ptr()),
        )
    }
}

/// Rounded `a * b / c` (what MulDiv does; its feature is not enabled here).
fn muldiv(a: i32, b: i32, c: i32) -> i32 {
    ((a as i64 * b as i64 + c as i64 / 2) / c as i64) as i32
}

fn create_font(height: i32, face: &str) -> HFONT {
    let f = HSTRING::from(face);
    unsafe {
        CreateFontW(
            height,
            0,
            0,
            0,
            FW_NORMAL.0 as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            FONT_OUTPUT_PRECISION(0),
            FONT_CLIP_PRECISION(0),
            CLEARTYPE_QUALITY,
            0,
            PCWSTR(f.as_ptr()),
        )
    }
}

/// True when GDI realizes `face` itself rather than substituting another face.
fn face_exists(face: &str) -> bool {
    unsafe {
        let font = create_font(-12, face);
        let dc = CreateCompatibleDC(None);
        let old = SelectObject(dc, font.into());
        let mut buf = [0u16; 64];
        let n = (GetTextFaceW(dc, Some(&mut buf)).max(1) - 1) as usize;
        SelectObject(dc, old);
        let _ = DeleteDC(dc);
        let _ = DeleteObject(font.into());
        String::from_utf16_lossy(&buf[..n]).eq_ignore_ascii_case(face)
    }
}

fn first_existing(height: i32, primary: &str, fallback: &str) -> HFONT {
    create_font(
        height,
        if face_exists(primary) {
            primary
        } else {
            fallback
        },
    )
}

pub fn ui_font(t: &Theme, dpi: u32) -> HFONT {
    let h = font_height(t.font_size, dpi, text_scale());
    let f = create_font(h, &t.font);
    if f.is_invalid() {
        create_font(h, "Segoe UI")
    } else {
        f
    }
}

/// (face, points, dpi, text size): what one `line` measure depends on.
type LineKey = (String, i32, u32, u32, bool);

thread_local! {
    /// The main window's UI font (face, points), set with its theme; `line` measures it.
    static LINE_FONT: std::cell::RefCell<(String, i32)> = std::cell::RefCell::new((Theme::light().font, Theme::light().font_size));
    /// `line` results by (face, points, dpi, text size).
    static LINES: std::cell::RefCell<Vec<(LineKey, i32)>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// The theme whose UI font sizes the bars and rows (`line`, `band`): call when the main window's theme changes.
pub fn set_line_font(t: &Theme) {
    LINE_FONT.with(|f| *f.borrow_mut() = (t.font.clone(), t.font_size));
}

/// One line of the UI font at display `dpi` and the Windows text size, in physical px: its measured tmHeight.
/// Measured once per font, DPI and text size.
/// The UI font's em in logical px (DIP): points to DIP at the Windows text size. The
/// layout solver's `F`; the measured line bound comes from `line` separately.
pub fn font_em() -> f32 {
    let pt = LINE_FONT.with(|f| f.borrow().1);
    pt as f32 * 96.0 / 72.0 * text_scale() as f32 / 100.0
}

pub fn line(dpi: u32) -> i32 {
    let (face, pt) = LINE_FONT.with(|f| f.borrow().clone());
    measured_line(face, pt, dpi, false)
}

pub fn heading_line(dpi: u32) -> i32 {
    let (face, pt) = LINE_FONT.with(|f| f.borrow().clone());
    measured_line(face, (pt - 1).clamp(6, 72), dpi, true)
}

fn measured_line(face: String, pt: i32, dpi: u32, heading: bool) -> i32 {
    let key = (face, pt, dpi, text_scale(), heading);
    if let Some(h) = LINES.with(|l| l.borrow().iter().find(|(k, _)| *k == key).map(|(_, h)| *h)) {
        return h;
    }
    let t = Theme {
        font: key.0.clone(),
        font_size: pt,
        ..Theme::light()
    };
    let h = unsafe {
        let font = if heading {
            header_font(&t, dpi, pt)
        } else {
            ui_font(&t, dpi)
        };
        let dc = CreateCompatibleDC(None);
        let old = SelectObject(dc, font.into());
        let mut tm = TEXTMETRICW::default();
        let ok = GetTextMetricsW(dc, &mut tm).as_bool();
        SelectObject(dc, old);
        let _ = DeleteDC(dc);
        let _ = DeleteObject(font.into());
        // A failed measure: the font's nominal height.
        if ok {
            tm.tmHeight
        } else {
            muldiv(pt, scaled_dpi(dpi, text_scale()) as i32, 72) * 4 / 3
        }
    };
    LINES.with(|l| {
        let mut l = l.borrow_mut();
        // Bound cached measurements across monitor and font edits; no GDI handles are retained.
        const MAX_LINE_MEASUREMENTS: usize = 32;
        if l.len() >= MAX_LINE_MEASUREMENTS {
            l.remove(0);
        }
        l.push((key, h));
    });
    h
}

/// A band or control that holds one line of text: `min` px at 96 DPI, or the measured line plus `pad`, whichever
/// is taller, in physical px at `dpi`. Text size grows the line, not the whitespace around it.
pub fn band(min: i32, pad: i32, dpi: u32) -> i32 {
    muldiv(min, dpi as i32, 96).max(line(dpi) + muldiv(pad, dpi as i32, 96))
}

/// The command glyph size G (96-DPI px) at `pct` percent text size: 16, growing to 20 at 225 %.
pub fn glyph_px_at(pct: u32) -> i32 {
    (16.0 + 4.0 * (pct as f32 / 100.0 - 1.0) / 1.25).round().clamp(16.0, 20.0) as i32
}

/// G at the current text size; drop-down chevrons are 0.6 G (at least 10).
pub fn glyph_px() -> i32 {
    glyph_px_at(text_scale())
}

/// The drop-down chevron for glyph size `g`.
pub fn chevron_px(g: i32) -> i32 {
    ((g * 6 + 5) / 10).max(10)
}

pub fn icon_font(dpi: u32, px: i32) -> HFONT {
    first_existing(
        -muldiv(px, dpi as i32, 96),
        "Segoe Fluent Icons",
        "Segoe MDL2 Assets",
    )
}

pub fn mono_font(dpi: u32, pt: i32) -> HFONT {
    first_existing(
        font_height(pt, dpi, text_scale()),
        "Cascadia Mono",
        "Consolas",
    )
}

pub fn blend(a: u32, b: u32, t: f32) -> u32 {
    let t = t.clamp(0.0, 1.0);
    (0..3).fold(0, |acc, i| {
        let (x, y) = (
            ((a >> (8 * i)) & 0xFF) as f32,
            ((b >> (8 * i)) & 0xFF) as f32,
        );
        acc | (((x + (y - x) * t).round() as u32) << (8 * i))
    })
}

/// Hover is a subtle neutral tint of the actual surface, not selection.
pub fn hover_on(t: &Theme, surface: u32) -> u32 {
    if t.contrast.is_some() {
        surface
    } else {
        blend(surface, t.text, 0.05)
    }
}

pub fn hover(t: &Theme) -> u32 {
    hover_on(t, t.background)
}

/// A checked command uses the selected palette, not a second hover face.
pub(crate) fn checked_ink(t: &Theme) -> u32 {
    if contrast_ratio(t.accent, t.selection) >= 4.5 {
        on_selection(t, t.accent)
    } else {
        on_selection(t, t.text)
    }
}

/// One centered 1-DIP divider inside an already solved inter-region gap.
/// This paint projection does not narrow the hit target or change layout.
fn divider_line(gap: RECT, vertical: bool, px: i32) -> Option<RECT> {
    let (w, h) = (gap.right - gap.left, gap.bottom - gap.top);
    if w <= 0 || h <= 0 || px <= 0 {
        return None;
    }
    if vertical {
        let width = px.min(w);
        let left = gap.left + (w - width) / 2;
        Some(RECT {
            left,
            right: left + width,
            ..gap
        })
    } else {
        let height = px.min(h);
        let top = gap.top + (h - height) / 2;
        Some(RECT {
            top,
            bottom: top + height,
            ..gap
        })
    }
}

pub(crate) unsafe fn paint_divider(dc: HDC, gap: RECT, vertical: bool, t: &Theme, dpi: u32) {
    let px = muldiv(1, dpi as i32, 96).max(1);
    if let Some(line) = divider_line(gap, vertical, px) {
        let brush = CreateSolidBrush(COLORREF(t.border));
        FillRect(dc, &line, brush);
        let _ = DeleteObject(brush.into());
    }
}

/// The row state precedence shared by content, navigation and settings.
pub(crate) fn row_fill(
    t: &Theme,
    surface: u32,
    selected: bool,
    hot: bool,
    tint: Option<u32>,
) -> u32 {
    if selected {
        t.selection
    } else if hot {
        hover_on(t, surface)
    } else if t.contrast.is_some() {
        surface
    } else {
        tint.unwrap_or(surface)
    }
}

/// Paint one rectangular row background. Native adapters must suppress their
/// own highlight if they paint this; focus is a separate final pass.
#[allow(clippy::too_many_arguments)]
pub(crate) unsafe fn paint_row_fill(
    dc: HDC,
    r: &RECT,
    t: &Theme,
    surface: u32,
    fill: u32,
    selected: bool,
    hot: bool,
    dpi: u32,
) {
    if r.right <= r.left || r.bottom <= r.top {
        return;
    }
    if selected || fill != surface {
        unsafe { fill_round(dc, r, fill, 0) };
    }
    if hot && !selected {
        unsafe { hot_outline(dc, r, t, 0, dpi) };
    }
}

/// The row tint of a folder compare's mark, `kind` 0 only here, 1 newer or older, 2 different or clash: the card's
/// colour moved a little toward green, blue or amber. None in a contrast theme, where the Compare column's text alone
/// carries the state.
pub fn compare_tint(t: &Theme, kind: u8) -> Option<u32> {
    // 0x00BBGGRR.
    const HUES: [u32; 3] = [0x0040_A040, 0x00D0_8030, 0x0020_A0E0];
    if t.contrast.is_some() {
        return None;
    }
    Some(blend(
        t.surface,
        *HUES.get(kind as usize)?,
        if t.dark { 0.24 } else { 0.16 },
    ))
}

/// Semantic storage capacity level; colors are independent of selection and hover.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CapacityLevel {
    Normal,
    Warning,
    Critical,
}

pub(crate) fn capacity_ink(t: &Theme, level: CapacityLevel) -> u32 {
    match level {
        CapacityLevel::Normal => t.accent,
        CapacityLevel::Warning => rgb(if t.dark { 0xE5AD55 } else { 0xA9670A }),
        CapacityLevel::Critical => rgb(if t.dark { 0xF07870 } else { 0xB42318 }),
    }
}

pub(crate) fn capacity_track(t: &Theme) -> u32 {
    blend(t.surface, t.text, 0.14)
}

pub fn pressed_on(t: &Theme, surface: u32) -> u32 {
    if t.contrast.is_some() {
        t.selection
    } else {
        blend(surface, t.text, 0.14)
    }
}

/// Which built-in palette `t` shows unchanged (Some(dark)), or None for a person's own colors.
fn stock(t: &Theme) -> Option<bool> {
    let same = |b: &Theme| {
        [t.background, t.surface, t.text, t.secondary_text, t.accent]
            == [b.background, b.surface, b.text, b.secondary_text, b.accent]
    };
    if t.contrast.is_some() {
        None
    } else if same(&Theme::light()) {
        Some(false)
    } else if same(&Theme::dark()) {
        Some(true)
    } else {
        None
    }
}

/// A COLORREF from the design table's #RRGGBB.
const fn rgb(v: u32) -> u32 {
    (v & 0xFF) << 16 | (v & 0xFF00) | (v >> 16) & 0xFF
}

/// WCAG relative luminance of a COLORREF.
fn luminance(c: u32) -> f32 {
    let ch = |i: u32| {
        let v = ((c >> (8 * i)) & 0xFF) as f32 / 255.0;
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * ch(0) + 0.7152 * ch(1) + 0.0722 * ch(2)
}

/// WCAG contrast ratio of two COLORREFs (1 to 21).
pub fn contrast_ratio(a: u32, b: u32) -> f32 {
    let (x, y) = (luminance(a), luminance(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

/// Black or white, whichever reads better on `fill`.
fn black_or_white(fill: u32) -> u32 {
    if contrast_ratio(0xFF_FFFF, fill) >= contrast_ratio(0, fill) {
        0xFF_FFFF
    } else {
        0
    }
}

/// Outline of text fields and secondary buttons: WINDOWTEXT in a contrast theme, the secondary text in a custom one.
pub fn field_edge(t: &Theme) -> u32 {
    match stock(t) {
        // The stock edge steps the secondary ink 15% toward the surface it outlines.
        Some(_) => blend(t.secondary_text, t.surface, 0.15),
        None => t.secondary_text,
    }
}

/// Ink of controls that cannot be used now (inactive toolbar commands and their labels); GRAYTEXT in a contrast
/// theme. Never for descriptive text.
pub fn disabled_ink(t: &Theme) -> u32 {
    match t.contrast {
        Some(c) => c.gray,
        None => blend(t.background, t.secondary_text, 0.70),
    }
}

/// Label and check mark on an accent fill (primary buttons, ticked boxes); HIGHLIGHTTEXT in a contrast theme.
pub fn on_accent(t: &Theme) -> u32 {
    match (t.contrast, stock(t)) {
        (Some(c), _) => c.highlight_text,
        (None, Some(false)) => 0xFF_FFFF,
        (None, Some(true)) => rgb(0x0F2338),
        (None, None) => black_or_white(t.accent),
    }
}

/// The primary (accent) fill, under the pointer or held down: 8 % then 16 % away from its label.
pub fn primary_fill(t: &Theme, hot: bool, pressed: bool) -> u32 {
    if t.contrast.is_some() {
        return if pressed { t.selection } else { t.accent };
    }
    if !(hot || pressed) {
        return t.accent;
    }
    // Away from the label: a white label darkens the fill, a dark label lightens it.
    let away = if on_accent(t) == 0xFF_FFFF {
        0
    } else {
        0xFF_FFFF
    };
    blend(t.accent, away, if pressed { 0.16 } else { 0.08 })
}

/// The keyboard focus stroke on `fill`: the accent where it shows, else the text, else black or white. An accent
/// that shows (3:1) but misses the design table's 5.1 on a selection steps away from the fill in 4% blends until
/// it clears 5.2, keeping its hue: the stock light accent reads 4.99 on its selection and the dark 5.12, so both
/// take one step. An accent under 3:1 is not rescued by stepping (a yellow accent keeps the text fallback). In a
/// contrast theme WINDOWTEXT, or HIGHLIGHTTEXT on a selection.
pub fn focus_color(t: &Theme, fill: u32) -> u32 {
    if let Some(c) = t.contrast {
        return if fill == t.selection {
            c.highlight_text
        } else {
            t.text
        };
    }
    let accent = contrast_ratio(t.accent, fill);
    if accent >= 5.2 {
        return t.accent;
    }
    if accent >= 3.0 {
        // Away from the fill: a darker accent darkens, a lighter one lightens, so each step raises the ratio.
        let away = if luminance(t.accent) < luminance(fill) {
            0
        } else {
            0xFF_FFFF
        };
        for step in 1..=16 {
            let stepped = blend(t.accent, away, step as f32 * 0.04);
            if contrast_ratio(stepped, fill) >= 5.2 {
                return stepped;
            }
        }
    }
    if contrast_ratio(t.text, fill) >= 3.0 {
        t.text
    } else {
        black_or_white(fill)
    }
}

/// The shared keyboard focus ring: a 2 px stroke inside `r`, 2 px in from its edge, corners `radius` - 2, in
/// `focus_color` on `fill`. Paint it last.
pub unsafe fn focus_ring(dc: HDC, r: &RECT, t: &Theme, fill: u32, radius: i32, dpi: u32) {
    let (w, inset) = ((2 * dpi as i32 / 96).max(1), 2 * dpi as i32 / 96);
    let inner = RECT {
        left: r.left + inset,
        top: r.top + inset,
        right: r.right - inset,
        bottom: r.bottom - inset,
    };
    unsafe { outline_round(dc, &inner, focus_color(t, fill), (radius - inset).max(0), w) };
}

/// A dialog's text field: a 1 px field edge around `field`, 2 px in the focus colour while the keyboard focus is in a
/// window inside it (its Edit). `fill` is the field's own colour.
pub unsafe fn field_outline(
    dc: HDC,
    owner: HWND,
    field: &RECT,
    t: &Theme,
    fill: u32,
    radius: i32,
    dpi: u32,
) {
    let edge = RECT {
        right: field.right - 1,
        bottom: field.bottom - 1,
        ..*field
    };
    let focused = unsafe {
        let mut r = RECT::default();
        let f = windows::Win32::UI::Input::KeyboardAndMouse::GetFocus();
        !f.is_invalid() && IsChild(owner, f).as_bool() && GetWindowRect(f, &mut r).is_ok() && {
            let _ = MapWindowPoints(
                None,
                Some(owner),
                std::slice::from_raw_parts_mut(&mut r as *mut RECT as *mut POINT, 2),
            );
            let (cx, cy) = ((r.left + r.right) / 2, (r.top + r.bottom) / 2);
            cx > field.left.min(field.right)
                && cx < field.right.max(field.left)
                && cy > field.top
                && cy < field.bottom
        }
    };
    unsafe {
        if focused {
            outline_round(
                dc,
                &edge,
                focus_color(t, fill),
                radius,
                (2 * dpi as i32 / 96).max(1),
            );
        } else {
            outline_round(dc, &edge, field_edge(t), radius, 1);
        }
    }
}

/// `base` as the user sees it: while a Windows contrast theme is on, the system colors replace the palette.
/// `sys` is the color lookup (`sys_color`, or a fake in tests); it is never called when `high_contrast` is false.
pub fn effective_theme(
    base: &Theme,
    high_contrast: bool,
    sys: impl Fn(SYS_COLOR_INDEX) -> u32,
) -> Theme {
    let mut t = base.clone();
    if !high_contrast {
        return t;
    }
    // secondary_text is WINDOWTEXT on purpose: GRAYTEXT is for disabled text only.
    (t.background, t.surface) = (sys(COLOR_WINDOW), sys(COLOR_WINDOW));
    (t.text, t.secondary_text, t.border) = (
        sys(COLOR_WINDOWTEXT),
        sys(COLOR_WINDOWTEXT),
        sys(COLOR_WINDOWTEXT),
    );
    (t.accent, t.selection) = (sys(COLOR_HIGHLIGHT), sys(COLOR_HIGHLIGHT));
    (t.dark, t.mica) = (false, false);
    t.contrast = Some(Contrast {
        highlight_text: sys(COLOR_HIGHLIGHTTEXT),
        hot: sys(COLOR_HOTLIGHT),
        gray: sys(COLOR_GRAYTEXT),
        button_face: sys(COLOR_BTNFACE),
        button_text: sys(COLOR_BTNTEXT),
    });
    t
}

/// True while Windows has a contrast theme on (or `FILEBOX_HIGH_CONTRAST=1`, which the smoke checks use, as no test
/// may change the Windows setting).
pub fn high_contrast_on() -> bool {
    if std::env::var_os("FILEBOX_HIGH_CONTRAST").is_some_and(|v| v == "1") {
        return true;
    }
    let mut hc = HIGHCONTRASTW {
        cbSize: size_of::<HIGHCONTRASTW>() as u32,
        ..Default::default()
    };
    unsafe {
        SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            hc.cbSize,
            Some(&mut hc as *mut _ as *mut _),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    }
    .is_ok()
        && hc.dwFlags.0 & HCF_HIGHCONTRASTON.0 != 0
}

/// The real system color lookup.
pub fn sys_color(i: SYS_COLOR_INDEX) -> u32 {
    unsafe { GetSysColor(i) }
}

/// Messages that mean the system colors or the contrast theme may have changed.
pub fn is_color_change(msg: u32, wparam: usize, setting: Option<&str>) -> bool {
    match msg {
        WM_SYSCOLORCHANGE | WM_THEMECHANGED => true,
        WM_SETTINGCHANGE => {
            wparam == SPI_SETHIGHCONTRAST.0 as usize || setting == Some("ImmersiveColorSet")
        }
        _ => false,
    }
}

/// Text or glyph color on a `t.selection` / `t.accent` fill: HIGHLIGHTTEXT in a contrast theme, else `color`.
pub fn on_selection(t: &Theme, color: u32) -> u32 {
    t.contrast.map_or(color, |c| c.highlight_text)
}

/// Outlines `r` (same right/bottom +1 convention as `fill_round`) with a `width`-px pen drawn inside `r`, corners rounded by `radius`.
pub unsafe fn outline_round(dc: HDC, r: &RECT, color: u32, radius: i32, width: i32) {
    if r.right <= r.left || r.bottom <= r.top || width <= 0 {
        return;
    }
    unsafe {
        let pen = CreatePen(PS_INSIDEFRAME, width, COLORREF(color));
        let (ob, op) = (
            SelectObject(dc, GetStockObject(NULL_BRUSH)),
            SelectObject(dc, pen.into()),
        );
        if radius <= 0 {
            let _ = Rectangle(dc, r.left, r.top, r.right + 1, r.bottom + 1);
        } else {
            let _ = RoundRect(
                dc,
                r.left,
                r.top,
                r.right + 1,
                r.bottom + 1,
                2 * radius,
                2 * radius,
            );
        }
        SelectObject(dc, ob);
        SelectObject(dc, op);
        let _ = DeleteObject(pen.into());
    }
}

/// Hover by shape in a contrast theme: call right after a hover `fill_round`. Nothing in normal themes.
pub unsafe fn hot_outline(dc: HDC, r: &RECT, t: &Theme, radius: i32, dpi: u32) {
    if let Some(c) = t.contrast {
        unsafe { outline_round(dc, r, c.hot, radius, (dpi as i32 / 96).max(1)) };
    }
}

/// A push button in system colors: face (selection when pressed), 1 px outline, focus rectangle. Returns the label
/// color, or None (nothing drawn) outside a contrast theme.
pub unsafe fn contrast_button(
    dc: HDC,
    r: &RECT,
    t: &Theme,
    pressed: bool,
    focused: bool,
    disabled: bool,
    radius: i32,
) -> Option<u32> {
    let c = t.contrast?;
    let edge = if disabled { c.gray } else { c.button_text };
    unsafe {
        fill_round(
            dc,
            r,
            if pressed { t.selection } else { c.button_face },
            radius,
        );
        outline_round(dc, r, edge, radius, 1);
        if focused {
            let _ = DrawFocusRect(
                dc,
                &RECT {
                    left: r.left + 3,
                    top: r.top + 3,
                    right: r.right - 3,
                    bottom: r.bottom - 3,
                },
            );
        }
    }
    Some(if disabled {
        c.gray
    } else if pressed {
        c.highlight_text
    } else {
        c.button_text
    })
}

#[cfg(test)]
#[path = "theme_tests.rs"]
mod tests;

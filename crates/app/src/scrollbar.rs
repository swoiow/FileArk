//! Single cosmetic adapter for Filebox-owned native non-client scrollbars.
//! Never replace WS_VSCROLL/WS_HSCROLL, range, position, drag capture, wheel,
//! keyboard, accessibility or hit testing. DefSubclassProc remains the
//! business/input authority, including the native modal thumb tracking loop.
use fm_core::settings::Theme;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::Controls::{
    LVM_ENSUREVISIBLE,
    LVM_SCROLL,
    LVM_SETCOLUMNWIDTH,
    LVM_SETITEMCOUNT,
    LVM_SETVIEW,
    STATE_SYSTEM_INVISIBLE,
    STATE_SYSTEM_OFFSCREEN,
    STATE_SYSTEM_PRESSED,
    STATE_SYSTEM_UNAVAILABLE,
    SetScrollInfo,
};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    TME_LEAVE,
    TME_NONCLIENT,
    TRACKMOUSEEVENT,
    TrackMouseEvent,
};
use windows::Win32::UI::Shell::{
    DefSubclassProc,
    GetWindowSubclass,
    RemoveWindowSubclass,
    SetWindowSubclass,
};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::{layout, rtl, theme};

const ID: usize = 0x5343;

thread_local! {
    // If an owned SetScrollInfo is called during one of our normal repaint
    // messages, that message already promises the final lane/frame paint.
    // This is a UI-thread scope, not per-window state retained across sends.
    static POST_PAINT: std::cell::Cell<(isize, u8)> = const { std::cell::Cell::new((0, 0)) };
}

fn defer_in_dispatch(hwnd: HWND, vertical: bool) -> bool {
    POST_PAINT.with(|cell| {
        let (current, lanes) = cell.get();
        if current != hwnd.0 as isize {
            return false;
        }
        cell.set((current, lanes | if vertical { 1 } else { 2 }));
        true
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Palette {
    surface: u32,
    rest: u32,
    hot: u32,
    outer: u32,
    card: bool,
    clip_child_candidate: bool,
}

impl Palette {
    fn new(t: &Theme, surface: u32, card: bool, clip_child_candidate: bool) -> Self {
        Self {
            surface,
            rest: theme::blend(surface, t.text, 0.38),
            hot: theme::blend(surface, t.text, 0.60),
            outer: t.background,
            card,
            clip_child_candidate,
        }
    }
}

// Only these captionless child WndProcs are known to forward WM_NCPAINT
// directly to DefWindowProcW. Never substitute a region through a native
// control (which may consume the HRGN) or a DWM-owned top-level frame.
fn known_scroll_child_class(class: &str) -> bool {
    matches!(class, "FileboxHome" | "FileboxSidebar" | "FileboxUsage")
}

unsafe fn known_scroll_child(hwnd: HWND) -> bool {
    let mut class = [0u16; 64];
    let n = GetClassNameW(hwnd, &mut class).max(0) as usize;
    known_scroll_child_class(&String::from_utf16_lossy(&class[..n]))
}

fn clip_frame_allowed(candidate: bool, style: WINDOW_STYLE) -> bool {
    candidate && theme::card_frame_allowed(style)
}

unsafe fn state(hwnd: HWND) -> Option<*mut Palette> {
    let mut data = 0;
    (GetWindowSubclass(hwnd, Some(subclass), ID, Some(&mut data)).as_bool() && data != 0)
        .then_some(data as *mut Palette)
}

/// Adapter ownership follows attachment and the live child style, not
/// whether a particular lane could be drawn. Unavailable lanes still get
/// native scrollbars followed by the same single card-frame completion.
pub(crate) unsafe fn owns_card_frame(hwnd: HWND) -> bool {
    state(hwnd).is_some_and(|ptr| (*ptr).card)
        && theme::card_frame_allowed(WINDOW_STYLE(GetWindowLongW(hwnd, GWL_STYLE) as u32))
}

unsafe fn finish_card(hwnd: HWND, msg: u32) {
    if let Some(ptr) = state(hwnd)
        && (*ptr).card
    {
        theme::card_frame_message(hwnd, msg, (*ptr).outer, true);
    }
}

/// Attach only to known Filebox controls. Re-theming updates one small palette;
/// NCDESTROY releases it. High contrast uses the system's original drawing.
pub(crate) fn apply(hwnd: HWND, t: &Theme, surface: u32, card: bool) {
    unsafe {
        if hwnd.is_invalid() {
            return;
        }
        let previous = state(hwnd);
        if t.contrast.is_some() {
            if let Some(ptr) = previous
                && RemoveWindowSubclass(hwnd, Some(subclass), ID).as_bool()
            {
                drop(Box::from_raw(ptr));
                let _ = RedrawWindow(Some(hwnd), None, None, RDW_INVALIDATE | RDW_FRAME);
            }
            return;
        }
        let palette = Palette::new(t, surface, card, known_scroll_child(hwnd));
        if let Some(ptr) = previous {
            if *ptr == palette {
                return;
            }
            *ptr = palette;
        } else {
            let data = Box::into_raw(Box::new(palette));
            if !SetWindowSubclass(hwnd, Some(subclass), ID, data as usize).as_bool() {
                drop(Box::from_raw(data));
                return;
            }
        }
        let _ = RedrawWindow(Some(hwnd), None, None, RDW_INVALIDATE | RDW_FRAME);
    }
}

fn contains(r: RECT, p: POINT) -> bool {
    p.x >= r.left && p.x < r.right && p.y >= r.top && p.y < r.bottom
}

// Paint native arrow affordances only when the lane is engaged. The OS still
// owns their line-scroll hits. No invisible extra thumb area, synthetic input,
// scroll position synthesis, arbitrary timer or per-file resource allocation.
unsafe fn arrow(dc: HDC, r: RECT, vertical: bool, forwards: bool, color: u32, dpi: u32) {
    let scale = layout::DpiScale::new(dpi, 100);
    let d = scale.geometry_round(2).max(1);
    let x = (r.left + r.right) / 2;
    let y = (r.top + r.bottom) / 2;
    let sign = if forwards { 1 } else { -1 };
    let points = if vertical {
        [(x - d, y - sign * d), (x, y + sign * d), (x + d, y - sign * d)]
    } else {
        [(x - sign * d, y - d), (x + sign * d, y), (x - sign * d, y + d)]
    };
    if r.right - r.left <= 2 * d || r.bottom - r.top <= 2 * d {
        return;
    }
    let pen = CreatePen(PS_SOLID, scale.geometry_round(1).max(1), COLORREF(color));
    if pen.is_invalid() {
        return;
    }
    let old = SelectObject(dc, pen.into());
    if !old.is_invalid() {
        let _ = MoveToEx(dc, points[0].0, points[0].1, None);
        let _ = LineTo(dc, points[1].0, points[1].1);
        let _ = LineTo(dc, points[2].0, points[2].1);
        SelectObject(dc, old);
    }
    let _ = DeleteObject(pen.into());
}

#[derive(Clone, Copy)]
struct Frame {
    origin: POINT,
    mirrored: bool,
    cursor: Option<POINT>,
    dpi: u32,
}

/// The geometry accepted by the renderer is also the geometry we may exclude
/// from WM_NCPAINT. Never hide a lane that is too small, unavailable or invalid.
#[derive(Clone, Copy)]
struct Lane {
    info: SCROLLBARINFO,
    thumb: layout::Rect,
    hot: bool,
}

unsafe fn lane(hwnd: HWND, vertical: bool, dpi: u32, cursor: Option<POINT>) -> Option<Lane> {
    let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
    if style & (if vertical { WS_VSCROLL.0 } else { WS_HSCROLL.0 }) == 0 {
        return None;
    }
    let mut info = SCROLLBARINFO {
        cbSize: size_of::<SCROLLBARINFO>() as u32,
        ..Default::default()
    };
    let object = if vertical {
        OBJID_VSCROLL
    } else {
        OBJID_HSCROLL
    };
    if GetScrollBarInfo(hwnd, object, &mut info).is_err()
        || info.rgstate[0]
            & (STATE_SYSTEM_INVISIBLE.0 | STATE_SYSTEM_OFFSCREEN.0 | STATE_SYSTEM_UNAVAILABLE.0)
            != 0
        || info.rgstate[3]
            & (STATE_SYSTEM_INVISIBLE.0 | STATE_SYSTEM_OFFSCREEN.0 | STATE_SYSTEM_UNAVAILABLE.0)
            != 0
    {
        return None;
    }
    let r = info.rcScrollBar;
    let pressed = info.rgstate.iter().any(|s| s & STATE_SYSTEM_PRESSED.0 != 0);
    let hot = pressed || cursor.is_some_and(|pt| contains(r, pt));
    let thumb = layout::scroll_thumb(
        layout::Rect::from_edges(r.left, r.top, r.right, r.bottom),
        vertical,
        info.xyThumbTop,
        info.xyThumbBottom,
        dpi,
        hot,
    )?;
    Some(Lane { info, thumb, hot })
}

/// Draw the entire lane into a tiny compatible bitmap before copying once.
/// The previous direct FillRect/round/arrow sequence exposed a blank track
/// (and often the native thumb) between operations during fast scrolling.
unsafe fn paint_lane(
    hwnd: HWND,
    dc: HDC,
    p: Palette,
    vertical: bool,
    frame: Frame,
) -> Option<RECT> {
    let Frame {
        origin,
        mirrored,
        cursor,
        dpi,
    } = frame;
    let lane = lane(hwnd, vertical, dpi, cursor)?;
    let r = lane.info.rcScrollBar;
    let bar = rtl::screen_to_local(r, origin, mirrored);
    let (width, height) = (bar.right - bar.left, bar.bottom - bar.top);

    let mem = CreateCompatibleDC(Some(dc));
    if mem.is_invalid() {
        return None;
    }
    let bmp = CreateCompatibleBitmap(dc, width, height);
    if bmp.is_invalid() {
        let _ = DeleteDC(mem);
        return None;
    }
    let old = SelectObject(mem, bmp.into());
    if old.is_invalid() {
        let _ = DeleteObject(bmp.into());
        let _ = DeleteDC(mem);
        return None;
    }
    // Memory and destination DC must agree in mirrored windows.
    let layout = GetLayout(dc);
    let copied = layout != u32::MAX
        && SetLayout(mem, DC_LAYOUT(layout)) != u32::MAX
        && draw_lane(mem, p, vertical, lane, dpi, mirrored)
        && BitBlt(
            dc,
            bar.left,
            bar.top,
            width,
            height,
            Some(mem),
            0,
            0,
            SRCCOPY,
        )
        .is_ok();
    SelectObject(mem, old);
    let _ = DeleteObject(bmp.into());
    let _ = DeleteDC(mem);
    copied.then_some(r)
}

unsafe fn draw_lane(
    dc: HDC,
    p: Palette,
    vertical: bool,
    lane: Lane,
    dpi: u32,
    mirrored: bool,
) -> bool {
    let Lane { info, thumb, hot } = lane;
    let r = info.rcScrollBar;
    let origin = POINT {
        x: if mirrored { r.right } else { r.left },
        y: r.top,
    };
    let local = |r: RECT| rtl::screen_to_local(r, origin, mirrored);
    let bar = local(r);
    let brush = CreateSolidBrush(COLORREF(p.surface));
    if brush.is_invalid() {
        return false;
    }
    let filled = FillRect(dc, &bar, brush) != 0;
    let _ = DeleteObject(brush.into());
    if !filled {
        return false;
    }
    let thumb = local(crate::ui::native_rect(thumb));
    let radius = ((thumb.right - thumb.left).min(thumb.bottom - thumb.top)) / 2;
    theme::fill_round(dc, &thumb, if hot { p.hot } else { p.rest }, radius);
    if hot {
        let extent = if vertical {
            r.bottom - r.top
        } else {
            r.right - r.left
        };
        let n = info.dxyLineButton.clamp(0, extent / 2);
        if n > 0 {
            let (first, last) = if vertical {
                (
                    RECT {
                        bottom: r.top + n,
                        ..r
                    },
                    RECT {
                        top: r.bottom - n,
                        ..r
                    },
                )
            } else {
                (
                    RECT {
                        right: r.left + n,
                        ..r
                    },
                    RECT {
                        left: r.right - n,
                        ..r
                    },
                )
            };
            // horizontal arrows use physical screen direction, mapped to the DC.
            let forward = !vertical && mirrored;
            if info.rgstate[1] & STATE_SYSTEM_UNAVAILABLE.0 == 0 {
                arrow(dc, local(first), vertical, forward, p.rest, dpi);
            }
            if info.rgstate[5] & STATE_SYSTEM_UNAVAILABLE.0 == 0 {
                arrow(dc, local(last), vertical, !forward, p.rest, dpi);
            }
        }
    }
    true
}

/// Actual painted screen rectangles for the vertical and horizontal lanes.
type Painted = [Option<RECT>; 2];

unsafe fn paint(hwnd: HWND, palette: Palette) -> Painted {
    if !IsWindowVisible(hwnd).as_bool() {
        return [None, None];
    }
    let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
    if style & (WS_VSCROLL.0 | WS_HSCROLL.0) == 0 {
        return [None, None];
    }
    let mut bounds = RECT::default();
    if GetWindowRect(hwnd, &mut bounds).is_err() {
        return [None, None];
    }
    let dpi = GetDpiForWindow(hwnd);
    let mirrored = rtl::mirrored(hwnd);
    let origin = POINT {
        x: if mirrored { bounds.right } else { bounds.left },
        y: bounds.top,
    };
    let mut cursor = POINT::default();
    let cursor = GetCursorPos(&mut cursor).is_ok().then_some(cursor);
    let frame = Frame {
        origin,
        mirrored,
        cursor,
        dpi,
    };
    let dc = GetWindowDC(Some(hwnd));
    if dc.is_invalid() {
        return [None, None];
    }
    // The actual native rectangles exclude each other. This function paints
    // only the lanes; frame completion is a separate ownership decision.
    let painted = [
        paint_lane(hwnd, dc, palette, true, frame),
        paint_lane(hwnd, dc, palette, false, frame),
    ];
    ReleaseDC(Some(hwnd), dc);
    painted
}

/// A separate, caller-owned screen-space region (never mutate the incoming
/// WM_NCPAINT region). Subtract only lanes we have already drawn successfully;
/// the default proc retains ownership of the caption, border, native fallback
/// lanes and the horizontal/vertical junction.
unsafe fn native_frame_region(hwnd: HWND, wp: WPARAM, painted: Painted) -> Option<HRGN> {
    if wp.0 == 0 || painted.iter().all(Option::is_none) {
        return None;
    }
    let mut bounds = RECT::default();
    if GetWindowRect(hwnd, &mut bounds).is_err() {
        return None;
    }
    let region = CreateRectRgnIndirect(&bounds);
    if region.is_invalid() {
        return None;
    }
    // The special value 1 means the entire frame.
    let mut ok =
        wp.0 == 1 || CombineRgn(Some(region), Some(HRGN(wp.0 as *mut _)), None, RGN_COPY).0 != 0;
    for r in painted.into_iter().flatten() {
        if !ok {
            break;
        }
        let cut = CreateRectRgnIndirect(&r);
        if cut.is_invalid() {
            ok = false;
            break;
        }
        ok = CombineRgn(Some(region), Some(region), Some(cut), RGN_DIFF).0 != 0;
        let _ = DeleteObject(cut.into());
    }
    if ok {
        Some(region)
    } else {
        let _ = DeleteObject(region.into());
        None
    }
}

/// Only Filebox's own SetScrollInfo calls use this path. A range/page change
/// can show/hide a bar and resize the client; leave that transition to Win32.
/// For steady-position updates on an already valid custom lane, ask the OS
/// to update its state without drawing a competing classic thumb, then blit
/// the rounded lane. High contrast and all unsupported lanes stay native.
pub(crate) unsafe fn set_scroll_info(hwnd: HWND, bar: SCROLLBAR_CONSTANTS, si: &SCROLLINFO) -> i32 {
    let vertical = bar == SB_VERT;
    let mut current = SCROLLINFO {
        cbSize: size_of::<SCROLLINFO>() as u32,
        fMask: SIF_RANGE | SIF_PAGE,
        ..Default::default()
    };
    let custom = (vertical || bar == SB_HORZ)
        && state(hwnd).is_some()
        && IsWindowVisible(hwnd).as_bool()
        && GetScrollInfo(hwnd, bar, &mut current).is_ok()
        && unchanged_extent(si, &current)
        && lane(hwnd, vertical, GetDpiForWindow(hwnd), None).is_some();
    let pos = SetScrollInfo(hwnd, bar, si, !custom);
    if custom {
        if defer_in_dispatch(hwnd, vertical) {
            return pos;
        }
        // SetScrollInfo may synchronously resize, destroy or retheme. Resolve
        // again; never hold a pointer to the palette over it.
        if let Some(ptr) = state(hwnd)
            && paint(hwnd, *ptr)[if vertical { 0 } else { 1 }].is_some()
        {
            finish_card(hwnd, if vertical { WM_VSCROLL } else { WM_HSCROLL });
            return pos;
        }
        // A geometry/resource transition might invalidate a formerly valid
        // lane. Schedule the normal frame paint instead of leaving it stale.
        let _ = RedrawWindow(Some(hwnd), None, None, RDW_INVALIDATE | RDW_FRAME);
    }
    pos
}

fn unchanged_extent(request: &SCROLLINFO, current: &SCROLLINFO) -> bool {
    request.fMask.0 & SIF_DISABLENOSCROLL.0 == 0
        && (request.fMask.0 & SIF_RANGE.0 == 0
            || (request.nMin, request.nMax) == (current.nMin, current.nMax))
        && (request.fMask.0 & SIF_PAGE.0 == 0 || request.nPage == current.nPage)
}

/// A nested non-repaint message (including a clipped WM_NCPAINT that
/// has already painted its lanes) must not inherit an outer modal input
/// message's post-paint promise. Scope even the non-repaint calls.
unsafe fn dispatch(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM, repaint: bool) -> (LRESULT, u8) {
    POST_PAINT.with(|cell| {
        let previous = cell.replace((if repaint { hwnd.0 as isize } else { 0 }, 0));
        let result = DefSubclassProc(hwnd, msg, wp, lp);
        let (_, deferred) = cell.replace(previous);
        (result, deferred)
    })
}

unsafe extern "system" fn subclass(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    _: usize,
    data: usize,
) -> LRESULT {
    if msg == WM_NCDESTROY {
        let _ = RemoveWindowSubclass(hwnd, Some(subclass), ID);
        drop(Box::from_raw(data as *mut Palette));
        return DefSubclassProc(hwnd, msg, wp, lp);
    }
    // The native control paints and dispatches input first. During native
    // thumb tracking, nested WM_[VH]SCROLL messages repaint using real geometry.
    if msg == WM_NCMOUSEMOVE && matches!(wp.0 as u32, HTVSCROLL | HTHSCROLL) {
        let mut tracking = TRACKMOUSEEVENT {
            cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
            dwFlags: TME_LEAVE | TME_NONCLIENT,
            hwndTrack: hwnd,
            dwHoverTime: 0,
        };
        let _ = TrackMouseEvent(&mut tracking);
    }
    if msg == WM_NCPAINT
        && let Some(ptr) = state(hwnd)
        && clip_frame_allowed(
            (*ptr).clip_child_candidate,
            WINDOW_STYLE(GetWindowLongW(hwnd, GWL_STYLE) as u32),
        )
    {
        // Claim supported lanes only on known captionless child WndProcs.
        // Read the live style here, not at theme attachment. On Windows 10,
        // replacing the top-level WM_NCPAINT HRGN disabled DWM caption
        // rendering in a controlled A/B test. Top-level windows and native
        // controls must receive the original message, then use post-paint.
        let painted = paint(hwnd, *ptr);
        if let Some(region) = native_frame_region(hwnd, wp, painted) {
            let (result, _) = dispatch(hwnd, msg, WPARAM(region.0 as usize), lp, false);
            let _ = DeleteObject(region.into());
            finish_card(hwnd, msg);
            return result;
        }
    }
    let repaint = repaint_message(msg);
    let (result, deferred) = dispatch(hwnd, msg, wp, lp, repaint);
    // Native sends may destroy/retheme/re-enter the window. Never retain a
    // borrowed palette across them; resolve the current subclass afterwards.
    if repaint {
        let painted = state(hwnd).map_or([None, None], |ptr| paint(hwnd, *ptr));
        finish_card(hwnd, msg);
        // A deferred SetScrollInfo suppressed the native draw. If it no
        // longer has a valid custom lane (or allocation failed), request a
        // normal frame repaint just as the immediate setter path does.
        if (deferred & 1 != 0 && painted[0].is_none())
            || (deferred & 2 != 0 && painted[1].is_none())
        {
            let _ = RedrawWindow(Some(hwnd), None, None, RDW_INVALIDATE | RDW_FRAME);
        }
    }
    result
}

/// Shared lane/frame repaint subjects for adapter and fallback.
pub(crate) fn repaint_message(msg: u32) -> bool {
    matches!(
        msg,
        WM_NCPAINT
            | WM_PAINT
            | WM_SIZE
            | WM_SHOWWINDOW
            | WM_STYLECHANGED
            | WM_ENABLE
            | WM_NCACTIVATE
            | WM_THEMECHANGED
            | WM_DPICHANGED
            | WM_DPICHANGED_AFTERPARENT
            | WM_NCMOUSEMOVE
            | WM_NCMOUSELEAVE
            | WM_NCLBUTTONDOWN
            | WM_NCLBUTTONUP
            | WM_CAPTURECHANGED
            | WM_CANCELMODE
            | WM_MOUSEWHEEL
            | WM_MOUSEHWHEEL
            | WM_VSCROLL
            | WM_HSCROLL
            | WM_KEYDOWN
            | LVM_SCROLL
            | LVM_SETCOLUMNWIDTH
            | LVM_SETITEMCOUNT
            | LVM_SETVIEW
            | LVM_ENSUREVISIBLE
    )
}

#[cfg(test)]
mod tests {
    use windows::core::{PCWSTR, w};

    use super::*;

    #[test]
    fn card_frame_ownership_does_not_depend_on_a_visible_scrollbar() {
        unsafe {
            let parent = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                PCWSTR::null(),
                WS_OVERLAPPEDWINDOW,
                0,
                0,
                320,
                240,
                None,
                None,
                None,
                None,
            )
            .unwrap();
            let child = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                PCWSTR::null(),
                WS_CHILD,
                0,
                0,
                100,
                100,
                Some(parent),
                None,
                None,
                None,
            )
            .unwrap();
            let t = Theme::light();
            assert!(!owns_card_frame(child));
            apply(child, &t, t.surface, true);
            assert!(
                owns_card_frame(child),
                "frame ownership survives an absent lane"
            );
            apply(parent, &t, t.surface, true);
            assert!(!owns_card_frame(parent), "never own a DWM top-level frame");
            apply(child, &t, t.surface, false);
            assert!(!owns_card_frame(child));
            let contrast = theme::effective_theme(&t, true, |_| 0);
            apply(child, &contrast, contrast.surface, true);
            assert!(!owns_card_frame(child));
            assert!(state(child).is_none());
            DestroyWindow(parent).unwrap();
        }
    }

    #[test]
    fn deferred_lane_updates_are_scoped_to_the_repainting_window() {
        let hwnd = HWND(std::ptr::without_provenance_mut(1));
        let another = HWND(std::ptr::without_provenance_mut(2));
        POST_PAINT.with(|cell| {
            let saved = cell.replace((hwnd.0 as isize, 0));
            assert!(defer_in_dispatch(hwnd, true));
            assert!(!defer_in_dispatch(another, false));
            assert!(defer_in_dispatch(hwnd, false));
            assert_eq!(cell.replace(saved).1, 3);
        });
    }

    #[test]
    fn frame_region_clipping_is_exclusive_to_known_captionless_children() {
        for class in ["FileboxHome", "FileboxSidebar", "FileboxUsage"] {
            let candidate = known_scroll_child_class(class);
            assert!(clip_frame_allowed(candidate, WS_CHILD | WS_VSCROLL));
            // Even an allowlisted class loses clipping rights if its live
            // style becomes a top-level or caption-bearing window.
            for style in [
                WS_OVERLAPPEDWINDOW | WS_VSCROLL,
                WS_POPUP | WS_VSCROLL,
                WS_CHILD | WS_CAPTION | WS_VSCROLL,
                WS_CHILD | WS_POPUP | WS_VSCROLL,
                WINDOW_STYLE(0),
            ] {
                assert!(!clip_frame_allowed(candidate, style));
            }
        }
        for class in [
            "FileboxFolderOptions",
            "FileboxConnect",
            "FileboxRenameSeveral",
            "FileboxSync",
            "FileboxSetup",
            "FileboxTagsNote",
            "FileboxShortcutSettings",
            "FileboxMenuSettings",
            "SysListView32",
            "Edit",
            "",
        ] {
            assert!(!clip_frame_allowed(
                known_scroll_child_class(class),
                WS_CHILD | WS_VSCROLL,
            ));
        }
    }

    #[test]
    fn native_scroll_extent_changes_keep_native_redraw() {
        let original = SCROLLINFO {
            nMin: 2,
            nMax: 1000,
            nPage: 20,
            ..Default::default()
        };
        let mut request = SCROLLINFO {
            fMask: SIF_POS,
            nPos: 35,
            ..Default::default()
        };
        assert!(unchanged_extent(&request, &original));
        request.fMask = SIF_ALL;
        assert!(!unchanged_extent(&request, &original));
        request.nMin = original.nMin;
        request.nMax = original.nMax;
        request.nPage = original.nPage;
        assert!(unchanged_extent(&request, &original));
        request.nPage += 1;
        assert!(!unchanged_extent(&request, &original));
        request.nPage -= 1;
        request.nMax -= 1;
        assert!(!unchanged_extent(&request, &original));
        request.nMax += 1;
        request.fMask = SIF_ALL | SIF_DISABLENOSCROLL;
        assert!(!unchanged_extent(&request, &original));
    }

    #[test]
    fn native_frame_keeps_unpainted_lanes_and_preserves_original_region() {
        unsafe {
            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                PCWSTR::null(),
                WS_OVERLAPPEDWINDOW,
                40,
                80,
                320,
                240,
                None,
                None,
                None,
                None,
            )
            .unwrap();
            let mut bounds = RECT::default();
            GetWindowRect(hwnd, &mut bounds).unwrap();
            let lane = RECT {
                left: bounds.right - 17,
                top: bounds.top + 20,
                right: bounds.right,
                bottom: bounds.bottom - 17,
            };
            let original = CreateRectRgnIndirect(&bounds);
            assert!(!original.is_invalid());
            let wp = WPARAM(original.0 as usize);
            assert!(native_frame_region(hwnd, wp, [None, None]).is_none());
            for wp in [wp, WPARAM(1)] {
                let rest = native_frame_region(hwnd, wp, [Some(lane), None]).unwrap();
                assert!(!PtInRegion(rest, lane.left + 1, lane.top + 1).as_bool());
                // The other lane, caption and original region are untouched.
                assert!(PtInRegion(rest, bounds.left + 1, bounds.bottom - 1).as_bool());
                assert!(PtInRegion(rest, bounds.left + 1, bounds.top + 1).as_bool());
                assert!(PtInRegion(original, lane.left + 1, lane.top + 1).as_bool());
                let _ = DeleteObject(rest.into());
            }
            let _ = DeleteObject(original.into());
            DestroyWindow(hwnd).unwrap();
        }
    }

    #[test]
    fn theme_updates_reuse_subclass_and_do_not_touch_native_scroll_range() {
        unsafe {
            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                PCWSTR::null(),
                WS_OVERLAPPEDWINDOW | WS_VSCROLL,
                0,
                0,
                320,
                240,
                None,
                None,
                None,
                None,
            )
            .unwrap();
            let si = SCROLLINFO {
                cbSize: size_of::<SCROLLINFO>() as u32,
                fMask: SIF_RANGE | SIF_PAGE | SIF_POS,
                nMin: 0,
                nMax: 5000,
                nPage: 75,
                nPos: 1234,
                ..Default::default()
            };
            SetScrollInfo(hwnd, SB_VERT, &si, false);
            let read = || {
                let mut v = SCROLLINFO {
                    cbSize: size_of::<SCROLLINFO>() as u32,
                    fMask: SIF_RANGE | SIF_PAGE | SIF_POS,
                    ..Default::default()
                };
                GetScrollInfo(hwnd, SB_VERT, &mut v).unwrap();
                (v.nMin, v.nMax, v.nPage, v.nPos)
            };
            let initial = read();
            let light = Theme::light();
            apply(hwnd, &light, light.surface, false);
            let attached = state(hwnd).unwrap();
            let dark = Theme::dark();
            apply(hwnd, &dark, dark.surface, false);
            assert_eq!(state(hwnd), Some(attached));
            assert!(!known_scroll_child(hwnd));
            assert_eq!(*attached, Palette::new(&dark, dark.surface, false, false));
            assert_eq!(read(), initial);
            let move_to = SCROLLINFO {
                cbSize: size_of::<SCROLLINFO>() as u32,
                fMask: SIF_POS,
                nPos: 1456,
                ..Default::default()
            };
            assert_eq!(set_scroll_info(hwnd, SB_VERT, &move_to), 1456);
            assert_eq!(read(), (initial.0, initial.1, initial.2, 1456));
            SetScrollInfo(hwnd, SB_VERT, &si, false);
            let contrast = theme::effective_theme(&light, true, |_| 0);
            apply(hwnd, &contrast, contrast.surface, false);
            assert!(state(hwnd).is_none());
            assert_eq!(read(), initial);
            apply(hwnd, &light, light.surface, false);
            assert!(state(hwnd).is_some());
            DestroyWindow(hwnd).unwrap();
            assert!(state(hwnd).is_none());
        }
    }
}

//! Single cosmetic adapter for Filebox-owned native non-client scrollbars.
//! Never replace WS_VSCROLL/WS_HSCROLL, range, position, drag capture, wheel,
//! keyboard, accessibility or hit testing. DefSubclassProc remains the
//! business/input authority, including the native modal thumb tracking loop.
use rexplorer_core::settings::Theme;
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
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Palette {
    surface: u32,
    rest: u32,
    hot: u32,
    outer: u32,
    card: bool,
}

impl Palette {
    fn new(t: &Theme, surface: u32, card: bool) -> Self {
        Self {
            surface,
            rest: theme::blend(surface, t.text, 0.38),
            hot: theme::blend(surface, t.text, 0.60),
            outer: t.background,
            card,
        }
    }
}

unsafe fn state(hwnd: HWND) -> Option<*mut Palette> {
    let mut data = 0;
    (GetWindowSubclass(hwnd, Some(subclass), ID, Some(&mut data)).as_bool() && data != 0)
        .then_some(data as *mut Palette)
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
        let palette = Palette::new(t, surface, card);
        if let Some(ptr) = previous {
            if *ptr != palette {
                *ptr = palette;
            }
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
// SetScrollInfo, arbitrary timer or per-file resource allocation.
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

unsafe fn paint_lane(hwnd: HWND, dc: HDC, p: Palette, vertical: bool, frame: Frame) -> bool {
    let Frame {
        origin,
        mirrored,
        cursor,
        dpi,
    } = frame;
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
        return false;
    }
    let r = info.rcScrollBar;
    let pressed = info.rgstate.iter().any(|s| s & STATE_SYSTEM_PRESSED.0 != 0);
    let hot = pressed || cursor.is_some_and(|pt| contains(r, pt));
    let lane = layout::Rect::from_edges(r.left, r.top, r.right, r.bottom);
    let Some(thumb) = layout::scroll_thumb(
        lane,
        vertical,
        info.xyThumbTop,
        info.xyThumbBottom,
        dpi,
        hot,
    ) else {
        return false;
    };
    let local = |r: RECT| rtl::screen_to_local(r, origin, mirrored);
    let bar = local(r);
    let saved = SaveDC(dc);
    if saved == 0 {
        return false;
    }
    let _ = IntersectClipRect(dc, bar.left, bar.top, bar.right, bar.bottom);
    let brush = CreateSolidBrush(COLORREF(p.surface));
    if brush.is_invalid() {
        let _ = RestoreDC(dc, saved);
        return false;
    }
    let _ = FillRect(dc, &bar, brush);
    let _ = DeleteObject(brush.into());
    let thumb = local(crate::ui::native_rect(thumb));
    let radius = ((thumb.right - thumb.left).min(thumb.bottom - thumb.top)) / 2;
    theme::fill_round(dc, &thumb, if hot { p.hot } else { p.rest }, radius);
    if hot {
        let extent = if vertical { lane.h } else { lane.w };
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
    let _ = RestoreDC(dc, saved);
    true
}

unsafe fn paint(hwnd: HWND, palette: Palette) {
    if !IsWindowVisible(hwnd).as_bool() {
        return;
    }
    let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
    if style & (WS_VSCROLL.0 | WS_HSCROLL.0) == 0 {
        return;
    }
    let mut bounds = RECT::default();
    if GetWindowRect(hwnd, &mut bounds).is_err() {
        return;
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
        return;
    }
    // Limit our paint to the native scrollbar objects, not the client or
    // sibling divider. Their measured non-client rectangles exclude each other.
    let mut painted = false;
    if style & WS_VSCROLL.0 != 0 {
        painted |= paint_lane(hwnd, dc, palette, true, frame);
    }
    if style & WS_HSCROLL.0 != 0 {
        painted |= paint_lane(hwnd, dc, palette, false, frame);
    }
    ReleaseDC(Some(hwnd), dc);
    if painted && palette.card {
        let radius = theme::card_radius(dpi);
        if radius > 0 {
            theme::paint_frame_corners(hwnd, radius, palette.outer);
        }
    }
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
    let result = DefSubclassProc(hwnd, msg, wp, lp);
    // Native sends may destroy/retheme/re-enter the window. Never retain a
    // borrowed palette across them; resolve the current subclass afterwards.
    if matches!(
        msg,
        WM_NCPAINT
            | WM_PAINT
            | WM_SIZE
            | WM_SHOWWINDOW
            | WM_STYLECHANGED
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
    ) && let Some(ptr) = state(hwnd)
    {
        paint(hwnd, *ptr);
    }
    result
}

#[cfg(test)]
mod tests {
    use windows::Win32::UI::Controls::SetScrollInfo;
    use windows::core::{PCWSTR, w};

    use super::*;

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
            assert_eq!(*attached, Palette::new(&dark, dark.surface, false));
            assert_eq!(read(), initial);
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

//! List views (details, icons, thumbnails), the icon-view image list fed by the thumbs worker, and icon themes.
//! Icon and thumbnail images are rendered on the thumbs worker; the UI thread only copies finished bitmaps.

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use fm_core::icons::{self, IconTheme};
use fm_core::images::ImageCache;
#[cfg(test)]
use fm_core::settings::{remove_ini_key, set_ini_key};
use windows::Win32::Foundation::{COLORREF, SIZE};
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA,
    AC_SRC_OVER,
    AlphaBlend,
    BI_RGB,
    BITMAP,
    BITMAPINFO,
    BITMAPINFOHEADER,
    BLENDFUNCTION,
    CreateCompatibleDC,
    CreateDIBSection,
    DIB_RGB_COLORS,
    DT_CENTER,
    DT_NOCLIP,
    DT_SINGLELINE,
    DT_VCENTER,
    DeleteDC,
    DrawTextW,
    GdiFlush,
    GetObjectW,
    HALFTONE,
    HBITMAP,
    SRCCOPY,
    SelectObject,
    SetBkMode,
    SetStretchBltMode,
    SetTextColor,
    StretchBlt,
    TRANSPARENT,
};
use windows::Win32::UI::HiDpi::GetSystemMetricsForDpi;

use super::*;

pub(crate) const WM_THUMB_DONE: u32 = WM_APP + 7;
/// The system-icon export into the default icon theme has finished.
pub(crate) const WM_ICONS_EXPORTED: u32 = WM_APP + 10;

#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum View {
    Details,
    Small,
    Medium,
    Icons,
    Thumbnails,
    ExtraLarge,
    List,
    Tiles,
    /// A tile variant (one tile per row, three lines), not Explorer's own Content view.
    Content,
}

/// The Ctrl+wheel order, smallest first; Thumbnails sits between Large and Extra large by size.
const STEPS: [View; 9] = [
    View::Content,
    View::Tiles,
    View::Details,
    View::List,
    View::Small,
    View::Medium,
    View::Icons,
    View::Thumbnails,
    View::ExtraLarge,
];

impl View {
    pub fn parse(s: &str) -> View {
        match s.trim() {
            "small" => View::Small,
            "medium" => View::Medium,
            "icons" => View::Icons,
            "thumbnails" => View::Thumbnails,
            "extra-large" => View::ExtraLarge,
            "list" => View::List,
            "tiles" => View::Tiles,
            "content" => View::Content,
            _ => View::Details,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            View::Details => "details",
            View::Small => "small",
            View::Medium => "medium",
            View::Icons => "icons",
            View::Thumbnails => "thumbnails",
            View::ExtraLarge => "extra-large",
            View::List => "list",
            View::Tiles => "tiles",
            View::Content => "content",
        }
    }

    fn pos(self) -> usize {
        STEPS.iter().position(|&v| v == self).unwrap_or(0)
    }

    pub fn next(self) -> View {
        STEPS[(self.pos() + 1) % STEPS.len()]
    }

    /// The neighbour in `STEPS`, clamped at both ends.
    pub fn step(self, bigger: bool) -> View {
        STEPS[if bigger {
            (self.pos() + 1).min(STEPS.len() - 1)
        } else {
            self.pos().saturating_sub(1)
        }]
    }

    /// Image edge in 96-DPI pixels for the icon views; 0 for the views that use the small icons.
    pub fn px(self) -> i32 {
        match self {
            View::Details | View::Small | View::List => 0,
            View::Medium | View::Tiles | View::Content => 48,
            View::Icons => 96,
            View::Thumbnails => 128,
            View::ExtraLarge => 256,
        }
    }

    const COMMANDS: [(View, u16); 9] = [
        (View::Details, CMD_VIEW1),
        (View::Icons, CMD_VIEW1 + 1),
        (View::Thumbnails, CMD_VIEW1 + 2),
        (View::ExtraLarge, CMD_VIEW_XL),
        (View::Medium, CMD_VIEW_MEDIUM),
        (View::Small, CMD_VIEW_SMALL),
        (View::List, CMD_VIEW_LIST),
        (View::Tiles, CMD_VIEW_TILES),
        (View::Content, CMD_VIEW_CONTENT),
    ];

    pub fn command(self) -> u16 {
        Self::COMMANDS.iter().find(|c| c.0 == self).map_or(CMD_VIEW1, |c| c.1)
    }

    pub fn of_command(cmd: u16) -> Option<View> {
        Self::COMMANDS.iter().find(|c| c.1 == cmd).map(|c| c.0)
    }

    /// Horizontal file-row name spacing does not govern vertical grid
    /// labels or the Filebox multi-line tile layout.
    pub(crate) fn horizontal_name(self) -> bool {
        matches!(self, Self::Details | Self::Small | Self::List)
    }

    /// The grid family the view toolbar's Details/Grid segment reports:
    /// the icon views. Tiles/Content are tile rows and List/Small are
    /// text rows; neither side of the segment claims them.
    pub fn is_grid(self) -> bool {
        matches!(
            self,
            View::Medium | View::Icons | View::Thumbnails | View::ExtraLarge
        )
    }
}

/// The header positions a tile shows under its name (Tiles: two, Content: three), from `ncols` header columns.
/// Positions, not titles: the titles are localized.
pub(crate) fn tile_columns(view: View, ncols: usize) -> Vec<u32> {
    let (candidates, most): (&[u32], usize) = match view {
        View::Tiles => (&[2, 3, 1], 2),
        View::Content => (&[1, 2, 3], 3),
        _ => return Vec::new(),
    };
    let mut cols: Vec<u32> = candidates
        .iter()
        .copied()
        .filter(|&c| (c as usize) < ncols)
        .take(most)
        .collect();
    cols.sort();
    cols
}

/// Tiles in one row, from the positions of items 0 and 1: 1 when the second is on another row or has no pitch.
fn per_row(x0: i32, x1: i32, y0: i32, y1: i32, width: i32) -> i32 {
    if y1 != y0 || x1 <= x0 {
        1
    } else {
        ((width - x0) / (x1 - x0)).max(1)
    }
}

/// Tile presentation width in physical pixels. Text never chooses the
/// width: use a density-independent bounded width family (DIP 216/248/288)
/// scaled with the effective text size. Content is intentionally one wide
/// row, bounded by the current pane. Narrow panes degrade without a floor
/// that would force horizontal scrolling. The native control still chooses
/// cell pitch and scrolling; the height is measured separately.
fn tile_width(client: i32, scrollbar: i32, dpi: i32, font_em: f32, content: bool) -> i32 {
    let scale = dpi.max(1) as f32 / 96.0;
    let available =
        (client - scrollbar - (crate::layout::TILE_GAP_X as f32 * scale).round() as i32).max(1);
    let w = crate::layout::native_tile_width(available as f32 / scale, font_em, content);
    ((w * scale).floor() as i32).clamp(1, available)
}

pub(crate) unsafe fn normal_image_size(list: HWND) -> Option<(i32, i32)> {
    let normal = HIMAGELIST(
        SendMessageW(
            list,
            LVM_GETIMAGELIST,
            Some(WPARAM(LVSIL_NORMAL as usize)),
            None,
        )
        .0,
    );
    ui::image_list_size(normal)
}

/// Measure the attached slots once at the native boundary. The same
/// inputs feed tile allocation, drawing and checkbox hit testing.
pub(crate) unsafe fn tile_metrics(
    list: HWND,
    view: View,
    lines: usize,
) -> crate::layout::TileMetrics {
    let dpi = GetDpiForWindow(list).max(1);
    let nominal = (view.px() * dpi as i32 / 96).max(1);
    crate::layout::TileMetrics {
        dpi,
        line: theme::line(dpi),
        lines,
        icon: normal_image_size(list).unwrap_or((nominal, nominal)),
        check: ui::file_check_size(list).unwrap_or((0, 0)),
    }
}

/// Configure the native cell from the measured tile geometry; comctl32
/// continues to own allocation, scrolling, selection and edit controls.
pub(crate) unsafe fn set_tile_info(app: *mut App, list: HWND) {
    let Some(p) = dual::pane_of(app, list) else {
        return;
    };
    let view = p.views.view;
    if !matches!(view, View::Tiles | View::Content) {
        return;
    }
    let dpi = GetDpiForWindow((*app).hwnd).max(1);
    let mut rc = RECT::default();
    let _ = GetClientRect(list, &mut rc);
    // A newly created hidden control may not have a meaningful width yet.
    // Its first real sizing pass applies the constraint.
    if rc.right <= rc.left {
        return;
    }
    let cols = nav::source_of(app, p.tab).map_or(usize::MAX, |s| s.column_count());
    let metrics = tile_metrics(list, view, 1 + tile_columns(view, cols).len());
    let info = LVTILEVIEWINFO {
        cbSize: size_of::<LVTILEVIEWINFO>() as u32,
        dwMask: LVTVIM_COLUMNS | LVTVIM_TILESIZE | LVTVIM_LABELMARGIN,
        dwFlags: LVTVIF_FIXEDSIZE,
        cLines: (metrics.lines - 1) as i32,
        sizeTile: SIZE {
            cx: tile_width(
                rc.right - rc.left,
                // GetClientRect already excludes a visible scrollbar.
                if GetWindowLongW(list, GWL_STYLE) as u32 & WS_VSCROLL.0 == 0 {
                    GetSystemMetricsForDpi(SM_CXVSCROLL, dpi)
                } else {
                    0
                },
                dpi as i32,
                theme::font_em(),
                view == View::Content,
            ),
            cy: metrics.height(),
        },
        rcLabelMargin: RECT {
            left: metrics.pad_x(),
            top: metrics.pad_y(),
            right: metrics.pad_x(),
            bottom: metrics.pad_y(),
        },
    };
    // Both WM_SIZE and layout may arrive for the same dimensions. Don't
    // reset the native tile layout if this constraint is already installed.
    let mut old = LVTILEVIEWINFO {
        cbSize: info.cbSize,
        dwMask: info.dwMask,
        ..Default::default()
    };
    if SendMessageW(
        list,
        LVM_GETTILEVIEWINFO,
        None,
        Some(LPARAM(&mut old as *mut _ as isize)),
    )
    .0 != 0
        && old.dwFlags == info.dwFlags
        && old.sizeTile == info.sizeTile
        && old.cLines == info.cLines
        && old.rcLabelMargin == info.rcLabelMargin
    {
        return;
    }
    SendMessageW(
        list,
        LVM_SETTILEVIEWINFO,
        None,
        Some(LPARAM(&info as *const _ as isize)),
    );
}

/// (whole notches, remainder) after adding a wheel delta; 120 is one notch, high-resolution wheels send less.
fn wheel_steps(acc: i32, delta: i16) -> (i32, i32) {
    let total = acc + delta as i32;
    (total / 120, total % 120)
}

/// Ctrl+wheel: one view step per notch, bigger when scrolling up.
pub(crate) unsafe fn on_ctrl_wheel(app: *mut App, delta: i16) {
    let (steps, rest) = wheel_steps((*app).views.wheel, delta);
    (*app).views.wheel = rest;
    let mut v = (*app).views.view;
    for _ in 0..steps.abs() {
        v = v.step(steps > 0);
    }
    if v != (*app).views.view {
        set_view(app, v);
    }
}

const UNKNOWN: i32 = -1;
const REQUESTED: i32 = -2;
/// Rendering failed (the worker's terminal `None` outcome): the placeholder
/// stays and the row is not re-requested while it remains in the window —
/// an immediate UNKNOWN would re-ask on the next paint and spin on a file
/// that cannot render. Leaving the window (scroll away and back) or a
/// reset returns it to UNKNOWN, which is the retry.
const FAILED: i32 = -3;

/// Slot after a failed outcome lands: only a row still waiting moves.
fn slot_after_failure(slot: i32) -> i32 {
    if slot == REQUESTED { FAILED } else { slot }
}

/// A failed row retries when it leaves the rendered window. Pending rows
/// retain their attempt until the worker really terminates it.
fn slot_after_leaving_window(slot: i32) -> i32 {
    if slot == FAILED { UNKNOWN } else { slot }
}
const LOOKAHEAD: i32 = 16;
const TALL_MAX: i32 = 1500;

/// The target pane's resolved density, independent of keyboard focus.
pub(crate) unsafe fn pane_density(app: *mut App, tab: usize) -> crate::layout::Density {
    if let Some(Source::Shell(l)) = nav::source_of(app, tab)
        && let Some(density) = l.presentation.density()
    {
        return density;
    }
    crate::layout::Density::resolve(&(*app).profile.density, (*app).profile.compact_view)
}

/// Source kinds rendered by the native ListView. Home replaces the focused
/// ListView with its own page, but when lent/unfocused it may show rows.
unsafe fn wants_images(app: *mut App, tab: usize, view: View, home_page: bool) -> bool {
    view.px() > 0
        && match nav::source_of(app, tab) {
            Some(Source::Shell(l)) => !home_page || !nav::is_home(l),
            Some(Source::Archive(_) | Source::Search(_) | Source::Sftp(_)) => true,
            _ => false,
        }
}

struct ThemeIcons {
    theme: IconTheme,
    list: HIMAGELIST,
    /// Image list index per theme bitmap (keyed by HBITMAP value).
    index: HashMap<isize, i32>,
}

pub(crate) struct Views {
    pub view: View,
    /// The pane currently has a Name-only Column Browser native header.
    pub(crate) column_adapter: bool,
    /// Ctrl+wheel delta not yet worth a whole notch.
    wheel: i32,
    /// LVSIL_NORMAL list for the icon views; index 0 is the transparent placeholder.
    normal: HIMAGELIST,
    size: i32,
    /// Image index per item of the active listing, or UNKNOWN / REQUESTED / FAILED.
    slots: Vec<i32>,
    /// This pane's image-budget quota in bytes (0 = released/hidden).
    quota: u64,
    /// Current attempt per pending row. The worker's reservations, not this
    /// map, account actual live queued/active/result resources.
    pending: HashMap<usize, thumbs::Attempt>,
    failed: HashSet<usize>,
    /// Image-list index minus one -> the row currently owning the slot.
    owners: Vec<usize>,
    visible: Range<usize>,
    retry_images: bool,
    /// Goes into the high bits of each request id, so deliveries for an older listing are recognised.
    token: usize,
    /// Bytes of archive members this listing's thumbnails have asked to extract (archive_view::VIEW_MAX).
    member_bytes: u64,
    thumbs: Option<thumbs::Thumbs>,
    /// Details' row icons (`source::small_icon`).
    pub(crate) row_icons: Option<crate::row_icons::RowIcons>,
    /// The values of the columns filebox works out itself (`own_cols`).
    pub(crate) own: crate::own_cols::State,
    cache: ImageCache,
    icon_theme: Option<ThemeIcons>,
    /// The list small-icon indices refer to: the system image list, or the icon theme's.
    small: HIMAGELIST,
    /// What LVSIL_SMALL really holds: each small icon centered in a row-high cell, so details rows get the
    /// height of these images (28 px at 96 DPI) instead of the icons' 16 px.
    tall: HIMAGELIST,
    /// Small-icon index to `tall` index, filled on first use.
    tall_index: HashMap<i32, i32>,
    /// `small` was handed to this list (`set_small_source`).
    pub(crate) small_set: bool,
}

impl Views {
    pub fn new(view: View) -> Views {
        Views {
            view,
            column_adapter: false,
            wheel: 0,
            normal: HIMAGELIST::default(),
            size: 0,
            slots: Vec::new(),
            token: 0,
            member_bytes: 0,
            thumbs: None,
            row_icons: None,
            own: Default::default(),
            quota: 0,
            pending: HashMap::new(),
            failed: HashSet::new(),
            owners: Vec::new(),
            visible: 0..0,
            retry_images: false,
            cache: ImageCache::new(0),
            icon_theme: None,
            small: HIMAGELIST::default(),
            tall: HIMAGELIST::default(),
            tall_index: HashMap::new(),
            small_set: false,
        }
    }
}

impl Views {
    #[cfg(test)]
    pub(crate) fn token(&self) -> usize {
        self.token
    }

    /// A new listing's token, from one counter for every `Views`, so two lists' requests never share one.
    pub(crate) fn renew_token(&mut self) {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(1);
        self.token = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed) & 0x7FFF_FFFF;
    }
}

fn measured_row_px(dpi: u32, density: crate::layout::Density) -> i32 {
    crate::layout::Metrics {
        dpi,
        font_em: theme::font_em(),
        line_px: theme::line(dpi),
    }
    .row_px(density)
}

/// Physical row height of the current listing (including density override).
pub(crate) unsafe fn active_row_px(app: *mut App) -> i32 {
    measured_row_px(
        GetDpiForWindow((*app).hwnd),
        pane_density(app, (*app).active),
    )
}

/// What the list adds to its image height for a row, in pixels.
const ROW_PAD: i32 = 1;

/// Makes `src` the list small-icon indices refer to, shown through the row-high list.
pub(crate) unsafe fn set_small_source(app: *mut App, src: HIMAGELIST) {
    set_small_source_in(app, &mut dual::focused(app), src);
}

/// `set_small_source` for pane `p`'s list.
pub(crate) unsafe fn set_small_source_in(app: *mut App, p: &mut dual::PaneRef, src: HIMAGELIST) {
    p.views.small = src;
    p.views.small_set = true;
    rebuild_tall_in(app, p);
}

/// (Re)creates the row-high list for the window's DPI; its images are made again as rows ask for them.
pub(crate) unsafe fn rebuild_tall(app: *mut App) {
    rebuild_tall_in(app, &mut dual::focused(app));
}

/// `rebuild_tall` for pane `p`'s list.
pub(crate) unsafe fn rebuild_tall_in(app: *mut App, p: &mut dual::PaneRef) {
    if p.views.small.is_invalid() {
        return;
    }
    // The icon follows the window's display scale, whatever size the source list was made at (the system's small
    // list keeps the scale the process started with). The row holds a line of text, so its height follows the text
    // size.
    let dpi = GetDpiForWindow((*app).hwnd);
    let w = crate::layout::small_icon_px(dpi);
    let h = (measured_row_px(dpi, pane_density(app, p.tab)) - ROW_PAD).max(w);
    let tall = ImageList_Create(w, h, ILC_COLOR32, 64, 64);
    let old = std::mem::replace(&mut p.views.tall, tall);
    p.views.tall_index.clear();
    SendMessageW(
        p.list,
        LVM_SETIMAGELIST,
        Some(WPARAM(LVSIL_SMALL as usize)),
        Some(LPARAM(tall.0)),
    );
    release_bound_images(p.list, LVSIL_SMALL as usize, old);
}

/// Apply a changed folder/profile density only when the target pane's row
/// height really changes; otherwise preserve its native icon cache.
pub(crate) unsafe fn refresh_row_density(app: *mut App) {
    let lists = [Some((*app).list), dual::other_list(app)];
    let dpi = GetDpiForWindow((*app).hwnd);
    let w = crate::layout::small_icon_px(dpi);
    for list in lists.into_iter().flatten() {
        let Some(mut p) = dual::pane_of(app, list) else {
            continue;
        };
        if p.views.small.is_invalid() {
            continue;
        }
        let wanted = (measured_row_px(dpi, pane_density(app, p.tab)) - ROW_PAD).max(w);
        let (mut old_w, mut old_h) = (0, 0);
        let _ = ImageList_GetIconSize(p.views.tall, Some(&mut old_w), Some(&mut old_h));
        if p.views.tall.is_invalid() || (old_w, old_h) != (w, wanted) {
            rebuild_tall_in(app, &mut p);
            let _ = InvalidateRect(Some(list), None, false);
        }
    }
}

/// The row-high image showing small icon `index` in pane `p`'s list.
pub(crate) unsafe fn tall_icon(app: *mut App, p: &mut dual::PaneRef, index: i32) -> i32 {
    let v = &mut *p.views;
    if index < 0 || crate::jobs::closing() {
        return index;
    }
    if v.tall.is_invalid() {
        return fm_core::item::split_icon(index).0; // the overlay bits are not an image index
    }
    if let Some(&t) = v.tall_index.get(&index) {
        return t;
    }
    if ImageList_GetImageCount(v.tall) >= TALL_MAX {
        rebuild_tall_in(app, p); // bounded: every row asks for its icon again
        let _ = InvalidateRect(Some(p.list), None, false);
    }
    let v = &mut *p.views;
    let (mut w, mut h) = (0, 0);
    let _ = ImageList_GetIconSize(v.tall, Some(&mut w), Some(&mut h));
    let Some((bmp, bits)) = dib(w, h) else {
        return 0;
    };
    let dc = CreateCompatibleDC(None);
    let old = SelectObject(dc, bmp.into());
    let (base, overlay) = fm_core::item::split_icon(index);
    draw_small(dc, bits, v.small, base, overlay, w, (h - w) / 2);
    let _ = GdiFlush();
    SelectObject(dc, old);
    let _ = DeleteDC(dc);
    let cloud = fm_core::item::cloud_of(index);
    if cloud != 0 {
        let m = (w * 5 / 8).max(6);
        cloud_mark(
            std::slice::from_raw_parts_mut(bits, (w * h * 4) as usize),
            w,
            h,
            ((h - w) / 2 + w - m).max(0),
            m,
            cloud,
        );
    }
    let t = ImageList_Add(v.tall, bmp, None).max(0);
    let _ = DeleteObject(bmp.into());
    v.tall_index.insert(index, t);
    t
}

/// Draws image `base` of `small` with shell overlay `overlay` as a `px`-pixel square at (0, `y`) of the DIB selected
/// in `dc`, whose pixels are `dst` (`px` wide): as it is when the list's images are that size, scaled otherwise (the
/// window's display scale changed since the list was made).
unsafe fn draw_small(
    dc: HDC,
    dst: *mut u8,
    small: HIMAGELIST,
    base: i32,
    overlay: u32,
    px: i32,
    y: i32,
) {
    // INDEXTOOVERLAYMASK: the overlay image's 1-based index goes in bits 8-11 of the draw style.
    let style = ILD_TRANSPARENT | ILD_PRESERVEALPHA | IMAGE_LIST_DRAW_STYLE(overlay << 8);
    let (mut sw, mut sh) = (0, 0);
    let _ = ImageList_GetIconSize(small, Some(&mut sw), Some(&mut sh));
    if sw == px && sh == px {
        let _ = ImageList_Draw(small, base, dc, 0, y, style);
        return;
    }
    // ILD_SCALE takes the nearest pixel, which drops an icon's thin lines (a pale page, #33): the icon and its overlay
    // are drawn at their list's size and averaged down.
    let (from, _keep) = scale_source(small, px);
    let (mut fs, mut fh) = (0, 0);
    let _ = ImageList_GetIconSize(from, Some(&mut fs), Some(&mut fh));
    let Some((bmp, bits)) = dib(fs, fs) else {
        return;
    };
    let mdc = CreateCompatibleDC(None);
    let old = SelectObject(mdc, bmp.into());
    let _ = ImageList_Draw(from, base, mdc, 0, 0, style);
    let _ = GdiFlush();
    let src = std::slice::from_raw_parts(bits, (fs * fs * 4) as usize);
    resample(
        src,
        fs,
        std::slice::from_raw_parts_mut(dst.add((y * px * 4) as usize), (px * px * 4) as usize),
        px,
    );
    SelectObject(mdc, old);
    let _ = DeleteDC(mdc);
    let _ = DeleteObject(bmp.into());
}

/// Square BGRA image `src` (`s` px) into `dst` (`d` px), each pixel the average of the source pixels it covers.
fn resample(src: &[u8], s: i32, dst: &mut [u8], d: i32) {
    let span = |i: i32| (i * s / d, ((i + 1) * s / d).max(i * s / d + 1));
    for y in 0..d {
        let (y0, y1) = span(y);
        for x in 0..d {
            let (x0, x1) = span(x);
            let mut sum = [0u32; 4];
            for (sy, sx) in (y0..y1).flat_map(|sy| (x0..x1).map(move |sx| (sy, sx))) {
                let i = ((sy * s + sx) * 4) as usize;
                sum.iter_mut().zip(&src[i..i + 4]).for_each(|(a, &b)| *a += b as u32);
            }
            let n = ((y1 - y0) * (x1 - x0)) as u32;
            let o = ((y * d + x) * 4) as usize;
            dst[o..o + 4]
                .iter_mut()
                .zip(sum)
                .for_each(|(p, a)| *p = ((a + n / 2) / n) as u8);
        }
    }
}

/// The list to scale a `px`-pixel small icon from, and what keeps it alive: for the system's small list, the
/// smallest of the system's lists (same image indices, the small one too) that is at least that big, so the icon is
/// scaled down from the nearest detail; any other list (an icon theme's) itself.
/// shortcut: an icon theme's list is scaled, not loaded again at the new size; reload it if themes look soft.
unsafe fn scale_source(small: HIMAGELIST, px: i32) -> (HIMAGELIST, Option<IImageList>) {
    use windows::Win32::UI::Shell::{
        SHGetImageList,
        SHIL_EXTRALARGE,
        SHIL_JUMBO,
        SHIL_LARGE,
        SHIL_SMALL,
    };
    use windows::core::Interface;
    let system = |shil: u32| SHGetImageList::<IImageList>(shil as i32).ok();
    let handle = |l: &IImageList| HIMAGELIST(l.as_raw() as isize);
    if system(SHIL_SMALL).as_ref().map(handle) != Some(small) {
        return (small, None);
    }
    let size = |l: &IImageList| {
        let (mut w, mut h) = (0, 0);
        let _ = unsafe { ImageList_GetIconSize(handle(l), Some(&mut w), Some(&mut h)) };
        w
    };
    let lists = [SHIL_SMALL, SHIL_LARGE, SHIL_EXTRALARGE, SHIL_JUMBO]
        .into_iter()
        .filter_map(system);
    lists
        .filter(|l| size(l) >= px)
        .min_by_key(size)
        .map_or((small, None), |l| (handle(&l), Some(l)))
}

/// The colors and glyphs of the cloud marks: a blue cloud (online-only) or a green filled check (always kept).
fn cloud_glyph(state: u32) -> (u16, [u32; 3]) {
    if state == fm_core::item::CLOUD_PINNED {
        (0xEC61, [0x10, 0x7C, 0x10])
    } else {
        (0xE753, [0xD4, 0x78, 0x00])
    }
}

/// Paints cloud mark `state` (0: none) over the lower left of `bmp`, a premultiplied top-down 32-bit DIB (`dib`,
/// `fit`), as Details' rows show it. Runs on the thumbs worker.
pub(crate) unsafe fn mark_cloud(bmp: HBITMAP, state: u32) {
    let mut bm = BITMAP::default();
    if state == 0
        || GetObjectW(
            bmp.into(),
            size_of::<BITMAP>() as i32,
            Some(&mut bm as *mut _ as *mut c_void),
        ) == 0
        || bm.bmBits.is_null()
        || bm.bmBitsPixel != 32
    {
        return;
    }
    let (w, h) = (bm.bmWidth, bm.bmHeight.abs());
    let m = (w.min(h) * 5 / 16).clamp(10, 48);
    cloud_mark(
        std::slice::from_raw_parts_mut(bm.bmBits as *mut u8, (w * h * 4) as usize),
        w,
        h,
        (h - m).max(0),
        m,
        state,
    );
}

/// Paints the cloud mark `state` (`m` px square) over the lower left of the premultiplied BGRA icon `px` (`w` x
/// `h`, top-down) at row `y`. The glyph is drawn white on black and that gray becomes its alpha, as for menu icons.
/// The always-kept mark is a disc with its check cut out: the cut is painted white first, so the check stays white
/// over any picture and in any theme.
unsafe fn cloud_mark(px: &mut [u8], w: i32, h: i32, y: i32, m: i32, state: u32) {
    let Some((mb, mbits)) = dib(m, m) else { return };
    let dc = CreateCompatibleDC(None);
    let old = SelectObject(dc, mb.into());
    let font = theme::icon_font(96, m);
    let old_font = SelectObject(dc, font.into());
    SetBkMode(dc, TRANSPARENT);
    SetTextColor(dc, COLORREF(0x00FF_FFFF));
    let (glyph, [b, g, r]) = cloud_glyph(state);
    let mut text = [glyph];
    let mut rc = RECT {
        left: 0,
        top: 0,
        right: m,
        bottom: m,
    };
    DrawTextW(
        dc,
        &mut text,
        &mut rc,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOCLIP,
    );
    let _ = GdiFlush();
    SelectObject(dc, old_font);
    let _ = DeleteObject(font.into());
    SelectObject(dc, old);
    let _ = DeleteDC(dc);
    let src = std::slice::from_raw_parts(mbits, (m * m * 4) as usize);
    let alpha: Vec<u32> =
        src.as_chunks::<4>().0.iter().map(|p| p[0].max(p[1]).max(p[2]) as u32).collect();
    let _ = DeleteObject(mb.into());
    let white = if state == fm_core::item::CLOUD_PINNED {
        enclosed(&alpha, m as usize)
    } else {
        vec![0; alpha.len()]
    };
    for my in 0..m.min(h - y) {
        for mx in 0..m.min(w) {
            let s = (my * m + mx) as usize;
            let d = (((y + my) * w + mx) * 4) as usize;
            if d + 3 >= px.len() {
                continue;
            }
            for (a, color) in [(white[s], [0xFF; 3]), (alpha[s], [b, g, r])] {
                if a == 0 {
                    continue;
                }
                for (k, c) in color.into_iter().enumerate() {
                    px[d + k] = (c * a / 255 + px[d + k] as u32 * (255 - a) / 255) as u8;
                }
                px[d + 3] = (a + px[d + 3] as u32 * (255 - a) / 255) as u8;
            }
        }
    }
}

/// For a glyph's coverage `alpha` (`m` x `m`): how much of each pixel is a hole in it, a gap the outside does not reach
/// (the check cut out of a disc); 0 outside the glyph and on it.
fn enclosed(alpha: &[u32], m: usize) -> Vec<u32> {
    let mut outside = vec![false; alpha.len()];
    let mut todo: Vec<usize> = (0..alpha.len())
        .filter(|&i| i % m == 0 || i % m == m - 1 || i / m == 0 || i / m == m - 1)
        .collect();
    while let Some(i) = todo.pop() {
        if outside[i] || alpha[i] >= 128 {
            continue;
        }
        outside[i] = true;
        let (x, y) = (i % m, i / m);
        todo.extend(
            [
                (x > 0).then(|| i - 1),
                (x + 1 < m).then_some(i + 1),
                (y > 0).then(|| i - m),
                (y + 1 < m).then_some(i + m),
            ]
            .into_iter()
            .flatten(),
        );
    }
    alpha
        .iter()
        .zip(&outside)
        .map(|(&a, &out)| if out { 0 } else { 255 - a.min(255) })
        .collect()
}

/// After the list exists: starts the worker, loads the icon theme and applies the saved view.
pub(crate) unsafe fn init(app: *mut App) {
    let a = &mut *app;
    a.views.thumbs = Some(thumbs::start(a.hwnd, WM_THUMB_DONE));
    a.views.row_icons = Some(crate::row_icons::RowIcons::start(a.hwnd));
    if let Some(name) = a.theme.icon_theme.clone() {
        let dpi = GetDpiForWindow(a.hwnd);
        a.views.icon_theme = load_icon_theme(
            &settings::dir().join("icons").join(name),
            crate::layout::small_icon_px(dpi),
        );
        if let Some(list) = a.views.icon_theme.as_ref().map(|t| t.list) {
            set_small_source(app, list);
        }
    }
    if (*app).dual.as_ref().is_some_and(|d| !d.on) {
        // F9 is creating a second, not-yet-visible control. Allocate only
        // when show_other supplies the actual source and active-pair quota.
        set_control_view(app);
    } else {
        apply(app);
    }
    start_icon_export((*app).hwnd, &(*app).theme);
}

/// While the theme uses `icon_theme=default`, exports Windows' own icon for every registered extension in the
/// background (seconds), writes `system-icons.txt` (which lists them and marks the export done; delete it to export
/// again, say after installing a program) and posts WM_ICONS_EXPORTED. Here, not before the window exists, so it has
/// somewhere to post.
fn start_icon_export(hwnd: HWND, t: &Theme) {
    let dir = settings::dir().join("icons").join("default");
    let done = dir.join("system-icons.txt");
    if t.icon_theme.as_deref() != Some("default") || !dir.is_dir() || done.exists() {
        return;
    }
    let hwnd = hwnd.0 as isize;
    std::thread::spawn(move || {
        let _com = fm_core::com::ComInit::mta();
        let exts = icons::export_system_icons(&dir);
        let _ = std::fs::write(done, exts.join("\n"));
        let _ = unsafe {
            PostMessageW(
                Some(HWND(hwnd as *mut c_void)),
                WM_ICONS_EXPORTED,
                WPARAM(0),
                LPARAM(0),
            )
        };
    });
}

/// The export wrote PNGs for types the theme had already cached as missing, and rows keep the generic icon they
/// got: forget the misses and every tab's per-row icons (Shell, Archive, Search); rows ask again as they paint.
pub(crate) unsafe fn on_icons_exported(app: *mut App) {
    let Some(t) = (*app).views.icon_theme.as_mut() else {
        return;
    };
    t.theme.forget_missing();
    for t in (*app).tabs.iter_mut() {
        match &mut t.source {
            Some(Source::Shell(l)) => l.icons.fill(ICON_UNKNOWN),
            Some(Source::Archive(a)) => a.icons.fill(ICON_UNKNOWN),
            Some(Source::Search(s)) => s.icons.fill(ICON_UNKNOWN),
            _ => {}
        }
    }
    let _ = InvalidateRect(Some((*app).list), None, false);
}

/// None when the folder is missing or has neither `folder.png` nor `file.png`: the system icons stay.
unsafe fn load_icon_theme(dir: &std::path::Path, size: i32) -> Option<ThemeIcons> {
    if !dir.is_dir() {
        return None;
    }
    let mut theme = icons::load_theme(dir, size).ok()?;
    if theme.bitmap_for("x", true).is_none() && theme.bitmap_for("x.\u{1}", false).is_none() {
        return None;
    }
    let list = ImageList_Create(size, size, ILC_COLOR32, 16, 16);
    (!list.is_invalid()).then(|| ThemeIcons {
        theme,
        list,
        index: HashMap::new(),
    })
}

/// Small-icon index from the icon theme, or None when no theme is active.
pub(crate) unsafe fn theme_icon(v: &mut Views, item: &ShellItem) -> Option<i32> {
    v.icon_theme.as_ref()?;
    theme_icon_for(v, &item.display_name(), item.is_folder())
}

/// Small-icon index from the icon theme for a name, or None when no theme is active.
pub(crate) unsafe fn theme_icon_for(v: &mut Views, name: &str, folder: bool) -> Option<i32> {
    let t = v.icon_theme.as_mut()?;
    // A theme without folder.png still gives folders its file icon.
    let bmp = t.theme.bitmap_for(name, folder).or_else(|| t.theme.bitmap_for(name, false))?;
    let list = t.list;
    Some(
        *t.index
            .entry(bmp.0 as isize)
            .or_insert_with(|| ImageList_Add(list, bmp, None).max(0)),
    )
}

/// Reserve the actual attached image-list slot, with the existing
/// CheckSpec baseline only while the enabled list is being attached.
unsafe fn grid_check_pitch(app: *mut App, list: HWND, dpi: u32) -> i32 {
    if !(*app).profile.item_checkboxes {
        return 0;
    }
    let attached = ui::file_check_slot(list);
    if attached > 0 {
        attached
    } else {
        (crate::layout::LIST_CHECK_SLOT_DIP * theme::text_dpi(dpi) as i32 / 96).max(1)
    }
}

/// Re-solves icon pitch for the list's current width (resize, pane split):
/// geometry only, no image-list reset, so thumbnails and scroll survive.
pub(crate) unsafe fn resize_grid(app: *mut App, list: HWND) {
    let Some(p) = dual::pane_of(app, list) else {
        return;
    };
    let view = p.views.view;
    let density = pane_density(app, p.tab);
    if matches!(view, View::Tiles | View::Content) {
        set_tile_info(app, list);
        return;
    }
    if view.px() == 0 {
        return;
    }
    let dpi = GetDpiForWindow((*app).hwnd).max(1);
    let mut rc = RECT::default();
    let _ = GetClientRect(list, &mut rc);
    if rc.right <= 0 {
        return;
    }
    let (cx, cy) = crate::layout::icon_pitch(
        rc.right - rc.left,
        crate::layout::Metrics {
            dpi,
            font_em: theme::font_em(),
            line_px: theme::line(dpi),
        },
        theme::text_dpi(dpi),
        view.px(),
        density,
        grid_check_pitch(app, list, dpi),
    );
    SendMessageW(
        list,
        LVM_SETICONSPACING,
        Some(WPARAM(0)),
        Some(LPARAM(((cy as isize) << 16) | cx as isize)),
    );
}

/// Switches the list to `view` without saving it (a folder opening in the view it remembers).
pub(crate) unsafe fn show_view(app: *mut App, view: View) {
    let view = if crate::column_browser::enabled(app) {
        View::Details
    } else {
        view
    };
    // Also re-apply the same icon view when its images were released while
    // hidden (`release_images`): apply recreates the normal list then.
    if (*app).views.view != view {
        (*app).views.view = view;
        apply(app);
    }
}

/// Invalidates the pane's pending work before detaching the native list.
fn invalidate_images(v: &mut Views) {
    let retired = v.token;
    v.renew_token();
    v.pending.clear();
    v.failed.clear();
    v.owners.clear();
    v.visible = 0..v.slots.len();
    v.retry_images = false;
    v.member_bytes = 0;
    if let Some(t) = &v.thumbs {
        t.invalidate();
    }
    // An already-queued old result is no longer needed. Work racing between
    // invalidate and its post is also rejected by the worker's generation.
    if retired != 0 {
        thumbs::DONE.forget_where(|d| d.id >> 32 == retired);
    }
    v.slots.fill(UNKNOWN);
}

/// Detach an app-owned list only if the control still borrows that
/// exact handle. The system's image lists are never destroyed here.
unsafe fn release_bound_images(list: HWND, slot: usize, owned: HIMAGELIST) {
    if owned.is_invalid() {
        return;
    }
    if IsWindow(Some(list)).as_bool()
        && SendMessageW(list, LVM_GETIMAGELIST, Some(WPARAM(slot)), None).0 == owned.0
    {
        SendMessageW(list, LVM_SETIMAGELIST, Some(WPARAM(slot)), Some(LPARAM(0)));
        // Fail closed if a control refuses detachment. A live borrower
        // must never observe a freed handle; process exit reclaims it.
        if SendMessageW(list, LVM_GETIMAGELIST, Some(WPARAM(slot)), None).0 == owned.0 {
            fm_core::diag::event("image-detach-failed", format!("slot={slot}"));
            return;
        }
    }
    let _ = ImageList_Destroy(Some(owned));
}

/// Frees a pane's normal list/cache, keeps its logical view and row count.
/// Invalidations leave active-render and mailbox reservations with their owner.
pub(crate) unsafe fn release_images(v: &mut Views, list: HWND) {
    invalidate_images(v);
    let old = std::mem::take(&mut v.normal);
    v.size = 0;
    v.quota = 0;
    v.cache.clear();
    v.cache.set_capacity(0);
    release_bound_images(list, LVSIL_NORMAL as usize, old);
}

/// Reserve one transparent placeholder before the ListView sees the native list.
unsafe fn placeholder(list: HIMAGELIST, size: i32) -> bool {
    let Some((bmp, bits)) = dib(size, size) else {
        return false;
    };
    *bits.add(3) = 1;
    let index = ImageList_Add(list, bmp, None);
    let _ = DeleteObject(bmp.into());
    index == 0
}

/// Reconcile the pair on source, view, visibility, or DPI transitions; not on
/// every resize/paint. All old/oversized allocations go first; only then can
/// either pane grow into its new share. Pending work has its separate budget.
pub(crate) unsafe fn reconcile_images(app: *mut App) {
    use fm_core::images::{IMAGE_RETENTION_BYTES, cache_cap_bytes, pane_quota, slot_cap};
    let a = &*app;
    let dpi = GetDpiForWindow(a.hwnd) as i32;
    let current = wants_images(app, a.active, a.views.view, !dual::lent(app));
    let other = a
        .dual
        .as_ref()
        .is_some_and(|d| d.on && wants_images(app, d.other, d.views.view, dual::lent(app)));
    let quota = pane_quota(
        IMAGE_RETENTION_BYTES,
        usize::from(current) + usize::from(other),
    );
    let desired = [
        if current {
            (a.views.view.px() * dpi / 96, quota)
        } else {
            (0, 0)
        },
        if other {
            (
                a.dual.as_ref().map_or(0, |d| d.views.view.px()) * dpi / 96,
                quota,
            )
        } else {
            (0, 0)
        },
    ];
    for ((list, v), (size, share)) in dual::all_views(app).into_iter().zip(desired) {
        if (v.size, v.quota) != (size, share) {
            release_images(v, list);
        }
    }
    for ((list, v), (size, share)) in dual::all_views(app).into_iter().zip(desired) {
        if size <= 0 || slot_cap(share, size) == 0 || !v.normal.is_invalid() {
            continue;
        }
        // The list grows one item at a time up to the cap. At large DPI the
        // former initial/grow=64 alone exceeded a whole pane's allowance.
        let normal = ImageList_Create(size, size, ILC_COLOR32, 1, 1);
        if normal.is_invalid() {
            continue;
        }
        if !placeholder(normal, size) {
            let _ = ImageList_Destroy(Some(normal));
            continue;
        }
        v.normal = normal;
        v.size = size;
        v.quota = share;
        v.cache.set_capacity(cache_cap_bytes(share));
        SendMessageW(
            list,
            LVM_SETIMAGELIST,
            Some(WPARAM(LVSIL_NORMAL as usize)),
            Some(LPARAM(normal.0)),
        );
        let _ = InvalidateRect(Some(list), None, false);
        let st = v.cache.stats();
        fm_core::diag::event(
            "image-budget",
            format!(
                "quota={} slot_cap={} cache_cap={} cache_bytes={}",
                share,
                slot_cap(share, size),
                cache_cap_bytes(share),
                st.current_bytes
            ),
        );
    }
}

/// A view intent belongs to the active tab and that tab's current source.
struct ViewTarget {
    tab: std::sync::Arc<std::sync::atomic::AtomicU64>,
    generation: u64,
    source_kind: std::mem::Discriminant<Source>,
    source_generation: u64,
}

fn view_source_generation(source: &Source) -> u64 {
    match source {
        Source::Usage(v) => v.generation,
        _ => source.content_generation().0,
    }
}

impl ViewTarget {
    unsafe fn capture(app: *mut App) -> Option<Self> {
        let a = &*app;
        let tab = a.tabs.get(a.active)?;
        if tab.loading.is_some() {
            return None;
        }
        let source = tab.source.as_ref()?;
        Some(Self {
            tab: tab.latest.clone(),
            generation: tab.latest.load(std::sync::atomic::Ordering::Relaxed),
            source_kind: std::mem::discriminant(source),
            source_generation: view_source_generation(source),
        })
    }

    unsafe fn still_current(&self, app: *mut App) -> bool {
        let a = &*app;
        a.tabs.get(a.active).is_some_and(|tab| {
            std::sync::Arc::ptr_eq(&self.tab, &tab.latest)
                && self.generation == tab.latest.load(std::sync::atomic::Ordering::Relaxed)
                && tab.loading.is_none()
                && tab.source.as_ref().is_some_and(|source| {
                    std::mem::discriminant(source) == self.source_kind
                        && view_source_generation(source) == self.source_generation
                })
        })
    }
}

/// A view command chooses only the current folder (or transient non-folder tab).
pub(crate) unsafe fn set_view(app: *mut App, view: View) {
    let Some(target) = ViewTarget::capture(app) else {
        return;
    };
    // Commit the logical choice before leaving Finder or altering a
    // comparison. A failed folder-store write must leave the view intact.
    if !crate::column_browser::requested(app) {
        nav::flush_columns(app);
    }
    if !target.still_current(app) {
        return;
    }
    if let Some(l) = nav::listing(app) {
        if nav::is_home(l) {
            return;
        }
        let mut presentation = l.presentation;
        presentation.choose_view(view);
        if !nav::commit_presentation(app, presentation) {
            return;
        }
    } else {
        nav::cur(app).transient_view = Some(view);
    }
    if !target.still_current(app) {
        return;
    }
    if crate::column_browser::requested(app) {
        crate::column_browser::leave(app);
    }
    if !target.still_current(app) {
        return;
    }
    // A compare shows in Details only (its column is what a screen reader reads).
    if view != View::Details && crate::compare_view::showing(app) {
        crate::compare_view::clear(app);
    }
    if !target.still_current(app) {
        return;
    }
    if (*app).views.view != view {
        (*app).views.view = view;
        apply(app);
        if !target.still_current(app) {
            return;
        }
        // The header took no widths while the folder was in another view.
        if view == View::Details {
            nav::apply_layout(app);
        }
        if !target.still_current(app) {
            return;
        }
        if !(*app).view.skeleton {
            list::set_groups(app, true);
        }
    }
    if target.still_current(app) {
        ui::update_status(app);
    }
}

/// Resolve the proposed logical view before touching Finder or comparison UI.
/// Composition uses the existing measured listing, not an additional scan.
unsafe fn auto_view_plan(app: *mut App) -> Option<(crate::presentation::resolve::Resolved, View)> {
    let a = &*app;
    let tab = a.tabs.get(a.active)?;
    if tab.loading.is_some() {
        return None;
    }
    let Some(Source::Shell(l)) = &tab.source else {
        return None;
    };
    if nav::is_home(l) || l.composition().and_then(crate::auto_view::classify).is_none() {
        return None;
    }
    // Only view and density enter presentation resolution. The actual
    // folder record (sort, grouping and widths) is saved by commit_presentation.
    let reset = session::FolderView {
        view: String::new(),
        density: l.presentation.saved_density(),
        sort: (0, false),
        group: None,
        cols: Vec::new(),
    };
    let resolved = l.presentation_for(&a.session.folders, Some(&reset));
    if !l.presentation.can_relinquish_view_to(resolved) {
        return None; // an inherited preset already wins
    }
    let view = resolved.view().unwrap_or_else(|| View::parse(&a.profile.view));
    Some((resolved, view))
}

pub(crate) unsafe fn auto_view_available(app: *mut App) -> bool {
    auto_view_plan(app).is_some()
}

/// Auto View relinquishes only this folder's explicit view choice. Shared
/// presets remain authoritative; density keeps its own scope. Save and
/// revalidate before leaving Finder or ending Compare.
pub(crate) unsafe fn apply_auto(app: *mut App) -> bool {
    let Some(target) = ViewTarget::capture(app) else {
        return false;
    };
    // Finder's native Details adapter is not a traditional header intent.
    if auto_view_plan(app).is_none() {
        return false;
    }
    if !crate::column_browser::requested(app) {
        nav::flush_columns(app);
    }
    if !target.still_current(app) {
        return false;
    }
    let Some((resolved, view)) = auto_view_plan(app) else {
        return false;
    };
    if !nav::commit_presentation(app, resolved) {
        return false;
    }
    if !target.still_current(app) {
        return true;
    }
    if crate::column_browser::requested(app) {
        crate::column_browser::leave(app);
    }
    if !target.still_current(app) {
        return true;
    }
    if view != View::Details && crate::compare_view::showing(app) {
        crate::compare_view::clear(app);
    }
    if !target.still_current(app) {
        return true;
    }
    show_view(app, view);
    if !target.still_current(app) {
        return true;
    }
    refresh_row_density(app);
    if !target.still_current(app) {
        return true;
    }
    if view == View::Details {
        nav::apply_layout(app);
    }
    if !target.still_current(app) {
        return true;
    }
    if !(*app).view.skeleton {
        list::set_groups(app, true);
    }
    if target.still_current(app) {
        ui::layout(app);
        ui::update_status(app);
    }
    true
}

/// Puts the current view into the ListView (also after a DPI change).
pub(crate) unsafe fn apply(app: *mut App) {
    reconcile_images(app);
    set_control_view(app);
    let count = nav::source(app).map_or(0, |s| s.len());
    reset(app, count);
    let _ = InvalidateRect(Some((*app).list), None, true);
    ui::sync_view_buttons(app);
}

/// The existing listing and view only changed scale/font. Resource reconciliation
/// invalidates a changed size or quota; keeping the same key preserves bitmaps,
/// pending work and row identity. Navigation/view changes still use `apply`.
pub(crate) unsafe fn apply_scale(app: *mut App) {
    reconcile_images(app);
    set_control_view(app);
    let count = nav::source(app).map_or(0, |source| source.len());
    if (*app).views.slots.len() != count {
        reset(app, count);
    }
    let _ = InvalidateRect(Some((*app).list), None, true);
    ui::sync_view_buttons(app);
}

/// Only the Win32 view/spacing; called for a newly created hidden control
/// without setting up its bitmap resources.
unsafe fn set_control_view(app: *mut App) {
    let a = &*app;
    let list = a.list;
    let view = a.views.view;
    if view.px() == 0 {
        let lv = match view {
            View::Small => LV_VIEW_SMALLICON,
            View::List => LV_VIEW_LIST,
            _ => LV_VIEW_DETAILS,
        };
        SendMessageW(list, LVM_SETVIEW, Some(WPARAM(lv as usize)), None);
    } else {
        let dpi = GetDpiForWindow(a.hwnd).max(1);
        if matches!(view, View::Tiles | View::Content) {
            set_tile_info(app, list);
            SendMessageW(list, LVM_SETVIEW, Some(WPARAM(LV_VIEW_TILE as usize)), None);
        } else {
            // Initial apply and resize consume the identical icon-pitch solver.
            let mut rc = RECT::default();
            let _ = GetClientRect(list, &mut rc);
            let density = pane_density(app, (*app).active);
            let (cx, cy) = crate::layout::icon_pitch(
                rc.right - rc.left,
                crate::layout::Metrics {
                    dpi,
                    font_em: theme::font_em(),
                    line_px: theme::line(dpi),
                },
                theme::text_dpi(dpi),
                view.px(),
                density,
                grid_check_pitch(app, list, dpi),
            );
            SendMessageW(
                list,
                LVM_SETICONSPACING,
                Some(WPARAM(0)),
                Some(LPARAM(((cy as isize) << 16) | cx as isize)),
            );
            SendMessageW(list, LVM_SETVIEW, Some(WPARAM(LV_VIEW_ICON as usize)), None);
        }
    }
}

/// A new listing (navigation, refresh, tab switch) or a new view: every item goes back to the placeholder.
pub(crate) unsafe fn reset(app: *mut App, count: usize) {
    reset_in(app, &mut dual::focused(app), count);
}

/// `reset` for pane `p`'s list.
pub(crate) unsafe fn reset_in(app: *mut App, p: &mut dual::PaneRef, count: usize) {
    use windows::Win32::UI::Controls::{LVM_GETTOOLTIPS, TTM_POP};
    // Every caller replaces or reorders the rows (navigation, sort, filter, refresh): a tip showing is put away, and
    // the one the list keeps for its last row is replaced (`list::forget_tip`).
    let tips = HWND(SendMessageW(p.list, LVM_GETTOOLTIPS, None, None).0 as *mut c_void);
    if !tips.is_invalid() {
        SendMessageW(tips, TTM_POP, None, None);
    }
    crate::list::forget_tip_in(app, p);
    // The rows a drag marked are other items now; the next DragOver marks the one under the pointer.
    p.view.drop_row = None;
    let v = &mut *p.views;
    invalidate_images(v);
    if let Some(r) = &mut v.row_icons {
        r.reset();
    }
    v.slots = vec![UNKNOWN; count];
    v.visible = 0..count;
    if !v.normal.is_invalid()
        && (!ImageList_Remove(v.normal, -1).as_bool() || !placeholder(v.normal, v.size))
    {
        release_images(v, p.list);
    }
}

/// LVN_GETDISPINFO in an icon view: the item's image, requesting it when unknown.
#[allow(clippy::needless_borrow)] // the explicit borrow of a raw-pointer field silences rustc's dangerous_implicit_autorefs
pub(crate) unsafe fn image(app: *mut App, p: &mut dual::PaneRef, i: usize) -> i32 {
    if crate::jobs::closing() || p.views.normal.is_invalid() {
        return 0;
    }
    if p.views.slots.get(i) == Some(&REQUESTED)
        && p.views.pending.get(&i).is_some_and(|a| a.finished())
    {
        p.views.pending.remove(&i);
        p.views.slots[i] = UNKNOWN;
    }
    match p.views.slots.get(i) {
        Some(&UNKNOWN) => request(app, p, i),
        Some(&s) => s.max(0),
        None => 0,
    }
}

/// LVN_ODCACHEHINT: request the visible rows first then pictures in the lookahead.
pub(crate) unsafe fn on_cache_hint(app: *mut App, p: &mut dual::PaneRef, from: i32, to: i32) {
    if p.views.view.px() == 0 || p.views.normal.is_invalid() {
        return;
    }
    let count = p.views.slots.len();
    let screen = on_screen(p);
    let first = screen.start.min(from);
    let span = screen.end.max(to + 1) - first;
    let win = thumbs::visible_range(first, span, count, LOOKAHEAD);
    let v = &mut *p.views;
    v.visible = thumbs::visible_range(first, span, count, 0);
    if let Some(t) = &v.thumbs {
        t.set_window(win.clone());
    }
    // Only terminal failed rows are reset on scroll. In-flight identities
    // remain pending until their own reservation finishes; O(pending/failed),
    // not O(directory length), per scroll.
    let slots = &mut v.slots;
    v.failed.retain(|&i| {
        if win.contains(&i) {
            true
        } else {
            if let Some(slot) = slots.get_mut(i) {
                *slot = slot_after_leaving_window(*slot);
            }
            false
        }
    });
    v.pending.retain(|&i, attempt| {
        if attempt.finished() {
            if let Some(slot) = slots.get_mut(i) {
                *slot = UNKNOWN;
            }
            false
        } else {
            true
        }
    });
    for i in thumbs::visible_range(from, to - from + 1, count, 0) {
        if p.views.slots[i] == UNKNOWN {
            request(app, p, i);
        }
    }
    for i in thumbs::visible_range(from, to - from + 1, count, LOOKAHEAD) {
        if p.views.slots[i] == UNKNOWN && row_key(app, p.tab, i).is_some_and(|k| is_picture(&k)) {
            request(app, p, i);
        }
    }
}

/// The items an icon view has on screen, from its scroll position: after a thumbnail lands, its redraw can make
/// LVN_ODCACHEHINT shrink to that one item.
unsafe fn on_screen(p: &dual::PaneRef) -> std::ops::Range<i32> {
    let list = p.list;
    let mut origin = POINT::default();
    SendMessageW(
        list,
        LVM_GETORIGIN,
        None,
        Some(LPARAM(&mut origin as *mut POINT as isize)),
    );
    let mut rc = RECT::default();
    let _ = GetClientRect(list, &mut rc);
    let (per_row, cy) = if matches!(p.views.view, View::Tiles | View::Content) {
        // Tile sizes follow their text: the grid is read from where items 0, 1 and the first of the next row sit.
        let count = p.views.slots.len() as i32;
        if count < 2 {
            return 0..count;
        }
        let pos = |i: i32| {
            let mut p = POINT::default();
            SendMessageW(
                list,
                LVM_GETITEMPOSITION,
                Some(WPARAM(i as usize)),
                Some(LPARAM(&mut p as *mut POINT as isize)),
            );
            p
        };
        let (p0, p1) = (pos(0), pos(1));
        let per = per_row(p0.x, p1.x, p0.y, p1.y, rc.right);
        (
            per,
            if per < count {
                pos(per).y - p0.y
            } else {
                rc.bottom
            },
        )
    } else {
        let space = SendMessageW(list, LVM_GETITEMSPACING, Some(WPARAM(0)), None).0 as u32;
        let cx = (space & 0xFFFF).max(1) as i32;
        ((rc.right / cx).max(1), (space >> 16).max(1) as i32)
    };
    let cy = cy.max(1);
    let top = origin.y.max(0);
    top / cy * per_row..(top + rc.bottom) / cy * per_row + per_row
}

fn cache_key(view: View, size: i32, parsing: &str) -> String {
    format!("{}:{size}:{parsing}", view.name())
}

/// Whether `key` (`cache_key`) is an image of `parsing`, in any view and size.
fn is_key_of(key: &str, parsing: &str) -> bool {
    key.splitn(3, ':').nth(2).is_some_and(|p| p.eq_ignore_ascii_case(parsing))
}

/// "Never thumbnails" changed: the cached thumbnails (or icons) of every view are not what is asked for now.
pub(crate) unsafe fn forget_all(app: *mut App) {
    // The profile applies to both panes, including a hidden second pane.
    // Invalidate old requests/slots and detach every normal list before
    // rebuilding with the existing per-visible-pane quota. No stale cached
    // content thumbnail can survive a policy change.
    for (list, v) in dual::all_views(app) {
        release_images(v, list);
    }
    reconcile_images(app);
}

/// WM_SHELL_CHANGE: the cached images of the notified items go (an edited picture), so their reload renders them again.
pub(crate) unsafe fn forget_changed(app: *mut App, items: &[fm_core::com::Pidl]) {
    use windows::Win32::UI::Shell::{SHGetNameFromIDList, SIGDN_DESKTOPABSOLUTEPARSING};
    let names: Vec<String> = items
        .iter()
        .filter_map(|p| {
            SHGetNameFromIDList(p.as_ptr(), SIGDN_DESKTOPABSOLUTEPARSING)
                .ok()
                .map(|s| fm_core::com::take_cotaskmem_string(s))
        })
        .filter(|n| !n.is_empty())
        .collect();
    if !names.is_empty() {
        let lower: Vec<String> = names.iter().map(|n| n.to_lowercase()).collect();
        // Both panes' caches: the other one may show the same files.
        for (_, v) in crate::dual::all_views(app) {
            v.cache.forget(|k| names.iter().any(|n| is_key_of(k, n)));
            crate::own_cols::forget(v, &lower);
        }
    }
}

/// Whether the file is a picture by its extension (no registry access).
fn is_picture(parsing: &str) -> bool {
    fm_core::preview::is_image(
        std::path::Path::new(parsing).extension().and_then(|e| e.to_str()).unwrap_or(""),
    )
}

/// Row `i`'s name for the image cache: its parsing name, or an archive member's path inside its archive.
unsafe fn row_key(app: *mut App, t: usize, i: usize) -> Option<String> {
    match nav::source_of(app, t)? {
        Source::Shell(l) => l.items.get(i).cloned().map(|it| it.parsing_name()),
        Source::Archive(a) => {
            a.rows.get(i).map(|e| format!("{}\\{}", a.listing.archive.display(), e.path))
        }
        Source::Search(s) => s.rows.get(i).map(|r| r.item.clone()).map(|item| item.parsing_name()),
        _ => None,
    }
}

/// Either grow below the byte/count cap, or reuse an index belonging to a
/// row outside the visible window. Visible images are never wiped on a hint.
#[derive(Debug, PartialEq, Eq)]
enum ImagePlacement {
    Append,
    Reuse(usize),
}

fn placement_for(
    capacity: usize,
    owners: &[usize],
    visible: &Range<usize>,
    row: usize,
) -> Option<ImagePlacement> {
    if owners.len() < capacity {
        return Some(ImagePlacement::Append);
    }
    if !visible.contains(&row) {
        // Lookahead never churns filled retained slots; the on-screen row
        // is the only reason to replace a landed off-screen image.
        return None;
    }
    owners.iter().position(|row| !visible.contains(row)).map(ImagePlacement::Reuse)
}

fn placement(v: &Views, row: usize) -> Option<ImagePlacement> {
    if v.normal.is_invalid() {
        return None;
    }
    let capacity = fm_core::images::slot_cap(v.quota, v.size).saturating_sub(1);
    placement_for(capacity, &v.owners, &v.visible, row)
}

/// None means native insertion failed. A full list is handled by
/// `placement` before this call, not by wiping the entire image list.
unsafe fn place_image(
    v: &mut Views,
    row: usize,
    bmp: HBITMAP,
    place: ImagePlacement,
) -> Option<i32> {
    let index = match place {
        ImagePlacement::Append => {
            let index = ImageList_Add(v.normal, bmp, None);
            if index as usize != v.owners.len() + 1 {
                if index >= 0 {
                    let _ = ImageList_Remove(v.normal, index);
                }
                return None;
            }
            v.owners.push(row);
            index
        }
        ImagePlacement::Reuse(slot) => {
            let index = slot as i32 + 1;
            if !ImageList_Replace(v.normal, index, bmp, None).as_bool() {
                return None;
            }
            let old = std::mem::replace(&mut v.owners[slot], row);
            if let Some(s) = v.slots.get_mut(old) {
                *s = UNKNOWN;
            }
            index
        }
    };
    v.slots[row] = index;
    Some(index)
}

fn fail_image(v: &mut Views, i: usize) {
    if let Some(slot) = v.slots.get_mut(i) {
        *slot = slot_after_failure(REQUESTED);
        v.failed.insert(i);
    }
}

/// From the cache when possible (image index), else queued on the worker (placeholder until it lands).
unsafe fn request(app: *mut App, p: &mut dual::PaneRef, i: usize) -> i32 {
    let token = p.views.token;
    let Some(identity) = nav::source_of(app, p.tab).and_then(|s| crate::context_menu::row(s, i))
    else {
        return 0;
    };
    let Some(parsing) = row_key(app, p.tab, i) else {
        return 0;
    };
    // Shell parsing names may pump messages; do not index an obsolete row.
    if p.views.token != token
        || p.views.slots.get(i).is_none()
        || nav::source_of(app, p.tab).and_then(|s| crate::context_menu::row(s, i)).as_ref()
            != Some(&identity)
    {
        return 0;
    }
    let v = &mut *p.views;
    let Some(place) = placement(v, i) else {
        return 0;
    };
    let never = (*app).profile.never_thumbnails;
    let key = cache_key(v.view, v.size, &parsing);
    if let Some(bmp) = v.cache.get(&key) {
        if let Some(index) = place_image(v, i, bmp, place) {
            return index;
        }
        fail_image(v, i);
        return 0;
    }
    let Some(t) = &v.thumbs else { return 0 };
    if !t.in_window(i) {
        return 0;
    }
    let id = (v.token << 32) | i;
    let attempt = match nav::source_of(app, p.tab) {
        Some(Source::Shell(l)) => {
            let icon_only = never
                || (matches!(
                    v.view,
                    View::Icons | View::Medium | View::Tiles | View::Content
                ) && !is_picture(&parsing));
            let Some(item) = l.items.get(i) else { return 0 };
            t.request(id, l.folder.child_pidl(item), v.size, icon_only)
        }
        Some(Source::Search(s)) => {
            let icon_only = never
                || (matches!(
                    v.view,
                    View::Icons | View::Medium | View::Tiles | View::Content
                ) && !is_picture(&parsing));
            let Some(row) = s.rows.get(i) else { return 0 };
            t.request(id, source::row_pidl(row), v.size, icon_only)
        }
        // Archive extraction is charged only after request admission.
        Some(Source::Archive(a)) => {
            let Some(e) = a.rows.get(i) else { return 0 };
            let Some(abs) = archive_view::member_pidl(e) else {
                return 0;
            };
            let picture = !never && archive_view::showable(e, false);
            let cached = picture && archive_view::shown(&a.listing.archive, e);
            if cached
                || (picture
                    && archive_view::thumbnail_fits(a.listing.solid, v.member_bytes, e.size))
            {
                let attempt =
                    t.request_member(id, abs, v.size, a.listing.archive.clone(), e.clone());
                if attempt.is_some() && !cached {
                    v.member_bytes += e.size;
                }
                attempt
            } else {
                t.request(id, abs, v.size, true)
            }
        }
        _ => return 0,
    };
    if let Some(attempt) = attempt {
        v.slots[i] = REQUESTED;
        v.pending.insert(i, attempt);
    } else {
        // A bounded queue or byte reservation can reject an otherwise
        // visible row. Repaint only after a result frees admission capacity.
        v.retry_images = true;
    }
    0
}

unsafe fn retry_deferred_images(app: *mut App) {
    for (list, v) in dual::all_views(app) {
        if std::mem::take(&mut v.retry_images) && !v.normal.is_invalid() {
            let _ = InvalidateRect(Some(list), None, false);
        }
    }
}

/// The pane whose current listing generation is `token`, focused pane first.
unsafe fn pane_with_token<'a>(app: *mut App, token: usize) -> Option<dual::PaneRef<'a>> {
    [
        Some(dual::focused(app)),
        dual::other_list(app).and_then(|l| dual::pane_of(app, l)),
    ]
    .into_iter()
    .flatten()
    .find(|p| p.views.token == token)
}

/// A completion can settle only the exact attempt that asked. A stale
/// bitmap is dropped even if the same row has since asked again.
///
/// A finished bitmap is committed in one step, after its cache key is known:
/// `row_key` asks the shell for a parsing name and may pump messages, and a
/// navigation, sort or view change handled in that pump renews the token and
/// resets slots/pending for a new generation. Placing or caching before the
/// shell call would let the old bitmap land in that new generation (under the
/// new row's key), so identity and key are taken owned first — with no pane
/// borrow held across the call — and token, row and attempt are re-verified on
/// a freshly found pane before anything is placed, settled or cached.
unsafe fn accept_thumb(app: *mut App, mut d: thumbs::Done) {
    let (token, i) = (d.id >> 32, d.id & 0xFFFF_FFFF);
    // No shell call is needed to settle a cancelled or failed attempt, so
    // those finish under this first borrow. A bitmap only copies its tab out;
    // its pending entry stays as the attempt's ownership marker while the
    // shell call below may pump.
    let tab = {
        let Some(p) = pane_with_token(app, token).filter(|p| !p.views.normal.is_invalid()) else {
            return;
        };
        let v = &mut *p.views;
        if v.slots.get(i) != Some(&REQUESTED) || v.pending.get(&i).is_none_or(|a| a.id != d.attempt)
        {
            return;
        }
        if d.cancelled {
            v.pending.remove(&i);
            v.slots[i] = UNKNOWN;
            // The row may already have been scrolled back into view.
            if v.visible.contains(&i) {
                v.retry_images = true;
            }
            return;
        }
        if d.bitmap.is_none() {
            v.pending.remove(&i);
            fail_image(v, i);
            return;
        }
        p.tab
    };
    // Owned identity and cache key for the row the bitmap belongs to. The
    // identity is read before `row_key` can pump; the key is cloned out of
    // the listing before the shell is asked, so both describe the old row
    // even if the pump replaces the listing.
    let identity = nav::source_of(app, tab).and_then(|s| crate::context_menu::row(s, i));
    let key = row_key(app, tab, i);
    // Re-acquire the pane and re-verify before committing. No pane for the
    // token: a new generation owns the slots and pending map now, and this
    // bitmap must not touch them. A different attempt on the row likewise
    // owns it. The token also covers view and image size: changing either
    // releases the images and renews it.
    let Some(p) = pane_with_token(app, token) else {
        return;
    };
    // The row as the pane shows it now (its tab pairing may have moved);
    // `row` reads PIDLs from memory and does not pump.
    let row_now = nav::source_of(app, p.tab).and_then(|s| crate::context_menu::row(s, i));
    let list = p.list;
    let redraw = {
        let v = &mut *p.views;
        if v.slots.get(i) != Some(&REQUESTED) || v.pending.get(&i).is_none_or(|a| a.id != d.attempt)
        {
            return;
        }
        v.pending.remove(&i);
        if row_now != identity || v.normal.is_invalid() {
            // The exact attempt is settled, but its bitmap belongs to a row
            // (or an image list) that is gone: drop it unplaced and uncached,
            // and let the row ask again for what it shows now.
            v.slots[i] = UNKNOWN;
            if v.visible.contains(&i) {
                v.retry_images = true;
            }
            return;
        }
        let Some(bmp) = d.bitmap else {
            fail_image(v, i);
            return;
        };
        // Keep a finished image cached when a scroll left no available slot.
        // Do not trade a visible image for a prefetch that has since gone away.
        if let Some(place) = placement(v, i) {
            if place_image(v, i, bmp, place).is_none() {
                fail_image(v, i);
            }
        } else {
            v.slots[i] = UNKNOWN;
        }
        if let Some(k) = key {
            let bytes = fm_core::images::image_bytes(v.size);
            if let Some(owned) = d.bitmap.take() {
                v.cache.insert(cache_key(v.view, v.size, &k), owned, bytes);
            }
        }
        v.visible.contains(&i) && v.slots.get(i).is_some_and(|s| *s > 0)
    };
    // After the borrows: the redraw message may re-enter.
    if redraw {
        SendMessageW(
            list,
            LVM_REDRAWITEMS,
            Some(WPARAM(i)),
            Some(LPARAM(i as isize)),
        );
    }
}

/// WM_THUMB_DONE: releasing even a stale result can make room for requests
/// from the currently visible panes. Drop its reservation before retry.
pub(crate) unsafe fn on_thumb_done(app: *mut App) {
    if let Some(d) = thumbs::DONE.take((*app).hwnd) {
        accept_thumb(app, d);
    }
    retry_deferred_images(app);
}

/// WM_DESTROY: stop the worker, delete bitmaps already queued for us, free the image lists.
pub(crate) unsafe fn destroy(app: *mut App) {
    let hwnd = (*app).hwnd;
    // Stop both workers before draining their shared mailbox.
    for (list, v) in dual::all_views(app) {
        destroy_views(v, list);
    }
    thumbs::forget(hwnd);
    crate::row_icons::FOUND.forget(hwnd);
}

/// Stops one `Views`' workers and frees its image lists.
unsafe fn destroy_views(v: &mut Views, list: HWND) {
    v.own.stop();
    v.thumbs = None;
    v.row_icons = None;
    release_images(v, list);
    release_bound_images(list, LVSIL_SMALL as usize, std::mem::take(&mut v.tall));
    if let Some(t) = v.icon_theme.take() {
        release_bound_images(list, LVSIL_SMALL as usize, t.list);
    }
    v.small = HIMAGELIST::default();
    v.small_set = false;
    v.tall_index.clear();
}

/// A zeroed (fully transparent) top-down 32-bit DIB and its pixels.
pub(crate) unsafe fn dib(w: i32, h: i32) -> Option<(HBITMAP, *mut u8)> {
    if w <= 0 || h <= 0 {
        return None;
    }
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits = std::ptr::null_mut();
    let bmp = CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
    std::ptr::write_bytes(bits as *mut u8, 0, (w * h * 4) as usize);
    Some((bmp, bits as *mut u8))
}

/// Draws `over` (premultiplied, any size) stretched over the whole `size` square DIB `dst` (premultiplied too, so
/// "over" is plain AC_SRC_OVER). Runs on the thumbs worker.
pub(crate) unsafe fn blend_over(dst: HBITMAP, size: i32, over: HBITMAP) {
    let mut bm = BITMAP::default();
    if GetObjectW(
        over.into(),
        size_of::<BITMAP>() as i32,
        Some(&mut bm as *mut _ as *mut c_void),
    ) == 0
    {
        return;
    }
    let dc = CreateCompatibleDC(None);
    let sdc = CreateCompatibleDC(None);
    let old_d = SelectObject(dc, dst.into());
    let old_s = SelectObject(sdc, over.into());
    let bf = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: 255,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };
    let _ = AlphaBlend(
        dc,
        0,
        0,
        size,
        size,
        sdc,
        0,
        0,
        bm.bmWidth,
        bm.bmHeight.abs(),
        bf,
    );
    let _ = GdiFlush();
    SelectObject(sdc, old_s);
    SelectObject(dc, old_d);
    let _ = DeleteDC(sdc);
    let _ = DeleteDC(dc);
}

/// Shrinks `src` to fit a `size` square (never enlarges) and centers it: image lists need exact-size images.
/// Runs on the thumbs worker.
pub(crate) unsafe fn fit(src: HBITMAP, size: i32) -> Option<HBITMAP> {
    let mut bm = BITMAP::default();
    if GetObjectW(
        src.into(),
        size_of::<BITMAP>() as i32,
        Some(&mut bm as *mut _ as *mut c_void),
    ) == 0
    {
        return None;
    }
    let (w, h) = (bm.bmWidth, bm.bmHeight.abs());
    if w <= 0 || h <= 0 {
        return None;
    }
    let (dst, bits) = dib(size, size)?;
    let scale = (size as f64 / w.max(h) as f64).min(1.0);
    let (dw, dh) = (
        ((w as f64 * scale).round() as i32).max(1),
        ((h as f64 * scale).round() as i32).max(1),
    );
    let (x, y) = ((size - dw) / 2, (size - dh) / 2);
    let dc = CreateCompatibleDC(None);
    let sdc = CreateCompatibleDC(None);
    let old_d = SelectObject(dc, dst.into());
    let old_s = SelectObject(sdc, src.into());
    let bf = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: 255,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };
    let blended =
        bm.bmBitsPixel == 32 && AlphaBlend(dc, x, y, dw, dh, sdc, 0, 0, w, h, bf).as_bool();
    let _ = GdiFlush();
    let px = std::slice::from_raw_parts_mut(bits, (size * size * 4) as usize);
    // A source without alpha (all zero) blends to nothing: copy it opaque instead.
    if !blended || px.as_chunks::<4>().0.iter().all(|p| p[3] == 0) {
        SetStretchBltMode(dc, HALFTONE);
        let _ = StretchBlt(dc, x, y, dw, dh, Some(sdc), 0, 0, w, h, SRCCOPY);
        let _ = GdiFlush();
        for row in y..y + dh {
            for col in x..x + dw {
                px[((row * size + col) * 4 + 3) as usize] = 255;
            }
        }
    }
    SelectObject(sdc, old_s);
    SelectObject(dc, old_d);
    let _ = DeleteDC(sdc);
    let _ = DeleteDC(dc);
    Some(dst)
}

// ---- persistence and the starter icon theme ------------------------------------------------------

/// Removes a key of the profile's section in settings.ini (a sidebar bookmark). The caller updates its
/// in-memory state only on `Ok`: a refused removal (unwritable file, newer format) is still in the file,
/// so the row it backs stays, as a restart would show it again.
pub(crate) fn remove_profile_key(
    profile: &str,
    key: &str,
) -> std::result::Result<(), settings::SettingsError> {
    settings::edit_keys(
        &settings::dir(),
        &[(&format!("profile {profile}"), key, None)],
    )
}

pub(crate) unsafe fn save_profile_key(profile: &str, key: &str, value: &str) {
    let _ = settings::edit_keys(
        &settings::dir(),
        &[(&format!("profile {profile}"), key, Some(value))],
    );
}

/// Set several profile keys in one targeted write.
pub(crate) fn try_save_profile_keys(
    profile: &str,
    pairs: &[(&str, String)],
) -> std::result::Result<(), settings::SettingsError> {
    let section = format!("profile {profile}");
    let edits: Vec<_> = pairs
        .iter()
        .map(|(key, value)| (section.as_str(), *key, Some(value.as_str())))
        .collect();
    settings::edit_keys(&settings::dir(), &edits)
}

const STARTER: [&str; 2] = ["folder", "file"];

/// Writes `icons\default\folder.png` and `file.png` once (when the folder does not exist yet); the export of
/// Windows' own icons starts in `init`, once the window exists.
pub(crate) fn ensure_starter_theme(t: &Theme) {
    let dir = settings::dir().join("icons").join("default");
    if dir.exists() {
        return;
    }
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    for name in STARTER {
        let _ = icons::save_png(
            &starter_icon(name, t),
            32,
            32,
            &dir.join(format!("{name}.png")),
        );
    }
}

/// 32x32 straight-alpha BGRA: a folder silhouette in the accent, or a page tinted toward it.
fn starter_icon(name: &str, t: &Theme) -> Vec<u8> {
    let color = if name == "folder" {
        t.accent
    } else {
        theme::blend(t.secondary_text, t.accent, 0.2)
    };
    // (left, top, right, bottom, radius) rounded rects in pixel units.
    let shapes: &[(f32, f32, f32, f32, f32)] = if name == "folder" {
        &[(2.0, 5.0, 14.0, 11.0, 2.0), (2.0, 8.0, 30.0, 28.0, 3.0)]
    } else {
        &[(6.0, 2.0, 26.0, 30.0, 3.0)]
    };
    let inside = |x: f32, y: f32| {
        shapes.iter().any(|&(l, tp, r, b, rad)| {
            let dx = (l + rad - x).max(x - (r - rad)).max(0.0);
            let dy = (tp + rad - y).max(y - (b - rad)).max(0.0);
            x >= l && x <= r && y >= tp && y <= b && dx * dx + dy * dy <= rad * rad
        })
    };
    let mut px = Vec::with_capacity(32 * 32 * 4);
    for y in 0..32 {
        for x in 0..32 {
            // 4x4 supersampling for smooth corners.
            let hits = (0..16)
                .filter(|s| {
                    inside(
                        x as f32 + (s % 4) as f32 / 4.0 + 0.125,
                        y as f32 + (s / 4) as f32 / 4.0 + 0.125,
                    )
                })
                .count();
            px.extend_from_slice(&[
                (color >> 16) as u8,
                (color >> 8) as u8,
                color as u8,
                (hits * 255 / 16) as u8,
            ]);
        }
    }
    px
}

#[cfg(test)]
#[path = "views_tests.rs"]
mod tests;

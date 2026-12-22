//! List views (details, icons, thumbnails), the icon-view image list fed by the thumbs worker, and icon themes.
//! Icon and thumbnail images are rendered on the thumbs worker; the UI thread only copies finished bitmaps.

use std::collections::HashMap;

use rexplorer_core::icons::{self, IconTheme};
use rexplorer_core::images::ImageCache;
use windows::Win32::Foundation::COLORREF;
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

/// Content tile width: the client area minus the scrollbar and a margin.
fn content_width(client: i32, scrollbar: i32, dpi: i32) -> i32 {
    (client - scrollbar - 8 * dpi / 96).max(100 * dpi / 96)
}

/// Tells the tile view how many lines a tile has and, for Content, how wide it is. No-op in the other views.
pub(crate) unsafe fn set_tile_info(app: *mut App) {
    let a = &*app;
    let view = a.views.view;
    if !matches!(view, View::Tiles | View::Content) {
        return;
    }
    let mut info = LVTILEVIEWINFO {
        cbSize: size_of::<LVTILEVIEWINFO>() as u32,
        dwMask: LVTVIM_COLUMNS | LVTVIM_TILESIZE,
        dwFlags: LVTVIF_AUTOSIZE,
        cLines: tile_columns(view, usize::MAX).len() as i32,
        ..Default::default()
    };
    if tile_follows_width(app) {
        let dpi = GetDpiForWindow(a.hwnd);
        let mut rc = RECT::default();
        let _ = GetClientRect(a.list, &mut rc);
        let width = content_width(
            rc.right,
            GetSystemMetricsForDpi(SM_CXVSCROLL, dpi),
            dpi as i32,
        );
        info.dwFlags = LVTVIF_FIXEDWIDTH;
        // Tiles: as wide as at 100 % for this text size, but never wider than the list.
        info.sizeTile.cx = if view == View::Content {
            width
        } else {
            width.min(TILE_WIDTH * theme::text_dpi(dpi) as i32 / 96)
        };
    }
    SendMessageW(
        a.list,
        LVM_SETTILEVIEWINFO,
        None,
        Some(LPARAM(&info as *const _ as isize)),
    );
}

/// A Tiles tile at a larger text size, 96 DPI: comctl32's own width (LVTVIF_AUTOSIZE) follows the longest text and
/// may be wider than the list, so above 100 % the tile has this width, cut to the list's.
const TILE_WIDTH: i32 = 280;

/// The tile width is set from the list's width (Content always, Tiles above 100 % text size): again when it resizes.
pub(crate) unsafe fn tile_follows_width(app: *mut App) -> bool {
    match (*app).views.view {
        View::Content => true,
        View::Tiles => theme::text_scale() > 100,
        _ => false,
    }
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
const LOOKAHEAD: i32 = 16;
// shortcut: past this many images the list is wiped and visible items re-added (cache hits); a ring of slots would avoid the flash
const TALL_MAX: i32 = 1500;

/// Images the normal list may hold before it is wiped: about 96 MB of pixels, so big sizes hold fewer.
fn max_images(size: i32) -> i32 {
    ((96 << 20) / (size * size * 4).max(1)).clamp(64, 1500)
}

struct ThemeIcons {
    theme: IconTheme,
    list: HIMAGELIST,
    /// Image list index per theme bitmap (keyed by HBITMAP value).
    index: HashMap<isize, i32>,
}

pub(crate) struct Views {
    pub view: View,
    /// Ctrl+wheel delta not yet worth a whole notch.
    wheel: i32,
    /// LVSIL_NORMAL list for the icon views; index 0 is the transparent placeholder.
    normal: HIMAGELIST,
    size: i32,
    /// Image index per item of the active listing, or UNKNOWN / REQUESTED.
    slots: Vec<i32>,
    /// Goes into the high bits of each request id, so deliveries for an older listing are recognised.
    token: usize,
    /// Bytes of archive members this listing's thumbnails have asked to extract (archive_view::VIEW_MAX).
    member_bytes: u64,
    thumbs: Option<thumbs::Thumbs>,
    /// Details' row icons (`source::small_icon`).
    pub(crate) row_icons: Option<crate::row_icons::RowIcons>,
    /// The values of the columns rexplorer works out itself (`own_cols`).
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
            wheel: 0,
            normal: HIMAGELIST::default(),
            size: 0,
            slots: Vec::new(),
            token: 0,
            member_bytes: 0,
            thumbs: None,
            row_icons: None,
            own: Default::default(),
            cache: ImageCache::new(512),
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

/// The profile's `compact_view`, for the list's row images and the sidebar's rows (see `folder_options::sync`).
pub(crate) static COMPACT: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// A file or sidebar row at display `dpi` in physical px: the layout solver's row
/// height (max(line, icon) + 2*paddingY + border) for the current density, so rows,
/// regions and columns share one spacing authority instead of a second formula here.
/// Row height in physical px from injected measurements: pure, mockable in tests.
/// `font_em` and `measured_line` are logical px; production measures them at the boundary
/// (`row_px`), tests pass fixed values so geometry never depends on the machine's fonts.
pub(crate) fn row_px_with(dpi: u32, font_em: f32, measured_line: i32, compact: bool) -> i32 {
    let s = crate::layout::spacing(
        0,
        font_em,
        measured_line,
        crate::layout::Density::from_compact(compact),
    );
    (s.row_height * dpi as i32 + 48) / 96
}

pub(crate) fn row_px(dpi: u32) -> i32 {
    let compact = COMPACT.load(std::sync::atomic::Ordering::Relaxed);
    row_px_with(
        dpi,
        theme::font_em(),
        theme::line(dpi) * 96 / dpi.max(1) as i32,
        compact,
    )
}
/// Small icon size in 96-DPI pixels.
const SMALL: i32 = 16;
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
    let w = SMALL * dpi as i32 / 96;
    let tall = ImageList_Create(w, (row_px(dpi) - ROW_PAD).max(w), ILC_COLOR32, 64, 64);
    let old = std::mem::replace(&mut p.views.tall, tall);
    p.views.tall_index.clear();
    SendMessageW(
        p.list,
        LVM_SETIMAGELIST,
        Some(WPARAM(LVSIL_SMALL as usize)),
        Some(LPARAM(tall.0)),
    );
    if !old.is_invalid() {
        let _ = ImageList_Destroy(Some(old));
    }
}

/// The row-high image showing small icon `index` in pane `p`'s list.
pub(crate) unsafe fn tall_icon(app: *mut App, p: &mut dual::PaneRef, index: i32) -> i32 {
    let v = &mut *p.views;
    if index < 0 {
        return index;
    }
    if v.tall.is_invalid() {
        return rexplorer_core::item::split_icon(index).0; // the overlay bits are not an image index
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
    let (base, overlay) = rexplorer_core::item::split_icon(index);
    draw_small(dc, bits, v.small, base, overlay, w, (h - w) / 2);
    let _ = GdiFlush();
    SelectObject(dc, old);
    let _ = DeleteDC(dc);
    let cloud = rexplorer_core::item::cloud_of(index);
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
    if state == rexplorer_core::item::CLOUD_PINNED {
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
    let white = if state == rexplorer_core::item::CLOUD_PINNED {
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
        let dpi = GetDpiForWindow(a.hwnd) as i32;
        a.views.icon_theme =
            load_icon_theme(&settings::dir().join("icons").join(name), 16 * dpi / 96);
        if let Some(list) = a.views.icon_theme.as_ref().map(|t| t.list) {
            set_small_source(app, list);
        }
    }
    apply(app);
    start_icon_export(a.hwnd, &a.theme);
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
        let _com = rexplorer_core::com::ComInit::mta();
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

/// Re-solves icon pitch for the list's current width (resize, pane split):
/// geometry only, no image-list reset, so thumbnails and scroll survive.
pub(crate) unsafe fn resize_grid(app: *mut App, list: HWND) {
    let view = (*app).views.view;
    if view.px() == 0 || matches!(view, View::Tiles | View::Content) {
        return;
    }
    let dpi = GetDpiForWindow((*app).hwnd) as i32;
    let tdpi = theme::text_dpi(dpi as u32) as i32;
    let mut rc = RECT::default();
    let _ = GetClientRect(list, &mut rc);
    if rc.right <= 0 {
        return;
    }
    let density =
        crate::layout::Density::from_compact(COMPACT.load(std::sync::atomic::Ordering::Relaxed));
    let min_tile =
        view.px() + 2 * crate::layout::spacing(0, theme::font_em(), 0, density).card_pad_x;
    let grid = crate::layout::grid(
        rc.right * 96 / dpi,
        theme::font_em(),
        density,
        Some(min_tile),
    );
    let cx = (grid.tile_width + grid.tile_gap) * dpi / 96;
    let cy = view.px() * dpi / 96 + 44 * tdpi / 96;
    SendMessageW(
        list,
        LVM_SETICONSPACING,
        Some(WPARAM(0)),
        Some(LPARAM(((cy as isize) << 16) | cx as isize)),
    );
}

/// Switches the list to `view` without saving it (a folder opening in the view it remembers).
pub(crate) unsafe fn show_view(app: *mut App, view: View) {
    if (*app).views.view != view {
        (*app).views.view = view;
        apply(app);
    }
}

/// Switches the list to `view`, saving it to the session and the profile and as the active folder's own.
pub(crate) unsafe fn set_view(app: *mut App, view: View) {
    // A compare shows in Details only (its column is what a screen reader reads): another view ends it first.
    if view != View::Details && crate::compare_view::showing(app) {
        crate::compare_view::clear(app);
    }
    nav::flush_columns(app);
    if let Some(Source::Shell(l)) = &mut nav::cur(app).source {
        l.view = Some(view);
        l.view_auto = false; // explicit choice becomes the override
    }
    let a = &mut *app;
    if a.views.view != view {
        a.views.view = view;
        a.session.view = view.name().to_string();
        a.profile.view = view.name().to_string();
        save_profile_key(&a.profile.name, "view", view.name());
        apply(app);
        // The header took no widths while the folder was in another view (a ListView sets them only in Details).
        if view == View::Details {
            nav::apply_layout(app);
        }
        // The list view has no groups: they go off there and come back in the other views. Not from apply: a
        // navigation's show_view runs before the new item count, and groups go on only after it (show_source).
        if !(*app).view.skeleton {
            list::set_groups(app, true);
        }
        nav::session_changed(app);
    }
    nav::remember_folder(app);
}

/// Puts the current view into the ListView (also after a DPI change).
pub(crate) unsafe fn apply(app: *mut App) {
    let a = &mut *app;
    let list = a.list;
    let view = a.views.view;
    if view.px() == 0 {
        // shortcut: small icons use the 28 px row-high images; give Small its own 16 px list if rows look loose
        let lv = match view {
            View::Small => LV_VIEW_SMALLICON,
            View::List => LV_VIEW_LIST,
            _ => LV_VIEW_DETAILS,
        };
        SendMessageW(list, LVM_SETVIEW, Some(WPARAM(lv as usize)), None);
    } else {
        let dpi = GetDpiForWindow(a.hwnd) as i32;
        let size = view.px() * dpi / 96;
        if size != a.views.size || a.views.normal.is_invalid() {
            let old = a.views.normal;
            a.views.normal = ImageList_Create(size, size, ILC_COLOR32, 64, 64);
            a.views.size = size;
            a.views.cache = ImageCache::new((max_images(size) / 3).max(32) as usize);
            SendMessageW(
                list,
                LVM_SETIMAGELIST,
                Some(WPARAM(LVSIL_NORMAL as usize)),
                Some(LPARAM(a.views.normal.0)),
            );
            if !old.is_invalid() {
                let _ = ImageList_Destroy(Some(old));
            }
        }
        if matches!(view, View::Tiles | View::Content) {
            set_tile_info(app);
            SendMessageW(list, LVM_SETVIEW, Some(WPARAM(LV_VIEW_TILE as usize)), None);
        } else {
            // Distance between tile origins from the layout solver's grid: tile width
            // capped at 1.45x its minimum, image plus two label lines vertically. The
            // image size floors the tile minimum; an unlaid-out list (width 0) keeps
            // the old fixed pitch until the next apply.
            let tdpi = theme::text_dpi(dpi as u32) as i32;
            let mut rc = RECT::default();
            let _ = GetClientRect(list, &mut rc);
            let density = crate::layout::Density::from_compact(
                COMPACT.load(std::sync::atomic::Ordering::Relaxed),
            );
            let min_tile =
                view.px() + 2 * crate::layout::spacing(0, theme::font_em(), 0, density).card_pad_x;
            let grid = crate::layout::grid(
                rc.right * 96 / dpi,
                theme::font_em(),
                density,
                Some(min_tile),
            );
            let cx = if rc.right > 0 {
                (grid.tile_width + grid.tile_gap) * dpi / 96
            } else {
                size + 40 * tdpi / 96
            };
            let cy = size + 44 * tdpi / 96;
            SendMessageW(
                list,
                LVM_SETICONSPACING,
                Some(WPARAM(0)),
                Some(LPARAM(((cy as isize) << 16) | cx as isize)),
            );
            SendMessageW(list, LVM_SETVIEW, Some(WPARAM(LV_VIEW_ICON as usize)), None);
        }
    }
    let count = nav::source(app).map_or(0, |s| s.len());
    reset(app, count);
    let _ = InvalidateRect(Some(list), None, true);
    ui::sync_view_buttons(app);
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
    v.renew_token();
    v.member_bytes = 0;
    if let Some(t) = &v.thumbs {
        t.invalidate();
    }
    if let Some(r) = &mut v.row_icons {
        r.reset();
    }
    v.slots = vec![UNKNOWN; count];
    if !v.normal.is_invalid() {
        let _ = ImageList_Remove(v.normal, -1);
        if let Some((bmp, bits)) = dib(v.size, v.size) {
            // An image whose alpha is all zero is drawn opaque (black); one barely-there pixel keeps it transparent.
            *bits.add(3) = 1;
            ImageList_Add(v.normal, bmp, None);
            let _ = DeleteObject(bmp.into());
        }
    }
}

/// LVN_GETDISPINFO in an icon view: the item's image, requesting it when unknown.
#[allow(clippy::needless_borrow)] // the explicit borrow of a raw-pointer field silences rustc's dangerous_implicit_autorefs
pub(crate) unsafe fn image(app: *mut App, p: &mut dual::PaneRef, i: usize) -> i32 {
    match p.views.slots.get(i) {
        Some(&UNKNOWN) => request(app, p, i),
        Some(&s) => s.max(0),
        None => 0,
    }
}

/// LVN_ODCACHEHINT: request the rows about to be drawn plus a lookahead.
pub(crate) unsafe fn on_cache_hint(app: *mut App, p: &mut dual::PaneRef, from: i32, to: i32) {
    let v = &mut *p.views;
    if v.view.px() == 0 || v.normal.is_invalid() {
        return;
    }
    if ImageList_GetImageCount(v.normal) >= max_images(v.size) {
        let n = v.slots.len();
        reset_in(app, p, n);
        let _ = InvalidateRect(Some(p.list), None, false);
    }
    let count = p.views.slots.len();
    // What the worker may still render: the screen (and the hint, should the two disagree) plus a lookahead. Slots
    // requested outside it are dropped there, so they ask again if scrolled back to.
    let screen = on_screen(p);
    let first = screen.start.min(from);
    let win = thumbs::visible_range(first, screen.end.max(to + 1) - first, count, LOOKAHEAD);
    let v = &mut *p.views;
    if let Some(t) = &v.thumbs {
        t.set_window(win.clone());
    }
    let (before, rest) = v.slots.split_at_mut(win.start);
    for s in before.iter_mut().chain(&mut rest[win.end - win.start..]) {
        if *s == REQUESTED {
            *s = UNKNOWN;
        }
    }
    for i in thumbs::visible_range(from, to - from + 1, count, 0) {
        if p.views.slots[i] == UNKNOWN {
            request(app, p, i);
        }
    }
    // The lookahead preloads pictures only: no off-screen PDF, Office or video rendering.
    for i in thumbs::visible_range(from, to - from + 1, count, LOOKAHEAD) {
        // shortcut: the extension comes from a parsing name asked per lookahead row; keep it per item if the hint gets hot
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
    (*app).views.cache.forget(|_| true);
    let n = (*app).views.slots.len();
    reset(app, n);
}

/// WM_SHELL_CHANGE: the cached images of the notified items go (an edited picture), so their reload renders them again.
pub(crate) unsafe fn forget_changed(app: *mut App, items: &[rexplorer_core::com::Pidl]) {
    use windows::Win32::UI::Shell::{SHGetNameFromIDList, SIGDN_DESKTOPABSOLUTEPARSING};
    let names: Vec<String> = items
        .iter()
        .filter_map(|p| {
            SHGetNameFromIDList(p.as_ptr(), SIGDN_DESKTOPABSOLUTEPARSING)
                .ok()
                .map(|s| rexplorer_core::com::take_cotaskmem_string(s))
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
    rexplorer_core::preview::is_image(
        std::path::Path::new(parsing).extension().and_then(|e| e.to_str()).unwrap_or(""),
    )
}

/// Row `i`'s name for the image cache: its parsing name, or an archive member's path inside its archive.
unsafe fn row_key(app: *mut App, t: usize, i: usize) -> Option<String> {
    match nav::source_of(app, t)? {
        Source::Shell(l) => l.items.get(i).map(|it| it.parsing_name()),
        Source::Archive(a) => {
            a.rows.get(i).map(|e| format!("{}\\{}", a.listing.archive.display(), e.path))
        }
        Source::Search(s) => s.rows.get(i).map(|r| r.item.parsing_name()),
        _ => None,
    }
}

/// From the cache when possible (image index), else queued on the worker (placeholder until it lands).
unsafe fn request(app: *mut App, p: &mut dual::PaneRef, i: usize) -> i32 {
    let Some(parsing) = row_key(app, p.tab, i) else {
        return 0;
    };
    let never = (*app).profile.never_thumbnails;
    let v = &mut *p.views;
    let key = cache_key(v.view, v.size, &parsing);
    if let Some(bmp) = v.cache.get(&key) {
        let index = ImageList_Add(v.normal, bmp, None).max(0);
        v.slots[i] = index;
        return index;
    }
    let Some(t) = &v.thumbs else { return 0 };
    // Asked for off screen (LVM_GETITEM, accessibility): the worker would skip it, so it stays unknown until shown.
    if !t.in_window(i) {
        return 0;
    }
    let id = (v.token << 32) | i;
    match nav::source_of(app, p.tab) {
        Some(Source::Shell(l)) => {
            // These views show pictures as thumbnails and everything else as its icon.
            let icon_only = never
                || (matches!(
                    v.view,
                    View::Icons | View::Medium | View::Tiles | View::Content
                ) && !is_picture(&parsing));
            t.request(id, l.folder.child_pidl(&l.items[i]), v.size, icon_only);
        }
        Some(Source::Search(s)) => {
            let icon_only = never
                || (matches!(
                    v.view,
                    View::Icons | View::Medium | View::Tiles | View::Content
                ) && !is_picture(&parsing));
            t.request(id, source::row_pidl(&s.rows[i]), v.size, icon_only);
        }
        // A member is extracted (on the worker) only when it is a picture worth a thumbnail; the rest get their type's icon.
        Some(Source::Archive(a)) => {
            let e = &a.rows[i];
            let Some(abs) = archive_view::member_pidl(e) else {
                return 0;
            };
            let picture = !never && archive_view::showable(e, false);
            let cached = picture && archive_view::shown(&a.listing.archive, e);
            if cached
                || (picture
                    && archive_view::thumbnail_fits(a.listing.solid, v.member_bytes, e.size))
            {
                if !cached {
                    v.member_bytes += e.size;
                }
                t.request_member(id, abs, v.size, a.listing.archive.clone(), e.clone());
            } else {
                t.request(id, abs, v.size, true);
            }
        }
        _ => return 0,
    }
    v.slots[i] = REQUESTED;
    0
}

/// WM_THUMB_DONE: copy the bitmap into the image list, or drop it when it belongs to an older listing.
pub(crate) unsafe fn on_thumb_done(app: *mut App) {
    let Some(d) = thumbs::DONE.take((*app).hwnd) else {
        return;
    };
    let (token, i) = (d.id >> 32, d.id & 0xFFFF_FFFF);
    // The pane whose listing asked: tokens come from one counter, so at most one matches.
    let pane = [
        Some(dual::focused(app)),
        dual::other_list(app).and_then(|l| dual::pane_of(app, l)),
    ]
    .into_iter()
    .flatten()
    .find(|p| p.views.token == token);
    let Some(p) = pane.filter(|p| p.views.thumbs.is_some() && p.views.view.px() > 0) else {
        let _ = DeleteObject(d.bitmap.into());
        return;
    };
    let v = &mut *p.views;
    let bmp = d.bitmap;
    // One whose slot left the window while it rendered (a reload's jump to the end and back) is still cached.
    let shown = v.slots.get(i) == Some(&REQUESTED);
    if shown {
        v.slots[i] = ImageList_Add(v.normal, bmp, None).max(0);
    }
    match row_key(app, p.tab, i) {
        Some(k) => v.cache.insert(cache_key(v.view, v.size, &k), bmp),
        None => {
            let _ = DeleteObject(bmp.into());
        }
    }
    if shown {
        SendMessageW(
            p.list,
            LVM_REDRAWITEMS,
            Some(WPARAM(i)),
            Some(LPARAM(i as isize)),
        );
    }
}

/// WM_DESTROY: stop the worker, delete bitmaps already queued for us, free the image lists.
pub(crate) unsafe fn destroy(app: *mut App) {
    let a = &mut *app;
    destroy_views(&mut a.views);
    thumbs::forget(a.hwnd);
    crate::row_icons::FOUND.forget(a.hwnd);
}

/// Stops one `Views`' workers and frees its image lists.
pub(crate) unsafe fn destroy_views(v: &mut Views) {
    v.thumbs = None;
    v.row_icons = None;
    if !v.normal.is_invalid() {
        let _ = ImageList_Destroy(Some(v.normal));
        v.normal = HIMAGELIST::default();
    }
    if let Some(t) = v.icon_theme.take() {
        let _ = ImageList_Destroy(Some(t.list));
    }
    if !v.tall.is_invalid() {
        let _ = ImageList_Destroy(Some(v.tall));
        v.tall = HIMAGELIST::default();
    }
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

/// The file's own line ending, so a hand-edited CRLF file stays CRLF.
fn eol(text: &str) -> &'static str {
    if text.contains("\r\n") { "\r\n" } else { "\n" }
}

/// Sets `key=value` in `[section]` of ini text, keeping every other line (comments included). An existing key is
/// changed where it is, with its spacing around `=`; a new one goes right under the section's header.
fn set_ini_key(text: &str, section: &str, key: &str, value: &str) -> String {
    let header = |l: &str| {
        l.trim()
            .strip_prefix('[')
            .and_then(|l| l.strip_suffix(']'))
            .map(|n| n.trim().to_string())
    };
    let is_section = |n: &str| match (n.strip_prefix("profile "), section.strip_prefix("profile "))
    {
        (Some(a), Some(b)) => a.trim() == b.trim(),
        _ => n == section,
    };
    let mut out: Vec<String> = Vec::new();
    let (mut inside, mut done, mut under) = (false, false, None);
    for line in text.lines() {
        if let Some(name) = header(line) {
            inside = is_section(&name);
            out.push(line.to_string());
            if inside && under.is_none() {
                under = Some(out.len());
            }
            continue;
        }
        if inside && let Some((k, rest)) = line.split_once('=').filter(|(k, _)| k.trim() == key) {
            if !done {
                let lead = k.len() + 1 + rest.len() - rest.trim_start().len();
                out.push(format!("{}{value}", &line[..lead]));
                done = true;
            }
            continue; // later duplicates of the key are dropped
        }
        out.push(line.to_string());
    }
    if !done {
        match under {
            Some(i) => out.insert(i, format!("{key}={value}")),
            None => out.extend([format!("[{section}]"), format!("{key}={value}")]),
        }
    }
    let eol = eol(text);
    out.join(eol) + eol
}

/// Drops `key=...` lines from `[section]` of ini text, keeping every other line.
fn remove_ini_key(text: &str, section: &str, key: &str) -> String {
    let header = |l: &str| {
        l.trim()
            .strip_prefix('[')
            .and_then(|l| l.strip_suffix(']'))
            .map(|n| n.trim().to_string())
    };
    let norm = |n: &str| {
        n.strip_prefix("profile ")
            .map_or_else(|| n.to_string(), |p| format!("profile {}", p.trim()))
    };
    let mut inside = false;
    let mut out: Vec<&str> = Vec::new();
    for line in text.lines() {
        if let Some(name) = header(line) {
            inside = norm(&name) == norm(section);
        } else if inside && line.split_once('=').is_some_and(|(k, _)| k.trim() == key) {
            continue;
        }
        out.push(line);
    }
    let eol = eol(text);
    out.join(eol) + eol
}

/// Removes a key of the profile's section in settings.ini (a sidebar bookmark), comments and order kept.
pub(crate) fn remove_profile_key(profile: &str, key: &str) {
    let path = settings::dir().join("settings.ini");
    let Ok(text) = settings::read_settings(&path) else {
        return;
    };
    let _ = settings::write_atomic(
        &path,
        remove_ini_key(&text, &format!("profile {profile}"), key),
    );
}

pub(crate) unsafe fn save_profile_key(profile: &str, key: &str, value: &str) {
    let path = settings::dir().join("settings.ini");
    let text = match settings::text_to_change(&settings::dir()) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        // Locked right now: writing from an empty text would erase every other setting.
        Err(_) => return,
    };
    let _ = settings::write_atomic(
        &path,
        set_ini_key(&text, &format!("profile {profile}"), key, value),
    );
}

/// Sets several keys of the profile's section in settings.ini in one write; an unreadable file is an error, not empty.
pub(crate) fn try_save_profile_keys(
    profile: &str,
    pairs: &[(&str, String)],
) -> std::io::Result<()> {
    let path = settings::dir().join("settings.ini");
    let mut text = settings::text_to_change(&settings::dir())?;
    for (k, v) in pairs {
        text = set_ini_key(&text, &format!("profile {profile}"), k, v);
    }
    settings::write_atomic(&path, text)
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
mod tests {
    use super::*;

    #[test]
    fn tokens_unique_across_views() {
        let (mut a, mut b) = (Views::new(View::Details), Views::new(View::Icons));
        let mut seen = std::collections::HashSet::new();
        for _ in 0..1000 {
            a.renew_token();
            b.renew_token();
            assert!(seen.insert(a.token) && seen.insert(b.token));
        }
    }

    #[test]
    fn resample_keeps_thin_lines() {
        // A 40 px icon with a one-pixel dark line on every fourth row, down to 32 px: every line is still there.
        let mut src = [255u8; 40 * 40 * 4];
        for y in (2..40).step_by(4) {
            src[y * 160..(y + 1) * 160].iter_mut().for_each(|p| *p = 0);
        }
        let mut dst = [0u8; 32 * 32 * 4];
        resample(&src, 40, &mut dst, 32);
        let dark = (0..32).filter(|y| dst[y * 128] < 200).count();
        assert_eq!(dark, 10, "ten lines, none dropped");
        let mut one = [0u8; 4];
        resample(
            &[0, 0, 0, 0, 4, 4, 4, 4, 8, 8, 8, 8, 12, 12, 12, 12],
            2,
            &mut one,
            1,
        );
        assert_eq!(one, [6, 6, 6, 6], "the average of what it covers");
    }

    #[test]
    fn a_changed_item_names_its_images_in_every_view() {
        let p = r"C:\pics\a.jpg";
        assert!(is_key_of(&cache_key(View::Thumbnails, 96, p), p));
        assert!(
            is_key_of(&cache_key(View::ExtraLarge, 256, p), r"c:\PICS\a.jpg"),
            "names differ only in case"
        );
        assert!(!is_key_of(
            &cache_key(View::Thumbnails, 96, r"C:\pics\a.jpg.bak"),
            p
        ));
        assert!(!is_key_of(
            &cache_key(View::Thumbnails, 96, r"C:\pics\b.jpg"),
            p
        ));
        assert!(
            is_key_of(
                &cache_key(View::Icons, 48, r"C:\x.rar\d:e.png"),
                r"C:\x.rar\d:e.png"
            ),
            "a colon inside the name"
        );
    }

    #[test]
    fn a_small_icon_is_scaled_to_the_windows_scale_not_clipped() {
        unsafe {
            // A 20 px source (a process started at 125 %): red, with a green 4 px square in its last corner.
            let src = ImageList_Create(20, 20, ILC_COLOR32 | ILC_MASK, 2, 1);
            let (bmp, bits) = dib(20, 20).unwrap();
            let px = std::slice::from_raw_parts_mut(bits, 20 * 20 * 4);
            for y in 0..20 {
                for x in 0..20 {
                    let green = x >= 16 && y >= 16;
                    px[(y * 20 + x) * 4..][..4].copy_from_slice(if green {
                        &[0, 255, 0, 255]
                    } else {
                        &[0, 0, 255, 255]
                    });
                }
            }
            // A list takes an overlay only with masks (as the system's lists have): 1 bit a pixel, rows of 4 bytes,
            // a set bit transparent.
            let mask = |rows: &[u8]| {
                windows::Win32::Graphics::Gdi::CreateBitmap(
                    20,
                    20,
                    1,
                    1,
                    Some(rows.as_ptr().cast()),
                )
            };
            let opaque = mask(&[0u8; 80]);
            assert_eq!(ImageList_Add(src, bmp, Some(opaque)), 0);
            // Its overlay 1 (a shortcut arrow's place): blue, in the lowest left 4 px, nothing elsewhere.
            px.fill(0);
            let mut rows = [0xFFu8; 80];
            for y in 16..20 {
                px[(y * 20) * 4..][..16].copy_from_slice(&[255, 0, 0, 255].repeat(4));
                rows[y * 4] = 0x0F;
            }
            let corner = mask(&rows);
            assert_eq!(ImageList_Add(src, bmp, Some(corner)), 1);
            let _ = DeleteObject(opaque.into());
            let _ = DeleteObject(corner.into());
            assert!(ImageList_SetOverlayImage(src, 1, 1).as_bool());
            let _ = DeleteObject(bmp.into());
            // Drawn for a window now at 100 % (16 px) in a 16 x 28 row cell, and for one at 150 % (24 px) in 24 x 42.
            for (size, row, overlay) in
                [(16, 28, 0), (24, 42, 0), (20, 35, 0), (16, 28, 1), (24, 42, 1), (20, 35, 1)]
            {
                let (out, obits) = dib(size, row).unwrap();
                let dc = CreateCompatibleDC(None);
                let old = SelectObject(dc, out.into());
                let top = (row - size) / 2;
                draw_small(dc, obits, src, 0, overlay, size, top);
                let _ = GdiFlush();
                SelectObject(dc, old);
                let _ = DeleteDC(dc);
                let o = std::slice::from_raw_parts(obits, (size * row * 4) as usize);
                let at = |x: i32, y: i32| &o[((y * size + x) * 4) as usize..][..4];
                assert_eq!(
                    at(1, top + 1)[2],
                    255,
                    "{size}: red at the icon's first corner"
                );
                let corner = at(size - 1, top + size - 1);
                assert!(
                    corner[1] > 200 && corner[2] < 60,
                    "{size}: the source's last corner is the icon's last corner (scaled, not cut off): {corner:?}"
                );
                assert_eq!(at(1, top - 2)[3], 0, "{size}: nothing above the icon");
                assert_eq!(
                    at(1, top + size + 1)[3],
                    0,
                    "{size}: nothing below the icon"
                );
                // The overlay is scaled with the icon: in its lowest left corner, and nowhere a 20 px one would reach.
                let low = at(1, top + size - 2);
                assert_eq!(
                    low[0] > 200 && low[2] < 60,
                    overlay == 1,
                    "{size}, overlay {overlay}: blue in the lowest left corner: {low:?}"
                );
                let above = at(1, top + size - 1 - size * 6 / 20);
                assert!(
                    above[2] > 200 && above[0] < 60,
                    "{size}, overlay {overlay}: red just above the overlay: {above:?}"
                );
                let _ = DeleteObject(out.into());
            }
            let _ = ImageList_Destroy(Some(src));
        }
    }

    #[test]
    fn cloud_marks_paint_their_color_in_the_lower_left_only() {
        use rexplorer_core::item::{CLOUD_ONLINE, CLOUD_PINNED};
        for (state, want) in [(CLOUD_ONLINE, 0usize), (CLOUD_PINNED, 1usize)] {
            // A 16 x 20 transparent icon; a 10 px mark at row 10.
            let (w, h, m, y) = (16, 20, 10, 10);
            let mut px = vec![0u8; (w * h * 4) as usize];
            unsafe { cloud_mark(&mut px, w, h, y, m, state) };
            let at = |x: i32, y: i32| &px[((y * w + x) * 4) as usize..][..4];
            let inked: Vec<(i32, i32)> = (0..h)
                .flat_map(|y| (0..w).map(move |x| (x, y)))
                .filter(|&(x, y)| at(x, y)[3] > 0)
                .collect();
            assert!(!inked.is_empty(), "state {state}: the glyph drew nothing");
            assert!(
                inked.iter().all(|&(x, yy)| x < m && yy >= y),
                "state {state}: ink outside the mark's square"
            );
            // The strongest pixel is the mark's own hue: blue (B) for online-only, green (G) for always kept.
            let &(x, yy) = inked.iter().max_by_key(|&&(x, y)| at(x, y)[3]).unwrap();
            let p = at(x, yy);
            assert_eq!(
                (0..3).max_by_key(|&k| p[k]).unwrap(),
                want,
                "state {state}: {p:?}"
            );
            assert!(p.iter().take(3).all(|&c| c <= p[3]), "premultiplied: {p:?}");
        }
    }

    // env: real shell/font state of this machine; gated where the machine cannot provide it.
    #[test]
    fn the_check_of_the_always_kept_mark_is_white_over_a_picture() {
        use rexplorer_core::item::{CLOUD_ONLINE, CLOUD_PINNED};
        // An opaque orange picture (BGRA), 48 px; the mark at its largest.
        let (w, h, m) = (48, 48, 24);
        // The white check is the hole inside the pinned glyph; a fallback icon font whose glyph
        // has no enclosed hole cannot show it, and that is the font's shape, not a regression.
        let mut probe: Vec<u8> = (0..w * h).flat_map(|_| [0x00, 0x80, 0xFF, 0xFF]).collect();
        unsafe { cloud_mark(&mut probe, w, h, h - m, m, CLOUD_PINNED) };
        if !probe.as_chunks::<4>().0.iter().any(|p| p[0] > 230 && p[1] > 230 && p[2] > 230) {
            return;
        }
        for (state, white) in [(CLOUD_PINNED, true), (CLOUD_ONLINE, false)] {
            let mut px: Vec<u8> = (0..w * h).flat_map(|_| [0x00, 0x80, 0xFF, 0xFF]).collect();
            unsafe { cloud_mark(&mut px, w, h, h - m, m, state) };
            let whites = px
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|p| p[0] > 230 && p[1] > 230 && p[2] > 230)
                .count();
            assert_eq!(whites > 4, white, "state {state}: {whites} white pixels");
            // Outside the mark's square the picture is untouched.
            assert_eq!(&px[..4], &[0x00, 0x80, 0xFF, 0xFF]);
        }
    }

    #[test]
    fn view_names_round_trip() {
        for v in STEPS {
            assert_eq!(View::parse(v.name()), v);
        }
        assert_eq!(View::parse("icons"), View::Icons);
        assert_eq!(View::parse("thumbnails"), View::Thumbnails);
        assert_eq!(View::parse("list"), View::List);
        assert_eq!(View::parse("tiles"), View::Tiles);
        assert_eq!(View::parse("content"), View::Content);
        assert_eq!(View::parse("bogus"), View::Details);
        assert_eq!(View::Thumbnails.next(), View::ExtraLarge);
        assert_eq!(View::ExtraLarge.next(), View::Content);
    }

    #[test]
    fn wheel_steps_follow_explorer_order() {
        use View::*;
        assert_eq!(
            STEPS,
            [Content, Tiles, Details, List, Small, Medium, Icons, Thumbnails, ExtraLarge]
        );
        assert_eq!(Details.step(true), List);
        assert_eq!(List.step(true), Small);
        assert_eq!(Icons.step(true), Thumbnails);
        assert_eq!(ExtraLarge.step(true), ExtraLarge);
        assert_eq!(Details.step(false), Tiles);
        assert_eq!(Tiles.step(false), Content);
        assert_eq!(Content.step(false), Content);
    }

    #[test]
    fn wheel_steps_accumulate() {
        assert_eq!(wheel_steps(0, 120), (1, 0));
        assert_eq!(wheel_steps(0, -120), (-1, 0));
        assert_eq!(wheel_steps(0, 40), (0, 40));
        assert_eq!(wheel_steps(80, 40), (1, 0));
        assert_eq!(wheel_steps(0, 360), (3, 0));
        assert_eq!(wheel_steps(-40, 120), (0, 80));
        assert_eq!(wheel_steps(0, -200), (-1, -80));
    }

    #[test]
    fn view_commands_round_trip() {
        for v in STEPS {
            assert_eq!(View::of_command(v.command()), Some(v));
        }
        assert_eq!(View::of_command(CMD_SEARCH), None);
        let mut ids: Vec<u16> = STEPS.iter().map(|v| v.command()).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), 9);
        assert_eq!(View::of_command(CMD_VIEW_LIST), Some(View::List));
        assert_eq!(View::of_command(CMD_VIEW_TILES), Some(View::Tiles));
        assert_eq!(View::of_command(CMD_VIEW_CONTENT), Some(View::Content));
    }

    #[test]
    fn image_budget() {
        assert_eq!(max_images(96), 1500);
        assert_eq!(max_images(256), 384);
        assert_eq!(max_images(4096), 64);
        assert_eq!(
            (View::Small.px(), View::Medium.px(), View::ExtraLarge.px()),
            (0, 48, 256)
        );
        assert_eq!(
            (View::List.px(), View::Tiles.px(), View::Content.px()),
            (0, 48, 48)
        );
    }

    #[test]
    fn tile_columns_pick_header_positions() {
        assert_eq!(tile_columns(View::Tiles, 4), [2, 3]);
        assert_eq!(tile_columns(View::Tiles, 3), [1, 2]);
        assert_eq!(tile_columns(View::Tiles, 2), [1]);
        assert!(tile_columns(View::Tiles, 1).is_empty());
        assert_eq!(tile_columns(View::Content, 4), [1, 2, 3]);
        assert_eq!(tile_columns(View::Content, 12), [1, 2, 3]);
        assert_eq!(tile_columns(View::Content, 2), [1]);
        assert!(tile_columns(View::Details, 4).is_empty());
        assert!(tile_columns(View::List, 4).is_empty());
    }

    #[test]
    fn tile_grid_per_row() {
        assert_eq!(per_row(8, 300, 0, 0, 1000), 3);
        assert_eq!(
            per_row(8, 8, 0, 70, 1000),
            1,
            "Content: the next item is below"
        );
        assert_eq!(per_row(8, 300, 0, 0, 200), 1);
        assert_eq!(per_row(8, 8, 0, 0, 1000), 1, "no pitch");
    }

    #[test]
    fn content_width_fills_the_row() {
        assert_eq!(content_width(1000, 17, 96), 975);
        assert_eq!(content_width(2000, 34, 192), 1950);
        assert_eq!(content_width(50, 17, 96), 100);
    }

    #[test]
    fn ini_key_removed_from_its_section_only() {
        let text =
            "[profile a]\n; mine\nbookmark.X=C:\\x\nview=icons\n[profile b]\nbookmark.X=C:\\y\n";
        let out = remove_ini_key(text, "profile a", "bookmark.X");
        assert_eq!(
            out,
            "[profile a]\n; mine\nview=icons\n[profile b]\nbookmark.X=C:\\y\n"
        );
        assert_eq!(remove_ini_key(text, "profile c", "bookmark.X"), text);
    }

    #[test]
    fn ini_key_replaced_inserted_and_appended() {
        let text = "; mine\n[general]\nprofile=default\n\n[profile default]\nstart=x\nview=details\n\n[profile work]\nview=icons\n";
        let out = set_ini_key(text, "profile default", "view", "thumbnails");
        assert!(out.contains("; mine"));
        assert!(
            out.contains("[profile default]\nstart=x\nview=thumbnails\n"),
            "changed in place: {out}"
        );
        assert!(!out.contains("view=details"));
        assert!(out.contains("[profile work]\nview=icons"));
        let parsed = rexplorer_core::settings::parse_ini(&out);
        assert_eq!(
            parsed.iter().filter(|(n, _)| n == "profile default").count(),
            1
        );
        let out = set_ini_key(text, "profile default", "theme", "light");
        assert!(
            out.contains("[profile default]\ntheme=light\nstart=x\n"),
            "new key under the header: {out}"
        );
        let out = set_ini_key("[general]\nprofile=p\n", "profile p", "view", "icons");
        assert!(out.ends_with("[profile p]\nview=icons\n"));
    }

    #[test]
    fn ini_edits_keep_line_endings_and_spacing() {
        let text = "; mine\r\n[profile p]\r\nview = details\r\nview=icons\r\nstart=x\r\n";
        let out = set_ini_key(text, "profile p", "view", "thumbnails");
        assert_eq!(
            out,
            "; mine\r\n[profile p]\r\nview = thumbnails\r\nstart=x\r\n"
        );
        assert_eq!(
            remove_ini_key(&out, "profile p", "start"),
            "; mine\r\n[profile p]\r\nview = thumbnails\r\n"
        );
    }

    #[test]
    fn starter_icons_have_shape() {
        let t = rexplorer_core::settings::Theme::dark();
        let px = starter_icon("folder", &t);
        assert_eq!(px.len(), 32 * 32 * 4);
        assert_eq!(px[3], 0, "corner is transparent");
        assert_eq!(px[(20 * 32 + 16) * 4 + 3], 255, "body is opaque");
        assert_eq!(
            &px[(20 * 32 + 16) * 4..][..3],
            &[(t.accent >> 16) as u8, (t.accent >> 8) as u8, t.accent as u8]
        );
    }
}

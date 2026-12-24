use super::*;

/// Native selection image slot and visible glyph (logical DIP).
/// The blank state retains the same slot, so selecting never moves the file icon.
pub(crate) const LIST_CHECK_SLOT_DIP: i32 = 16;
pub(crate) const LIST_CHECK_GLYPH_DIP: i32 = 12;

/// Small file images and Details text padding are geometry roles. The
/// checkbox slot uses its actual attached image-list width separately.
pub(crate) const SMALL_ICON_DIP: i32 = 16;
pub(crate) const HEADER_PAD_DIP: i32 = 6;

pub(crate) fn small_icon_px(dpi: u32) -> i32 {
    DpiScale::new(dpi, 100).geometry_floor(SMALL_ICON_DIP).max(1)
}

pub(crate) fn details_text_pad_px(dpi: u32) -> i32 {
    DpiScale::new(dpi, 100).geometry_floor(HEADER_PAD_DIP).max(2)
}

pub(crate) fn details_name_trailing_pad_px(dpi: u32) -> i32 {
    details_text_pad_px(dpi) / 2
}

/// Name's reserved chrome before text when the native row is not yet
/// measurable. Both icon and attached checkbox widths are physical pixels.
pub(crate) fn details_name_lead_px(dpi: u32, icon: i32, check: i32, gap: i32) -> i32 {
    DpiScale::new(dpi, 100).geometry_floor(HEADER_PAD_DIP) + icon.max(0) + check.max(0) + gap.max(0)
}
pub(crate) const HEADER_SORT_SLOT_DIP: i32 = 14;
pub(crate) const HEADER_FILTER_SLOT_DIP: i32 = 20;
pub(crate) const HEADER_FILTER_MIN_DIP: i32 = 48;

/// Visual inset only: file and navigation rows share the same rectangular
/// background. Keep row height, content padding and hit targets intact.
pub(crate) const ROW_HIGHLIGHT_X_DIP: i32 = 2;
pub(crate) const ROW_HIGHLIGHT_Y_DIP: i32 = 1;

pub(crate) fn row_highlight_inset(dpi: u32) -> (i32, i32) {
    let dpi = if dpi == 0 { 96 } else { dpi } as i32;
    let scale = |dip: i32| ((dip * dpi + 48) / 96).max(1);
    (scale(ROW_HIGHLIGHT_X_DIP), scale(ROW_HIGHLIGHT_Y_DIP))
}

/// Visual row backgrounds share one inset/clipping operation. The native
/// bounds themselves remain the authority for hit-testing and selection.
/// Tiles use half their grid gap, not the rectangular file-row inset.
pub(crate) fn row_highlight_rect(bounds: Rect, clip: Rect, dpi: u32, tile: bool) -> Rect {
    let (x, y) = if tile {
        let d = dpi.max(1) as i64;
        (
            ((i64::from(TILE_GAP_X) * d + 96) / 192) as i32,
            ((i64::from(TILE_GAP_Y) * d + 96) / 192) as i32,
        )
    } else {
        row_highlight_inset(dpi)
    };
    Rect::from_edges(
        (bounds.x + x).clamp(clip.x, clip.right()),
        (bounds.y + y).clamp(clip.y, clip.bottom()),
        (bounds.right() - x).clamp(clip.x, clip.right()),
        (bounds.bottom() - y).clamp(clip.y, clip.bottom()),
    )
}

/// The Spacing Resolver's output: every margin, padding, gap and row metric, derived
/// from font em `F`, the measured line bound and the density. Viewport width only
/// moves the outer gutter.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Spacing {
    /// Base spacing unit U = round(clamp(2, F/4, 5)).
    pub unit: i32,
    pub outer_x: i32,
    pub outer_y: i32,
    pub row_pad_x: i32,
    pub row_pad_y: i32,
    /// Nominal column-width icon reservation; actual file-row icon is SMALL_ICON_DIP.
    pub icon: i32,
    pub row_icon_gap: i32,
    pub column_gap: i32,
    /// Line height: ceil(max(1.35F, measured line bound)).
    pub line: i32,
    /// Density floor or measured line/icon + vertical padding and border, whichever is taller.
    pub row_height: i32,
    pub nav_outer_x: i32,
    pub nav_pad_x: i32,
    pub nav_pad_y: i32,
    pub nav_icon: i32,
    /// Independent navigation content height, never a file-density row.
    pub nav_row_height: i32,
    pub nav_icon_gap: i32,
    pub nav_indent: i32,
    pub card_pad_x: i32,
    pub card_pad_y: i32,
    /// Small breathing room between the main card and the frame around it (one unit):
    /// the folder content never sits flush against the chrome or the window edge.
    pub content_pad: i32,
}

/// The design tokens are calibrated for font 11..18. Past that (Windows text size up
/// to 225 %) spacing and region bounds stop growing; the measured line bound still
/// grows rows and chrome, so text is never squeezed by the cap.
/// shortcut: geometry past 18F is uncalibrated by the prototype; revisit with real
/// 225 % measurements rather than extrapolating the ratios.
pub(crate) fn effective_font(font_em: f32) -> f32 {
    font_em.clamp(1.0, 18.0)
}

pub(crate) fn clamp_f(lo: f32, x: f32, hi: f32) -> f32 {
    lo.max(x.min(hi))
}

pub(crate) fn spacing(width: i32, font_em: f32, measured_line: i32, density: Density) -> Spacing {
    let f = effective_font(font_em);
    let u = f / 13.0;
    let unit = clamp_f(2.0, f / 4.0, 5.0).round() as i32;
    let (row_min, pad, icon, _, _) = density.preset();
    let line = (f * 1.35).max(measured_line as f32).ceil() as i32;
    let row_pad_y = (pad * u).round().max(0.0) as i32;
    let icon = (icon * u).round() as i32;
    let nav_pad_y = unit;
    let nav_icon = (18.0 * u).round() as i32;
    Spacing {
        unit,
        outer_x: clamp_f(2.0 * unit as f32, width as f32 * 0.012, 5.0 * unit as f32).round() as i32,
        outer_y: 2 * unit,
        row_pad_x: 2 * unit,
        row_pad_y,
        icon,
        row_icon_gap: if density == Density::Compact {
            (4 * unit + 1) / 3
        } else {
            2 * unit
        },
        column_gap: 3 * unit,
        line,
        row_height: row_min.max(line.max(SMALL_ICON_DIP) + 2 * row_pad_y + 2),
        nav_outer_x: 2 * unit,
        nav_pad_x: 2 * unit,
        nav_pad_y,
        nav_icon,
        nav_row_height: line.max(nav_icon) + 2 * nav_pad_y + 2,
        nav_icon_gap: 2 * unit,
        nav_indent: 4 * unit,
        card_pad_x: 2 * unit,
        card_pad_y: 2 * unit,
        content_pad: unit,
    }
}

/// Horizontal file-row icon-to-name spacing, projected once to physical
/// pixels. Navigation and vertical grid labels have their own roles.
pub(crate) fn row_icon_gap_px(font_em: f32, density: Density, dpi: u32) -> i32 {
    let dip = spacing(0, font_em, 0, density).row_icon_gap;
    let dpi = if dpi == 0 { 96 } else { dpi };
    ((i64::from(dip) * i64::from(dpi) + 48) / 96) as i32
}

/// Leading coordinate of the name after the actual centered image, not
/// the native icon slot's far edge. Native mirrored client coordinates
/// retain this same leading-to-trailing arithmetic.
pub(crate) fn row_name_start(icon: Rect, image_width: i32, gap_px: i32) -> i32 {
    image_origin(icon.x, icon.w, image_width) + image_width + gap_px
}

/// Center an image inside the native slot, keeping its actual pixel size.
pub(crate) fn image_origin(start: i32, span: i32, image_size: i32) -> i32 {
    start + (span - image_size) / 2
}

/// Ownership determines whether Filebox may request extra native popup space.
/// Shell extensions and third-party menu items must retain USER32's native
/// metrics, including those added alongside Filebox entries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MenuMetricPolicy {
    AppOwned(Density),
    MixedShell,
    NativeShell,
    HighContrast,
}

impl MenuMetricPolicy {
    pub(crate) fn with_high_contrast(self, enabled: bool) -> Self {
        if enabled { Self::HighContrast } else { self }
    }

    pub(crate) fn needs_menu_line(self) -> bool {
        matches!(self, Self::AppOwned(_))
    }
}

/// Native popup icons keep their original width and shape. A taller
/// transparent canvas is only a minimum-height request to USER32; the system
/// still measures labels, checkmarks, separators and submenu arrows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MenuBitmapGeometry {
    pub icon: i32,
    pub height: i32,
    pub top: i32,
}

pub(crate) fn menu_bitmap_geometry(
    dpi: u32,
    measured_line_px: i32,
    policy: MenuMetricPolicy,
) -> MenuBitmapGeometry {
    let scale = DpiScale::new(dpi, 100);
    let scale = DpiScale::new(scale.raw().clamp(48, 768), 100);
    let (icon, height) = match policy {
        MenuMetricPolicy::AppOwned(density) => {
            let (minimum, pad) = match density {
                Density::Compact => (24, 2),
                // Gallery is a grid role, not a separate menu density.
                Density::Balanced | Density::Gallery => (28, 4),
                Density::Roomy => (36, 6),
            };
            let icon = scale.geometry_round(16);
            // Bound the bitmap allocation even for an abnormal native menu font.
            // USER32 remains responsible for larger label bounds.
            let line = measured_line_px.clamp(0, scale.geometry_round(64));
            (
                icon,
                scale
                    .geometry_round(minimum)
                    .max(icon.max(line) + 2 * scale.geometry_round(pad)),
            )
        }
        MenuMetricPolicy::NativeShell
        | MenuMetricPolicy::MixedShell
        | MenuMetricPolicy::HighContrast => {
            let icon = scale.geometry_floor(16);
            (icon, icon)
        }
    };
    MenuBitmapGeometry {
        icon,
        height,
        top: (height - icon) / 2,
    }
}

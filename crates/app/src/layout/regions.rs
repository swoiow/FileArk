use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RegionMode {
    Hidden,
    Dock,
    /// Requested but docking would break the main minimum: floats over the main region
    /// at `overlay_width` instead of squeezing it.
    Overlay,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Region {
    pub mode: RegionMode,
    /// Docked width (per left pane when several share the one width); 0 when not docked.
    pub width: i32,
    pub min: i32,
    pub preferred: i32,
    pub max: i32,
    pub overlay_width: i32,
}

impl Region {
    fn hidden(min: i32, preferred: i32, max: i32) -> Region {
        Region {
            mode: RegionMode::Hidden,
            width: 0,
            min,
            preferred,
            max,
            overlay_width: 0,
        }
    }
}

/// Header and command bar occupy two bands; the optional folder heading is
/// another band only while requested. Units are those of the supplied header.
pub(crate) fn header_bands(show_folder_title: bool) -> i32 {
    2 + i32::from(show_folder_title)
}

/// Chrome band heights: tabs, header bar, the controls centered in it, status bar.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Chrome {
    pub tabs: i32,
    pub header: i32,
    pub control: i32,
    pub status: i32,
    /// Minimum visible status band, including the measured text and a
    /// 22-DIP button hit square with breathing room.
    pub status_min: i32,
}

/// Chrome bands from the spacing solution: one line of text plus solved padding,
/// never a per-bar constant. The full-window solver handles short-window pressure.
pub(crate) fn chrome(height: i32, s: &Spacing) -> Chrome {
    let pad = clamp_f(
        s.unit as f32,
        height.max(1) as f32 / 160.0,
        2.0 * s.unit as f32,
    )
    .round() as i32;
    Chrome {
        tabs: 30.max(s.line + 2 * pad + 2),
        header: 38.max(s.line + 2 * pad + 10),
        control: 28.max(s.line + 2 * pad + 4),
        status: 24.max(s.line + 2 * pad),
        status_min: 24.max(s.line + 2),
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Input {
    pub width: i32,
    pub height: i32,
    pub font_em: f32,
    pub measured_line: i32,
    pub density: Density,
    /// Left panes sharing the one nav width (sidebar, tree: 0, 1 or 2).
    pub left_count: i32,
    /// Measured longest nav label (logical px); the sidebar minimum derives from it.
    pub nav_label: i32,
    /// User-dragged left width as a preferred input; `None` takes the solver's.
    pub left_preferred: Option<i32>,
    pub inspector: bool,
    pub inspector_preferred: Option<i32>,
    pub grid_view: bool,
    /// Hierarchy's measured two/three-column card minima in DIP. Preserve
    /// adjacent columns before docking auxiliaries.
    pub hierarchy_min: Option<[i32; 2]>,
    /// Minimum task content from measured live columns or the actual icon size.
    /// None means there is no current measurement: use the semantic fallback.
    pub task_min: Option<i32>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Solution {
    pub spacing: Spacing,
    /// Gap between regions (the splitter), from the spacing solution.
    pub gap: i32,
    pub left: Region,
    pub inspector: Region,
    /// Two left regions stack in a single drawer if their minima cannot fit side-by-side.
    pub left_overlay_stacked: bool,
    pub main_min: i32,
    /// The main card's rect within the client band the caller places it in (y/h are the
    /// caller's band; x/w are solved). Widths conserve: docked regions + gaps + outer
    /// margins + main = client width.
    pub main: Rect,
}

/// The Layout Resolver. All lengths logical px; the caller converts to physical at the
/// render boundary and measures text with the real font before calling.
pub(crate) fn solve(input: &Input) -> Solution {
    let (w, h, f) = (
        input.width.max(1),
        input.height.max(1),
        effective_font(input.font_em),
    );
    let s = spacing(w, f, input.measured_line, input.density);
    let gap = s.column_gap;
    let specs = column_specs(f, &s, &Measurements::default());
    let name_size_min = specs[0].min + specs[3].min + s.column_gap + 2 * s.row_pad_x + 2;
    let (_, _, _, card, _) = input.density.preset();
    let main_min = (24.0 * f)
        .max(
            input
                .task_min
                .unwrap_or_else(|| {
                    if input.grid_view {
                        (card * f / 13.0).round() as i32
                    } else {
                        name_size_min
                    }
                })
                .max(0) as f32
                + 2.0 * s.outer_x as f32,
        )
        .ceil() as i32;
    let (main_min, with_inspector_min) = if let Some([two, three]) = input.hierarchy_min {
        let pad = 2 * s.content_pad;
        (two + pad, three + pad)
    } else {
        (main_min, main_min)
    };

    // Sidebar minimum from the label itself: icon + gap + indentation + both sides'
    // region and row padding + border, capped at 18F (ellipsis past that).
    let nav_min = (input.nav_label
        + s.nav_icon
        + s.nav_icon_gap
        + s.nav_indent
        + 2 * (s.nav_outer_x + s.nav_pad_x)
        + 2)
    .clamp((11.0 * f).ceil() as i32, (18.0 * f).ceil() as i32);
    let nav_max = nav_min.max((20.0 * f).ceil() as i32);
    let nav_pref = input
        .left_preferred
        .unwrap_or((w as f32 * 0.15).round() as i32)
        .clamp(nav_min, nav_max);
    let inspector_min = (19.0 * f).ceil() as i32;
    let inspector_max = (28.0 * f).ceil() as i32;
    let inspector_pref = input
        .inspector_preferred
        .unwrap_or((w as f32 * 0.20).round() as i32)
        .clamp(inspector_min, inspector_max);

    let n = input.left_count.clamp(0, 2);
    // Fixed horizontal cost beside the regions themselves: outer margin at the card's
    // free side(s) and one splitter gap per docked region boundary.
    let fixed = |left_dock: bool, inspector_dock: bool| {
        let mut v = s.outer_x; // right outer margin always; the left frame is flush when docked
        if !left_dock {
            v += s.outer_x;
        }
        v += (if left_dock { n } else { 0 } + inspector_dock as i32) * gap;
        v
    };
    let left_dock = n > 0 && w >= main_min + n * nav_min + fixed(true, false);
    let inspector_dock = input.inspector
        && w >= with_inspector_min
            + (if left_dock { n * nav_min } else { 0 })
            + inspector_min
            + fixed(left_dock, true);

    let main_min = if inspector_dock {
        with_inspector_min
    } else {
        main_min
    };
    let mut remaining = (w - main_min - fixed(left_dock, inspector_dock)).max(0);
    let left_w = if left_dock {
        let each = nav_pref
            .min((remaining - if inspector_dock { inspector_min } else { 0 }) / n)
            .max(nav_min.min(remaining / n));
        remaining -= each * n;
        each
    } else {
        0
    };
    let inspector_w = if inspector_dock {
        inspector_pref.min(remaining).max(inspector_min.min(remaining))
    } else {
        0
    };

    let main_x = if left_dock {
        n * (left_w + gap)
    } else {
        s.outer_x
    };
    let main_w =
        (w - main_x - if inspector_dock { gap + inspector_w } else { 0 } - s.outer_x).max(0);

    let overlay_cap = (w as f32 * 0.88) as i32;
    let left_overlay_stacked = !left_dock && n == 2 && overlay_cap < n * nav_min + gap;
    let overlay_width = if left_overlay_stacked {
        nav_pref
    } else {
        n * nav_pref + (n - 1).max(0) * gap
    }
    .min(overlay_cap)
    .max(1);
    let left = if n == 0 {
        Region::hidden(nav_min, nav_pref, nav_max)
    } else if left_dock {
        Region {
            mode: RegionMode::Dock,
            width: left_w,
            min: nav_min,
            preferred: nav_pref,
            max: nav_max,
            overlay_width: 0,
        }
    } else {
        Region {
            mode: RegionMode::Overlay,
            width: 0,
            min: nav_min,
            preferred: nav_pref,
            max: nav_max,
            overlay_width,
        }
    };
    let inspector = if !input.inspector {
        Region::hidden(inspector_min, inspector_pref, inspector_max)
    } else if inspector_dock {
        Region {
            mode: RegionMode::Dock,
            width: inspector_w,
            min: inspector_min,
            preferred: inspector_pref,
            max: inspector_max,
            overlay_width: 0,
        }
    } else {
        Region {
            mode: RegionMode::Overlay,
            width: 0,
            min: inspector_min,
            preferred: inspector_pref,
            max: inspector_max,
            overlay_width: inspector_pref.min((w as f32 * 0.92) as i32).max(1),
        }
    };

    Solution {
        spacing: s,
        gap,
        left,
        inspector,
        left_overlay_stacked,
        main_min,
        main: Rect {
            x: main_x,
            y: 0,
            w: main_w,
            h,
        },
    }
}

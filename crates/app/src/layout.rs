//! One geometric authority (design v0.4): margin/padding, row width/height/gap, column
//! adaptive/min/max widths and sidebar minimum width are solved together here, never as
//! separate per-widget dimensions. Pure functions in logical pixels (DIP): no HWND, no
//! shell calls, so the invariants are testable off Windows. Renderers consume the
//! solution and add no padding or gap of their own; a user-dragged width is a
//! *preferred* input to the solver, not an authoritative output.
//!
//! Inputs are measured by the caller (font em and line bound, nav label width, column
//! content widths from bounded sampling); this module only does arithmetic.

/// Semantic density. `compact_view` maps to `Compact`, otherwise `Balanced`; the other
/// prototype presets (Gallery/Roomy) arrive with a preset surface, not before.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Density {
    Compact,
    Balanced,
    Gallery,
    Roomy,
}

impl Density {
    pub(crate) fn from_compact(compact: bool) -> Density {
        if compact {
            Density::Compact
        } else {
            Density::Balanced
        }
    }

    /// The profile's density preset; empty derives from the legacy compact flag.
    pub(crate) fn resolve(name: &str, compact: bool) -> Density {
        if name.is_empty() {
            Density::from_compact(compact)
        } else {
            Density::from_name(name)
        }
    }

    pub(crate) fn from_name(name: &str) -> Density {
        match name {
            "compact" => Density::Compact,
            "gallery" => Density::Gallery,
            "roomy" => Density::Roomy,
            _ => Density::Balanced,
        }
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Density::Compact => "compact",
            Density::Balanced => "balanced",
            Density::Gallery => "gallery",
            Density::Roomy => "roomy",
        }
    }

    /// (row padding Y, row gap, icon, card min width, card gap) at font 13, scaled by F/13.
    fn preset(self) -> (f32, f32, f32, f32, f32) {
        match self {
            Density::Compact => (4.0, 0.0, 16.0, 140.0, 8.0),
            Density::Balanced => (7.0, 0.0, 18.0, 160.0, 12.0),
            Density::Gallery => (10.0, 4.0, 24.0, 200.0, 16.0),
            Density::Roomy => (12.0, 6.0, 20.0, 180.0, 16.0),
        }
    }
}

/// A rectangle in logical pixels. The solver's own type: no Win32 `RECT` crosses in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub(crate) fn right(self) -> i32 {
        self.x + self.w
    }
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
    pub row_gap: i32,
    pub icon: i32,
    pub row_icon_gap: i32,
    pub column_gap: i32,
    /// Line height: ceil(max(1.35F, measured line bound)).
    pub line: i32,
    /// max(line, icon) + 2*row_pad_y + 2*border; the gap lives outside the row.
    pub row_height: i32,
    pub nav_outer_x: i32,
    pub nav_pad_x: i32,
    pub nav_pad_y: i32,
    pub nav_icon: i32,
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
fn effective_font(font_em: f32) -> f32 {
    font_em.clamp(1.0, 18.0)
}

fn clamp_f(lo: f32, x: f32, hi: f32) -> f32 {
    lo.max(x.min(hi))
}

pub(crate) fn spacing(width: i32, font_em: f32, measured_line: i32, density: Density) -> Spacing {
    let f = effective_font(font_em);
    let u = f / 13.0;
    let unit = clamp_f(2.0, f / 4.0, 5.0).round() as i32;
    let (pad, gap, icon, _, _) = density.preset();
    let line = (f * 1.35).max(measured_line as f32).ceil() as i32;
    let row_pad_y = (pad * u).round().max(0.0) as i32;
    let icon = (icon * u).round() as i32;
    Spacing {
        unit,
        outer_x: clamp_f(2.0 * unit as f32, width as f32 * 0.012, 5.0 * unit as f32).round() as i32,
        outer_y: 2 * unit,
        row_pad_x: 2 * unit,
        row_pad_y,
        row_gap: (gap * u).round().max(0.0) as i32,
        icon,
        row_icon_gap: 2 * unit,
        column_gap: 3 * unit,
        line,
        row_height: line.max(icon) + 2 * row_pad_y + 2,
        nav_outer_x: 2 * unit,
        nav_pad_x: 2 * unit,
        nav_pad_y: unit,
        nav_icon: (18.0 * u).round() as i32,
        nav_icon_gap: 2 * unit,
        nav_indent: 4 * unit,
        card_pad_x: 2 * unit,
        card_pad_y: 2 * unit,
        content_pad: unit,
    }
}

/// The four standard Details columns. Priority decides hiding order at extreme narrow
/// widths: Type first, then Modified, then Size; Name is preserved and elides.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ColumnId {
    Name,
    Type,
    Date,
    Size,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ColumnSpec {
    pub id: ColumnId,
    pub min: i32,
    pub preferred: i32,
    pub max: i32,
    pub weight: i32,
    pub priority: i32,
}

/// Measured content widths (logical px, text only; icon, gaps and header allowance are
/// the solver's to add). `name` is a representative P80 of listed names, the metadata
/// fields are the max of a bounded current sample. `None` takes the semantic fallback.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Measurements {
    pub name: Option<i32>,
    pub kind: Option<i32>,
    pub date: Option<i32>,
    pub size: Option<i32>,
}

pub(crate) fn column_specs(font_em: f32, s: &Spacing, m: &Measurements) -> [ColumnSpec; 4] {
    let f = effective_font(font_em);
    let head = (f * 0.6).ceil() as i32 + 2 * s.unit;
    let measured = |v: Option<i32>, fallback: f32| v.unwrap_or(fallback.round() as i32).max(0);
    let name_min = (12.0 * f).ceil() as i32 + s.icon + s.row_icon_gap;
    let name_max = (42.0 * f).ceil() as i32 + s.icon + s.row_icon_gap;
    let name = ColumnSpec {
        id: ColumnId::Name,
        min: name_min,
        preferred: (measured(m.name, 20.0 * f) + s.icon + s.row_icon_gap + head)
            .clamp(name_min, name_max),
        max: name_max,
        weight: 6,
        priority: 4,
    };
    let meta = |id, min_em: f32, max_em: f32, v: Option<i32>, priority| {
        let max = (max_em * f).ceil() as i32;
        let min = max.min(((min_em * f).max(measured(v, min_em * f) as f32)).ceil() as i32 + head);
        ColumnSpec {
            id,
            min,
            preferred: (min + 2 * s.unit).min(max),
            max,
            weight: 1,
            priority,
        }
    };
    [
        name,
        meta(ColumnId::Type, 5.0, 20.0, m.kind, 1),
        meta(ColumnId::Date, 8.0, 22.0, m.date, 2),
        meta(ColumnId::Size, 5.0, 10.0, m.size, 3),
    ]
}

/// Bounded weighted growth: minimums first, then preferred, then max. Never past max;
/// leftover budget stays neutral space, it does not stretch a column.
fn distribute(specs: &[ColumnSpec], budget: i32) -> Vec<i32> {
    let mut widths: Vec<i32> = specs.iter().map(|c| c.min).collect();
    let mut rest = (budget - widths.iter().sum::<i32>()).max(0);
    // Preferred first for all; then only Name grows to max. A metadata column's
    // preferred is its measured best width — growing it past that just moves the
    // neutral space, it does not show more.
    for target in [
        |c: &ColumnSpec| c.preferred,
        |c: &ColumnSpec| {
            if c.id == ColumnId::Name {
                c.max
            } else {
                c.preferred
            }
        },
    ] {
        while rest > 0 {
            let eligible: Vec<usize> =
                (0..specs.len()).filter(|&i| widths[i] < target(&specs[i])).collect();
            if eligible.is_empty() {
                break;
            }
            let weight: i32 = eligible.iter().map(|&i| specs[i].weight).sum();
            let (round_rest, mut used) = (rest, 0);
            for &i in &eligible {
                let n = rest
                    .min(target(&specs[i]) - widths[i])
                    .min(round_rest * specs[i].weight / weight);
                widths[i] += n;
                rest -= n;
                used += n;
            }
            if used == 0 {
                widths[eligible[0]] += 1;
                rest -= 1;
            }
        }
    }
    widths
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ColumnSolution {
    pub specs: [ColumnSpec; 4],
    /// Visible columns in spec order (Name, Type, Date, Size); hidden ones are absent.
    pub visible: Vec<ColumnId>,
    /// Solved width per visible column, same order as `visible`. Header and body share
    /// this one solution; there is no second computation to disagree with it.
    pub widths: Vec<i32>,
    /// Sum of actual columns + gaps + left/right row padding + border, capped at the
    /// available content width.
    pub row_width: i32,
}

impl ColumnSolution {
    pub(crate) fn width_of(&self, id: ColumnId) -> i32 {
        self.visible.iter().position(|&v| v == id).map_or(0, |i| self.widths[i])
    }
}

pub(crate) fn columns(
    available: i32,
    font_em: f32,
    s: &Spacing,
    m: &Measurements,
) -> ColumnSolution {
    let specs = column_specs(font_em, s, m);
    let fixed = 2 * s.row_pad_x + 2;
    let required = |cols: &[ColumnSpec]| {
        cols.iter().map(|c| c.min).sum::<i32>()
            + (cols.len() as i32 - 1).max(0) * s.column_gap
            + fixed
    };
    let mut visible: Vec<ColumnSpec> = specs.to_vec();
    while visible.len() > 1 && required(&visible) > available {
        let lowest = visible.iter().min_by_key(|c| c.priority).map(|c| c.id);
        visible.retain(|c| Some(c.id) != lowest);
    }
    let budget = (available - fixed - (visible.len() as i32 - 1).max(0) * s.column_gap).max(1);
    // Extreme narrow: Name alone may elide below its minimum to the viewport width.
    if visible.len() == 1 && visible[0].min > budget {
        visible[0].min = budget;
        visible[0].preferred = visible[0].preferred.max(budget);
        visible[0].max = visible[0].max.max(budget);
    }
    let widths = distribute(&visible, budget);
    let row_width = available
        .min(widths.iter().sum::<i32>() + fixed + (visible.len() as i32 - 1).max(0) * s.column_gap);
    ColumnSolution {
        specs,
        visible: visible.iter().map(|c| c.id).collect(),
        widths,
        row_width,
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct GridSolution {
    pub columns: i32,
    pub tile_min: i32,
    pub tile_max: i32,
    /// The solved tile width: grows from min toward max as room allows, never past max.
    pub tile_width: i32,
    pub tile_gap: i32,
    pub grid_width: i32,
}

/// Grid geometry: columns from min tile + gap, tile capped at 1.45x min, grid width
/// capped at n*max + gaps. `min_tile` overrides the density card width when the
/// renderer's image size demands more (icon views); the cap ratio still holds.
pub(crate) fn grid(
    available: i32,
    font_em: f32,
    density: Density,
    min_tile: Option<i32>,
) -> GridSolution {
    let u = effective_font(font_em) / 13.0;
    let (_, _, _, card, card_gap) = density.preset();
    let tile_min = min_tile.unwrap_or((card * u).round() as i32).max(1);
    let tile_max = (tile_min as f32 * 1.45).round() as i32;
    let tile_max = tile_max.max(tile_min);
    let tile_gap = (card_gap * u).round() as i32;
    let available = available.max(1);
    let cols = ((available + tile_gap) / (tile_min + tile_gap)).max(1);
    let tile_width =
        ((available - (cols - 1) * tile_gap) / cols).clamp(tile_min.min(available), tile_max);
    GridSolution {
        columns: cols,
        tile_min,
        tile_max,
        tile_width,
        tile_gap,
        grid_width: available.min(cols * tile_max + (cols - 1).max(0) * tile_gap),
    }
}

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

/// Chrome band heights: tabs, header bar, the controls centered in it, status bar.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Chrome {
    pub tabs: i32,
    pub header: i32,
    pub control: i32,
    pub status: i32,
}

/// Chrome bands from the spacing solution: one line of text plus solved padding,
/// never a per-bar constant. The caller may still squeeze them in a short window.
pub(crate) fn chrome(height: i32, font_em: f32, s: &Spacing) -> Chrome {
    let f = effective_font(font_em);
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
        status: 24.max(f.round() as i32 + 2 * pad),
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
    pub measurements: Measurements,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Solution {
    pub spacing: Spacing,
    /// Gap between regions (the splitter), from the spacing solution.
    pub gap: i32,
    pub left: Region,
    pub inspector: Region,
    pub main_min: i32,
    /// The main card's rect within the client band the caller places it in (y/h are the
    /// caller's band; x/w are solved). Widths conserve: docked regions + gaps + outer
    /// margins + main = client width.
    pub main: Rect,
    /// Content width inside the main card for columns/grid (main minus outer gutters).
    pub available: i32,
    pub columns: ColumnSolution,
    pub grid: GridSolution,
    pub chrome: Chrome,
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
    let specs = column_specs(f, &s, &input.measurements);
    let name_size_min = specs[0].min + specs[3].min + s.column_gap + 2 * s.row_pad_x + 2;
    let (_, _, _, card, _) = input.density.preset();
    let main_min = (24.0 * f)
        .max(if input.grid_view {
            (card * f / 13.0).round() + 2.0 * s.outer_x as f32
        } else {
            name_size_min as f32 + 2.0 * s.outer_x as f32
        })
        .ceil() as i32;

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
        && w >= main_min
            + (if left_dock { n * nav_min } else { 0 })
            + inspector_min
            + fixed(left_dock, true);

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
    let available = (main_w - 2 * s.outer_x).max(1);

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
            overlay_width: nav_pref.min((w as f32 * 0.88) as i32).max(1),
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

    let chrome = chrome(h, f, &s);

    Solution {
        spacing: s,
        gap,
        left,
        inspector,
        main_min,
        main: Rect {
            x: main_x,
            y: 0,
            w: main_w,
            h,
        },
        available,
        columns: columns(available, f, &s, &input.measurements),
        grid: grid(available, f, input.density, None),
        chrome,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(width: i32) -> Input {
        Input {
            width,
            height: 800,
            font_em: 13.0,
            measured_line: 0,
            density: Density::Compact,
            left_count: 1,
            nav_label: 112,
            left_preferred: None,
            inspector: false,
            inspector_preferred: None,
            grid_view: false,
            measurements: Measurements::default(),
        }
    }

    #[test]
    fn spacing_follows_the_contract() {
        let s = spacing(1024, 13.0, 0, Density::Compact);
        assert_eq!((s.unit, s.outer_x, s.outer_y, s.content_pad), (3, 12, 6, 3));
        assert_eq!(
            (
                s.row_pad_x,
                s.row_pad_y,
                s.row_gap,
                s.row_icon_gap,
                s.column_gap
            ),
            (6, 4, 0, 6, 9)
        );
        assert_eq!((s.line, s.row_height), (18, 28));
        let b = spacing(1024, 13.0, 0, Density::Balanced);
        assert_eq!((b.row_pad_y, b.icon, b.row_height), (7, 18, 34));
        // A measured line bound taller than 1.35F wins; outer X clamps at both ends.
        assert_eq!(spacing(1024, 13.0, 22, Density::Compact).line, 22);
        assert_eq!(spacing(240, 13.0, 0, Density::Compact).outer_x, 6);
        assert_eq!(spacing(3840, 13.0, 0, Density::Compact).outer_x, 15);
    }

    #[test]
    fn sample_widths_match_the_design_table_shape() {
        // Design v0.4 sample (font 13, Compact, preview closed, solver-preferred nav):
        // nav docks from 720 up and stops at its max; row width caps at column maxes.
        let at = |w| solve(&input(w));
        assert_eq!(at(480).left.mode, RegionMode::Overlay);
        assert_eq!((at(720).left.width, at(1024).left.width), (174, 174));
        assert_eq!(at(1920).left.width, 260);
        assert_eq!(
            at(1440).columns.row_width,
            at(1920).columns.row_width,
            "neutral space past max"
        );
        for w in [720, 1024, 1440, 1920] {
            let sol = at(w);
            assert_eq!(
                sol.left.width + sol.gap + sol.main.w + sol.spacing.outer_x,
                w,
                "widths conserve at {w}"
            );
            assert!(sol.main.w >= sol.main_min, "main minimum at {w}");
        }
    }

    #[test]
    fn sidebar_minimum_derives_from_the_label_and_caps() {
        let mut i = input(1440);
        i.nav_label = 40;
        assert_eq!(solve(&i).left.min, 143, "11F floor");
        i.nav_label = 112;
        assert_eq!(solve(&i).left.min, 174);
        i.nav_label = 10_000;
        let sol = solve(&i);
        assert_eq!((sol.left.min, sol.left.max), (234, 260), "18F cap, 20F max");
        // A dragged width is a preferred input, clamped to the solved bounds.
        i.nav_label = 112;
        i.left_preferred = Some(600);
        assert_eq!(solve(&i).left.width, 260);
        i.left_preferred = Some(100);
        assert_eq!(solve(&i).left.width, 174);
    }

    #[test]
    fn inspector_overlays_rather_than_breaking_the_main_minimum() {
        let mut i = input(720);
        i.inspector = true;
        let sol = solve(&i);
        assert_eq!(sol.inspector.mode, RegionMode::Overlay);
        assert!(sol.main.w >= sol.main_min);
        assert!((247..=364).contains(&sol.inspector.overlay_width));
        i.width = 1440;
        let sol = solve(&i);
        assert_eq!(sol.inspector.mode, RegionMode::Dock);
        assert_eq!(
            sol.left.width
                + sol.gap
                + sol.main.w
                + sol.gap
                + sol.inspector.width
                + sol.spacing.outer_x,
            1440
        );
    }

    #[test]
    fn columns_hide_in_priority_order_and_never_stretch_past_max() {
        let s = spacing(1024, 13.0, 0, Density::Compact);
        let m = Measurements::default();
        let wide = columns(4000, 13.0, &s, &m);
        assert_eq!(wide.visible.len(), 4);
        for (id, w) in wide.visible.iter().zip(&wide.widths) {
            // Name grows to max; metadata stops at its measured best width.
            let spec = wide.specs.iter().find(|c| c.id == *id).unwrap();
            assert_eq!(
                *w,
                if *id == ColumnId::Name {
                    spec.max
                } else {
                    spec.preferred
                },
                "{id:?}"
            );
        }
        assert!(wide.row_width < 4000, "remaining area is neutral");
        // Narrowing hides Type, then Date, then Size; Name always remains.
        let mut seen = Vec::new();
        for available in (120..900).step_by(20) {
            let c = columns(available, 13.0, &s, &m);
            assert!(c.visible.contains(&ColumnId::Name));
            assert!(c.row_width <= available.max(1));
            for (id, w) in c.visible.iter().zip(&c.widths) {
                let spec = c.specs.iter().find(|x| x.id == *id).unwrap();
                assert!(
                    *w <= spec.max && (*w >= spec.min || c.visible.len() == 1),
                    "{id:?} {w} in {spec:?}"
                );
            }
            if seen.last() != Some(&c.visible.len()) {
                seen.push(c.visible.len());
            }
        }
        assert_eq!(seen, [1, 2, 3, 4], "columns return in reverse hiding order");
        let narrow = columns(300, 13.0, &s, &m);
        assert!(!narrow.visible.contains(&ColumnId::Type));
    }

    #[test]
    fn grid_tiles_cap_at_1_45_min() {
        let g = grid(1600, 13.0, Density::Balanced, None);
        assert_eq!((g.tile_min, g.tile_max), (160, 232));
        assert!(g.tile_width <= g.tile_max && g.grid_width <= 1600);
        assert_eq!(grid(200, 13.0, Density::Compact, None).columns, 1);
        let many = grid(3840, 13.0, Density::Compact, None);
        assert!(many.columns > 10 && many.tile_width <= many.tile_max);
    }

    #[test]
    fn invariants_hold_across_the_design_matrix() {
        // Width 240..3840 x font 11..18 x density x preview x label extremes, sampled.
        for width in (240..=3840).step_by(137) {
            for font in [11.0, 13.0, 15.0, 18.0] {
                for density in [Density::Compact, Density::Balanced] {
                    for inspector in [false, true] {
                        for nav_label in [40, 112, 900] {
                            let mut i = input(width);
                            i.font_em = font;
                            i.density = density;
                            i.inspector = inspector;
                            i.nav_label = nav_label;
                            i.measurements = Measurements {
                                name: Some(900),
                                kind: Some(300),
                                date: Some(300),
                                size: Some(200),
                            };
                            let sol = solve(&i);
                            let s = &sol.spacing;
                            assert!(
                                s.outer_x >= 0
                                    && s.row_pad_x >= 0
                                    && s.row_pad_y >= 0
                                    && s.row_gap >= 0
                                    && s.column_gap >= 0
                            );
                            assert_eq!(s.row_height, s.line.max(s.icon) + 2 * s.row_pad_y + 2);
                            if sol.left.mode == RegionMode::Dock {
                                assert!((sol.left.min..=sol.left.max).contains(&sol.left.width));
                            }
                            if sol.inspector.mode == RegionMode::Dock {
                                assert!(
                                    (sol.inspector.min..=sol.inspector.max)
                                        .contains(&sol.inspector.width)
                                );
                            }
                            // Docked geometry conserves the client width exactly.
                            let docked = (if sol.left.mode == RegionMode::Dock {
                                sol.left.width + sol.gap
                            } else {
                                s.outer_x
                            }) + sol.main.w
                                + (if sol.inspector.mode == RegionMode::Dock {
                                    sol.gap + sol.inspector.width
                                } else {
                                    0
                                })
                                + s.outer_x;
                            assert_eq!(
                                docked, width,
                                "conservation w={width} f={font} insp={inspector} label={nav_label}"
                            );
                            if sol.left.mode == RegionMode::Dock
                                && (!inspector || sol.inspector.mode == RegionMode::Dock)
                            {
                                assert!(
                                    sol.main.w >= sol.main_min
                                        || width < sol.main_min + 2 * s.outer_x,
                                    "main min w={width} f={font}"
                                );
                            }
                            assert!(sol.columns.row_width <= sol.available.max(1));
                            assert!(
                                sol.grid.tile_width <= sol.grid.tile_max && sol.grid.columns >= 1
                            );
                        }
                    }
                }
            }
        }
    }
}

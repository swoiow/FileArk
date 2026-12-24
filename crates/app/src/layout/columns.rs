use super::*;

/// Semantic roles of Details columns, independent of their position or translated heading.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ColumnId {
    Name,
    Type,
    Date,
    Size,
    Path,
    Other,
    Numeric,
    /// A SHA-256 digest: 64 hex digits, one fixed display width.
    Sha256,
    /// Semantic Color label: compact, fixed automatic width.
    Color,
}

impl ColumnId {
    /// Automatic columns whose values must retain their measured readability floor.
    pub(crate) fn protects_content(self) -> bool {
        matches!(self, Self::Date | Self::Size | Self::Numeric)
    }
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

/// One column contract. Measured header/body widths already include their
/// own adornments and padding; all values are in logical DIP.
pub(crate) fn column_spec(
    id: ColumnId,
    font_em: f32,
    header: i32,
    body: i32,
    lead: i32,
) -> ColumnSpec {
    if matches!(id, ColumnId::Sha256 | ColumnId::Color) {
        // SHA uses a measured digest, Color uses its dot/header/readable
        // fallback text. Neither grows when data arrives nor takes leftover
        // viewport space. Manual width still overrides through fixed_column.
        let floor = if id == ColumnId::Color {
            super::HEADER_FILTER_MIN_DIP
        } else {
            1
        };
        let fixed = header.max(body).max(floor);
        return ColumnSpec {
            id,
            min: fixed,
            preferred: fixed,
            max: fixed,
            weight: 1,
            priority: 2,
        };
    }
    let f = effective_font(font_em);
    let (min_em, max_em, weight, priority) = match id {
        ColumnId::Name => (12., 42., 6, 4),
        ColumnId::Path => (10., 42., 4, 4),
        ColumnId::Type => (5., 20., 1, 1),
        ColumnId::Date => (8., 22., 1, 2),
        ColumnId::Size => (5., 10., 1, 3),
        ColumnId::Numeric => (5., 14., 1, 3),
        ColumnId::Other => (5., 24., 1, 1),
        ColumnId::Sha256 | ColumnId::Color => unreachable!("fixed-width contract above"),
    };
    let chrome = if id == ColumnId::Name { lead.max(0) } else { 0 };
    let nominal_min = (min_em * f).ceil() as i32 + chrome;
    let nominal_max = (max_em * f).ceil() as i32 + chrome;
    let min = nominal_min.max(header).max(if id.protects_content() { body } else { 0 });
    let max = nominal_max.max(min);
    ColumnSpec {
        id,
        min,
        preferred: body.clamp(min, max),
        max,
        weight,
        priority,
    }
}

/// Widths measured by header/body adapters use the same contract as the
/// renderer-independent default layout.
pub(crate) fn column_specs(font_em: f32, s: &Spacing, m: &Measurements) -> [ColumnSpec; 4] {
    let f = effective_font(font_em);
    let head = (f * 0.6).ceil() as i32 + 2 * s.unit;
    let lead = s.icon + s.row_icon_gap;
    let make = |id, text: Option<i32>, fallback: f32, extra| {
        let body = text.unwrap_or(fallback.round() as i32).max(0) + head + extra;
        column_spec(id, f, 0, body, extra)
    };
    [
        make(ColumnId::Name, m.name, 20.0 * f, lead),
        make(ColumnId::Type, m.kind, 5.0 * f, 0),
        make(ColumnId::Date, m.date, 8.0 * f, 0),
        make(ColumnId::Size, m.size, 5.0 * f, 0),
    ]
}

/// Convert constraints once at the render boundary; ceil protects the floor
/// at fractional display scales, including a moved dual pane.
pub(crate) fn scale_column(spec: ColumnSpec, dpi: i32) -> ColumnSpec {
    let px = |dip: i32| ((dip as i64 * dpi.max(1) as i64 + 95) / 96) as i32;
    ColumnSpec {
        min: px(spec.min),
        preferred: px(spec.preferred),
        max: px(spec.max),
        ..spec
    }
}

/// Extend the automatic floor with newly observed content. A manual width
/// remains an explicit override applied by the adapter, not by this contract.
pub(crate) fn protect_width(spec: &mut ColumnSpec, required: i32) -> bool {
    if !spec.id.protects_content() || required <= spec.min {
        return false;
    }
    spec.min = required;
    spec.preferred = spec.preferred.max(required);
    spec.max = spec.max.max(required);
    true
}

/// A manual width is an explicit override, not a second automatic solver.
pub(crate) fn fixed_column(spec: ColumnSpec, width: i32) -> ColumnSpec {
    let w = width.max(1);
    ColumnSpec {
        min: w,
        preferred: w,
        max: w,
        ..spec
    }
}

/// Bounded weighted growth: minimums first, then preferred, then max. Never past max;
/// leftover budget stays neutral space, it does not stretch a column.
pub(crate) fn solve_column_widths(specs: &[ColumnSpec], budget: i32) -> Vec<i32> {
    let mut widths: Vec<i32> = specs.iter().map(|c| c.min).collect();
    let mut rest = (budget - widths.iter().sum::<i32>()).max(0);
    // Weighted rounds in a stable priority order. A larger viewport is
    // exactly a longer prefix of the same allocation, so no column shrinks
    // merely because another pixel became available. Batch full rounds.
    let mut order: Vec<_> = (0..specs.len()).collect();
    order.sort_by_key(|&i| (std::cmp::Reverse(specs[i].priority), i));
    for target in [
        |c: &ColumnSpec| c.preferred,
        |c: &ColumnSpec| {
            if matches!(c.id, ColumnId::Name | ColumnId::Path) {
                c.max
            } else {
                c.preferred
            }
        },
    ] {
        while rest > 0 {
            let eligible: Vec<_> =
                order.iter().copied().filter(|&i| widths[i] < target(&specs[i])).collect();
            if eligible.is_empty() {
                break;
            }
            let weight: i32 = eligible.iter().map(|&i| specs[i].weight.max(1)).sum();
            let rounds = (rest / weight).max(1);
            for i in eligible {
                let n =
                    rest.min(target(&specs[i]) - widths[i]).min(specs[i].weight.max(1) * rounds);
                widths[i] += n;
                rest -= n;
                if rest == 0 {
                    break;
                }
            }
        }
    }
    widths
}

#[cfg(test)]
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ColumnSolution {
    pub specs: [ColumnSpec; 4],
    /// All configured columns in spec order. An insufficient viewport scrolls.
    pub visible: Vec<ColumnId>,
    /// Solved width per visible column, same order as `visible`. Header and body share
    /// this one solution; there is no second computation to disagree with it.
    pub widths: Vec<i32>,
    /// Full content width, including any horizontal overflow beyond the viewport.
    pub row_width: i32,
}

#[cfg(test)]
impl ColumnSolution {
    #[cfg(test)]
    pub(crate) fn width_of(&self, id: ColumnId) -> i32 {
        self.visible.iter().position(|&v| v == id).map_or(0, |i| self.widths[i])
    }
}

#[cfg(test)]
pub(crate) fn columns(
    available: i32,
    font_em: f32,
    s: &Spacing,
    m: &Measurements,
) -> ColumnSolution {
    let specs = column_specs(font_em, s, m);
    let fixed = 2 * s.row_pad_x + 2 + (specs.len() as i32 - 1).max(0) * s.column_gap;
    let widths = solve_column_widths(&specs, (available - fixed).max(0));
    let row_width = widths.iter().sum::<i32>() + fixed;
    ColumnSolution {
        specs,
        visible: specs.iter().map(|c| c.id).collect(),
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

/// Native Tile renderer label and selection geometry in logical DIP. The
/// control still owns the actual row height and hit rectangle.
pub(crate) const TILE_LABEL_X: i32 = 8;
pub(crate) const TILE_LABEL_Y: i32 = 4;
pub(crate) const TILE_GAP_X: i32 = 8;
pub(crate) const TILE_GAP_Y: i32 = 4;

/// A native tile width family with a bounded preferred width, independent of
/// the longest item. Content uses the available width as one row.
pub(crate) fn native_tile_width(available: f32, font_em: f32, content: bool) -> f32 {
    let available = available.max(0.0);
    if content {
        return available;
    }
    let text = (font_em / 13.0).clamp(1.0, 2.25);
    let (min, pref, max) = (216.0 * text, 248.0 * text, 288.0 * text);
    if available < min {
        return available;
    }
    let columns = (available / pref).floor().max(1.0);
    (available / columns).clamp(min, max).min(available)
}

/// Complete header requirement in the caller's pixel coordinate system.
pub(crate) fn header_required_width(
    title: i32,
    lead: i32,
    dpi: i32,
    sorted: bool,
    filterable: bool,
) -> i32 {
    let scale = |dip| dip * dpi.max(1) / 96;
    title.max(0)
        + lead.max(0)
        + scale(HEADER_PAD_DIP)
        + if sorted {
            scale(HEADER_SORT_SLOT_DIP)
        } else {
            0
        }
        + if filterable {
            scale(HEADER_FILTER_SLOT_DIP)
        } else {
            0
        }
}

/// Actual drag hit zone between hierarchy columns; the renderer paints one
/// central separator. It is a raw-DPI geometry role, not a row/label token.
pub(crate) const BROWSER_DIVIDER_DIP: i32 = 6;

/// Name-only hierarchy columns share one text-based width contract.
/// All lengths include measured row chrome and are physical pixels; a
/// pitch includes its trailing inter-column separator.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct BrowserConstraints {
    pub min: i32,
    pub preferred: i32,
    pub max: i32,
    pub gap: i32,
}

impl BrowserConstraints {
    /// Minimum card width for whole columns; no separator at the far edge.
    pub(crate) fn minimum_width(self, columns: i32) -> i32 {
        (self.min * columns - self.gap).max(0)
    }
}

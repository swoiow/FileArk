use super::*;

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

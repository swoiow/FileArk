//! The full-window geometry plan. Runtime adapters inject measurements once,
//! then consume rectangles without selecting their own margins or bands.

use super::*;

/// DPI and font inputs shared by chrome and workspace. Measurements arrive in
/// physical pixels; the policy runs in DIP. The final projection floors positions
/// (matching the native controls); measured minima round upward to avoid clipping.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Metrics {
    pub dpi: u32,
    pub font_em: f32,
    pub line_px: i32,
}

impl Metrics {
    pub(crate) fn dip(self, pixels: i32) -> i32 {
        DpiScale::new(self.dpi, 100).dip_floor(pixels)
    }

    pub(crate) fn dip_min(self, pixels: i32) -> i32 {
        DpiScale::new(self.dpi, 100).dip_ceil(pixels)
    }

    pub(crate) fn px(self, dip: i32) -> i32 {
        DpiScale::new(self.dpi, 100).geometry_floor(dip)
    }

    /// Project the row floor, then protect the real measured content and each
    /// independently rounded side at fractional display DPI.
    fn row_floor_px(self, dip: i32, icon_px: i32, pad_dip: i32) -> i32 {
        let scale = DpiScale::new(self.dpi, 100);
        scale.geometry_round(dip).max(
            self.line_px.max(icon_px)
                + 2 * scale.geometry_round(pad_dip)
                + 2 * scale.geometry_round(1),
        )
    }

    pub(crate) fn row_px(self, density: Density) -> i32 {
        let s = spacing(0, self.font_em, self.dip_min(self.line_px), density);
        self.row_floor_px(s.row_height, small_icon_px(self.dpi), s.row_pad_y)
    }

    pub(crate) fn nav_row_px(self) -> i32 {
        let s = spacing(
            0,
            self.font_em,
            self.dip_min(self.line_px),
            Density::Balanced,
        );
        self.row_floor_px(s.nav_row_height, self.px(s.nav_icon).max(1), s.nav_pad_y)
    }
}

/// Workspace intent and measurements independent of a client rectangle.
/// The parent supplies its actual band and common metrics at solve time.
#[derive(Clone, Copy, Debug)]
pub(crate) struct WorkspaceInput {
    pub density: Density,
    pub nav_label: i32,
    pub left_preferred: Option<i32>,
    pub inspector: bool,
    pub inspector_preferred: Option<i32>,
    pub grid_view: bool,
    pub hierarchy: Option<BrowserConstraints>,
    pub task_min: Option<i32>,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct WindowInput {
    pub width_px: i32,
    pub height_px: i32,
    pub metrics: Metrics,
    pub chrome_density: Density,
    pub status: bool,
    pub folder_title: bool,
    /// Actual native toolbars, not a guess about their contents.
    pub navigation_px: i32,
    pub tools_px: i32,
    pub scrollbar_px: i32,
    pub sidebar: bool,
    pub tree: bool,
    pub workspace: WorkspaceInput,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct WorkspacePlan {
    pub card: Rect,
    pub sidebar: Rect,
    pub tree: Rect,
    pub inspector: Rect,
    pub left_mode: RegionMode,
    pub inspector_mode: RegionMode,
    pub split_tree: Rect,
    pub split_inspector: Rect,
    pub gap: i32,
    pub hierarchy: Option<BrowserConstraints>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct WindowPlan {
    pub tabs: Rect,
    pub navigation: Rect,
    pub tools: Rect,
    pub breadcrumbs: Rect,
    pub address: Rect,
    pub search_field: Rect,
    pub search: Rect,
    pub commands: Rect,
    pub status: Rect,
    pub folder_title: Rect,
    pub workspace: WorkspacePlan,
}

pub(crate) fn window_plan(input: &WindowInput) -> WindowPlan {
    let m = input.metrics;
    let (w, h) = (input.width_px.max(0), input.height_px.max(0));
    let d = m.dip(w);
    let s = spacing(d, m.font_em, m.dip_min(m.line_px), input.chrome_density);
    let c = chrome(m.dip(h), &s);
    let pad = m.px(s.outer_x).min(w / 2);
    // At extreme short heights, first reduce status whitespace, then hide
    // this secondary band rather than clipping its measured text or giving
    // it the last line of primary chrome. The profile preference is unchanged.
    let status_room = (h - m.px(s.line)).max(0);
    let sh = if input.status && status_room >= m.px(c.status_min) {
        m.px(c.status).min(status_room)
    } else {
        0
    };
    let (mut th, mut hh, mut nh) = (m.px(c.tabs), m.px(c.header), m.px(c.control));
    let bands = header_bands(input.folder_title);
    let need = m.px(32).max(m.line_px + m.px(8))
        + 2 * m.row_px(input.workspace.density)
        + input.scrollbar_px.max(0);
    // Preserve existing compact chrome policy, but an extremely short client
    // cannot extend the header into the status strip or return negative rects.
    if h - sh - th - bands * hh < need {
        nh = nh.min(m.line_px + m.px(4));
        hh = hh.min(nh + m.px(8));
        th = th.min(m.line_px + m.px(8));
    }
    let bottom = h - sh;
    th = th.min(bottom);
    hh = hh.min((bottom - th) / bands);
    nh = nh.min(hh);
    let y = th + (hh - nh) / 2;
    let nw = input.navigation_px.max(0).min((w - 2 * pad).max(0));
    let tw = input.tools_px.max(0).min((w - 2 * pad - nw).max(0));
    let cx = (2 * pad + nw).min(w);
    let room = (w - tw - 3 * pad - cx).max(0);
    let sw = (room * 28 / 100).clamp(m.px(128), m.px(320)).min(room);
    let sw = sw.min((room - m.px(160)).max(m.px(128))).min(room);
    let cw = (room - sw).max(0);
    let eh = (m.line_px + m.px(2)).min(nh).max(0);
    let ex = m.px(28).min(cw);
    let gx = m.px(32).min(sw);
    let edit_y = y + (nh - eh) / 2;
    let field_x = (cx + cw + pad).min(w);
    let top = th + bands * hh;

    let workspace = input.workspace;
    let ri = Input {
        width: d,
        height: m.dip(bottom - top),
        font_em: m.font_em,
        measured_line: m.dip_min(m.line_px),
        density: workspace.density,
        left_count: i32::from(input.sidebar) + i32::from(input.tree),
        nav_label: workspace.nav_label,
        left_preferred: workspace.left_preferred,
        inspector: workspace.inspector,
        inspector_preferred: workspace.inspector_preferred,
        grid_view: workspace.grid_view,
        hierarchy_min: workspace
            .hierarchy
            .map(|bounds| [m.dip_min(bounds.minimum_width(2)), m.dip_min(bounds.minimum_width(3))]),
        task_min: workspace.task_min,
    };
    let ws = solve(&ri);
    let workspace = WorkspacePlan {
        hierarchy: workspace.hierarchy,
        ..project_workspace(&ws, m, w, top, bottom, input.sidebar, input.tree)
    };
    WindowPlan {
        tabs: Rect::from_edges(0, 0, w, th),
        navigation: Rect::from_edges(pad, y, pad + nw, y + nh),
        tools: Rect::from_edges(w - pad - tw, y, w - pad, y + nh),
        breadcrumbs: Rect::from_edges(cx, y, cx + cw, y + nh),
        address: Rect::from_edges(cx + ex, edit_y, cx + (cw - 2 * pad).max(ex), edit_y + eh),
        search_field: Rect::from_edges(field_x, y, (field_x + sw).min(w), y + nh),
        search: Rect::from_edges(
            field_x + gx,
            edit_y,
            field_x + (sw - pad).max(gx),
            edit_y + eh,
        ),
        commands: Rect::from_edges(
            pad,
            th + hh + (hh - nh) / 2,
            w - pad,
            th + hh + (hh - nh) / 2 + nh,
        ),
        status: Rect::from_edges(0, bottom, w, h),
        folder_title: if input.folder_title {
            Rect::from_edges(pad, th + 2 * hh, w - pad, top)
        } else {
            Rect::default()
        },
        workspace,
    }
}

fn project_workspace(
    sol: &Solution,
    m: Metrics,
    width: i32,
    top: i32,
    bottom: i32,
    sidebar: bool,
    tree: bool,
) -> WorkspacePlan {
    let h = bottom - top;
    let gap = m.px(sol.gap);
    let pad = m.px(sol.spacing.content_pad);
    let left_dock = sol.left.mode == RegionMode::Dock;
    let inspector_dock = sol.inspector.mode == RegionMode::Dock;
    let left = m.px(sol.main.x).min(width);
    // Anchor the final right boundary to the actual physical client edge.
    // The unrepresentable fractional DIP belongs to main, not an extra gap.
    let outer = m.px(sol.spacing.outer_x);
    let right = (width
        - outer
        - if inspector_dock {
            gap + m.px(sol.inspector.width)
        } else {
            0
        })
    .max(left);
    let xpad = pad.min((right - left) / 2);
    let ypad = pad.min(h / 2);
    let card = Rect::from_edges(left + xpad, top + ypad, right - xpad, bottom - ypad);

    let inspector = if sol.inspector.mode == RegionMode::Hidden {
        Rect::default()
    } else {
        let r = width - if inspector_dock { outer.min(width) } else { 0 };
        let iw = m.px(if inspector_dock {
            sol.inspector.width
        } else {
            sol.inspector.overlay_width
        });
        Rect::from_edges((r - iw).max(0), top, r, bottom)
    };
    let split_inspector = if inspector_dock {
        Rect::from_edges((inspector.x - gap).max(0), top, inspector.x, bottom)
    } else {
        Rect::default()
    };

    let (mut sidebar_rect, mut tree_rect, mut split_tree) =
        (Rect::default(), Rect::default(), Rect::default());
    if sol.left.mode != RegionMode::Hidden {
        let both = sidebar && tree;
        let stacked = sol.left_overlay_stacked && both;
        let (mut x, mut y) = (0, top);
        let overlay = m.px(sol.left.overlay_width).min(width);
        let section_h = if stacked { (h - gap).max(0) / 2 } else { h };
        let section_w = if left_dock {
            m.px(sol.left.width)
        } else if both && !stacked {
            (overlay - gap).max(0) / 2
        } else {
            overlay
        };
        if left_dock {
            // Project the common boundaries, not each width separately.
            let dock = |index: i32| {
                let logical = index * (sol.left.width + sol.gap);
                Rect::from_edges(
                    m.px(logical),
                    top,
                    m.px(logical + sol.left.width).min(width),
                    bottom,
                )
            };
            if sidebar {
                sidebar_rect = dock(0);
            }
            if tree {
                tree_rect = dock(i32::from(sidebar));
            }
        } else {
            if sidebar {
                sidebar_rect = Rect::from_edges(
                    x,
                    y,
                    (x + section_w).min(width),
                    (y + section_h).min(bottom),
                );
                if stacked {
                    y = (y + section_h + gap).min(bottom);
                } else {
                    x = (x + section_w + gap).min(width);
                }
            }
            if tree {
                tree_rect = Rect::from_edges(x, y, (x + section_w).min(width), bottom);
            }
        }
        if left_dock {
            // Shared border follows the exact projected region boundary rather
            // than the sum of independently rounded logical widths.
            split_tree = Rect::from_edges(
                if tree {
                    tree_rect.right()
                } else {
                    sidebar_rect.right()
                },
                top,
                left,
                bottom,
            );
        }
    }

    WorkspacePlan {
        card,
        sidebar: sidebar_rect,
        tree: tree_rect,
        inspector,
        left_mode: sol.left.mode,
        inspector_mode: sol.inspector.mode,
        split_tree,
        split_inspector,
        gap,
        hierarchy: None,
    }
}

/// Native Details uses the actual list client after its scrollbars are known;
/// icon views do the same. Both initial view apply and resize use this pitch.
pub(crate) fn icon_pitch(
    width_px: i32,
    m: Metrics,
    text_dpi: u32,
    size_dip: i32,
    density: Density,
    check_slot_px: i32,
) -> (i32, i32) {
    let size = m.px(size_dip);
    let text_px = |v: i32| (i64::from(v) * i64::from(text_dpi.max(1)) / 96) as i32;
    let check_reserve = if check_slot_px > 0 {
        // Include the same visual inset that cover_checkbox may add
        // around a slot protruding beyond the native item's content.
        m.dip_min(check_slot_px + m.px(GRID_CHECK_GAP_DIP) + row_highlight_inset(m.dpi).0)
    } else {
        0
    };
    let side = spacing(0, m.font_em, 0, density).card_pad_x.max(check_reserve);
    let min = size_dip + 2 * side;
    let g = grid(m.dip(width_px), m.font_em, density, Some(min));
    let x = if width_px > 0 {
        m.px(g.tile_width + g.tile_gap)
    } else {
        size + text_px(40)
    };
    (x.max(m.px(min)), size + text_px(44))
}

/// Dual prefers a horizontal arrangement; two panes share any shorter span
/// evenly when their individual minima are physically impossible.
pub(crate) const DUAL_MIN_PANE_DIP: i32 = 160;

pub(crate) fn split_first(span: i32, gap: i32, min: i32, ratio: i32) -> i32 {
    let room = (span - gap).max(0);
    let first = room - room * ratio.clamp(100, 900) / 1000;
    if room >= 2 * min {
        first.clamp(min, room - min)
    } else {
        room / 2
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct DualPlan {
    pub slots: [Rect; 2],
    pub captions: [Rect; 2],
    pub bodies: [Rect; 2],
    pub divider: Rect,
}

/// Child layout within the resolved workspace. The same output supplies
/// paint, hit test and native placement; caption size cannot eat the body.
pub(crate) fn dual_plan(card: Rect, m: Metrics, text_dpi: u32, gap: i32, ratio: i32) -> DualPlan {
    let min = m.px(DUAL_MIN_PANE_DIP);
    let horizontal = card.w >= 2 * min + gap;
    let span = if horizontal { card.w } else { card.h };
    let gap = gap.max(0).min(span);
    let half = split_first(span, gap, min, ratio);
    let (first, second, divider) = if horizontal {
        let x = card.x + half;
        (
            Rect::from_edges(card.x, card.y, x, card.bottom()),
            Rect::from_edges(x + gap, card.y, card.right(), card.bottom()),
            Rect::from_edges(x, card.y, x + gap, card.bottom()),
        )
    } else {
        let y = card.y + half;
        (
            Rect::from_edges(card.x, card.y, card.right(), y),
            Rect::from_edges(card.x, y + gap, card.right(), card.bottom()),
            Rect::from_edges(card.x, y, card.right(), y + gap),
        )
    };
    let slots = [first, second];
    let cap = (26 * text_dpi.max(1) as i32 / 96).max(m.line_px);
    let captions =
        slots.map(|r| Rect::from_edges(r.x, r.y, r.right(), r.y + cap.min((r.h - 1).max(0))));
    let bodies = std::array::from_fn(|i| {
        Rect::from_edges(
            slots[i].x,
            captions[i].bottom(),
            slots[i].right(),
            slots[i].bottom(),
        )
    });
    DualPlan {
        slots,
        captions,
        bodies,
        divider,
    }
}

/// Column-browser pitch includes a trailing separator in the allocator's
/// budget; the actual visible rectangle excludes that separator. Project
/// both LTR and RTL from one geometry function.
pub(crate) fn browser_constraints(m: Metrics, chrome_px: i32) -> BrowserConstraints {
    let f = effective_font(m.font_em);
    let scale = DpiScale::new(m.dpi, 100);
    let to_px = |v: i32| ((i64::from(v) * i64::from(scale.raw()) + 95) / 96) as i32;
    let gap = scale.geometry_round(BROWSER_DIVIDER_DIP).max(1);
    // The actual row chrome is already measured in physical pixels. Only
    // the text allowance and semantic floor are projected from DIP.
    let pitch = |em: f32| (to_px((em * f).ceil() as i32) + chrome_px.max(0)).max(to_px(176)) + gap;
    BrowserConstraints {
        min: pitch(12.0),
        preferred: pitch(17.0),
        max: pitch(22.0),
        gap,
    }
}

pub(crate) fn browser_frames(card: Rect, pitches: &[i32], gap: i32, rtl: bool) -> Vec<Rect> {
    let mut origin = if rtl { card.right() } else { card.x };
    pitches
        .iter()
        .map(|&pitch| {
            let inner = (pitch - gap).max(0);
            let (x0, x1) = if rtl {
                let bounds = ((origin - inner).max(card.x), origin.max(card.x));
                origin -= pitch;
                bounds
            } else {
                let bounds = (origin.min(card.right()), (origin + inner).min(card.right()));
                origin += pitch;
                bounds
            };
            Rect::from_edges(x0, card.y, x1, card.bottom())
        })
        .collect()
}

/// Physical inter-column hit rectangles in logical path order (also RTL).
pub(crate) fn browser_dividers(frames: &[Rect]) -> Vec<Rect> {
    frames
        .windows(2)
        .map(|pair| {
            let (left, right) = if pair[0].x <= pair[1].x {
                (pair[0], pair[1])
            } else {
                (pair[1], pair[0])
            };
            Rect::from_edges(
                left.right(),
                left.y.max(right.y),
                right.x,
                left.bottom().min(right.bottom()),
            )
        })
        .collect()
}

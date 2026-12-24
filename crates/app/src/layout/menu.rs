//! Pure owned-menu space projection. Native HMENU still decides the popup's
//! frame, placement, scrolling, and interaction; its item adapter consumes one
//! measured plan for WM_MEASUREITEM and WM_DRAWITEM.
use super::{Density, DpiScale, Rect};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MenuTokens {
    pub minimum: i32,
    pub pad_y: i32,
    pub inset_y: i32,
    pub group: i32,
    pub inset_x: i32,
    pub pad_x: i32,
    pub icon: i32,
    pub gap: i32,
    pub shortcut_gap: i32,
    pub hairline: i32,
}

impl MenuTokens {
    pub(crate) fn at(dpi: u32, density: Density) -> Self {
        let scale = DpiScale::new(dpi, 100);
        let dpi = scale.raw().clamp(48, 768);
        let ceil = |dip: i32| ((i64::from(dip) * i64::from(dpi) + 95) / 96) as i32;
        let round = |dip: i32| ((i64::from(dip) * i64::from(dpi) + 48) / 96) as i32;
        let (min, pad, inset, group) = match density {
            Density::Compact => (24, 2, 1, 4),
            Density::Balanced | Density::Gallery => (32, 4, 2, 8),
            Density::Roomy => (36, 6, 2, 8),
        };
        Self {
            minimum: ceil(min),
            pad_y: ceil(pad),
            inset_y: ceil(inset),
            group: ceil(group),
            inset_x: round(4),
            pad_x: round(12),
            icon: round(16),
            gap: round(8),
            shortcut_gap: round(16),
            hairline: 1,
        }
    }

    pub(crate) fn action_height(self, measured_line: i32) -> i32 {
        self.minimum.max(measured_line.max(self.icon) + 2 * (self.pad_y + self.inset_y))
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct MenuMeasure {
    pub label: i32,
    pub shortcut: i32,
    pub check: bool,
    pub icon: bool,
    pub arrow: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MenuPlan {
    pub tokens: MenuTokens,
    pub width: i32,
    pub row_height: i32,
    checks: bool,
    icons: bool,
    arrows: bool,
    shortcut: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MenuRow {
    pub highlight: Rect,
    pub check: Rect,
    pub icon: Rect,
    pub label: Rect,
    pub shortcut: Rect,
    pub arrow: Rect,
}

impl MenuPlan {
    pub(crate) fn solve(
        tokens: MenuTokens,
        line: i32,
        work_width: i32,
        items: &[MenuMeasure],
    ) -> Option<Self> {
        let checks = items.iter().any(|m| m.check);
        let icons = items.iter().any(|m| m.icon);
        let arrows = items.iter().any(|m| m.arrow);
        let label = items.iter().map(|m| m.label).max().unwrap_or(0).max(0);
        let shortcut = items.iter().map(|m| m.shortcut).max().unwrap_or(0).max(0);
        let fixed = 2 * (tokens.inset_x + tokens.pad_x)
            + (tokens.icon + tokens.gap)
                * (i32::from(checks) + i32::from(icons) + i32::from(arrows));
        // Reserve space for USER32's outer frame and possible native submenu arrow.
        let available = work_width.saturating_sub(2 * tokens.icon).max(0);
        if available < fixed + tokens.icon {
            return None;
        }
        let shortcut = if shortcut > 0 {
            (available - fixed - tokens.icon - tokens.shortcut_gap).max(0).min(shortcut)
        } else {
            0
        };
        let width = (fixed
            + label.max(tokens.icon).min(available)
            + shortcut
            + if shortcut > 0 { tokens.shortcut_gap } else { 0 })
        .min(available);
        Some(Self {
            tokens,
            width,
            row_height: tokens.action_height(line),
            checks,
            icons,
            arrows,
            shortcut,
        })
    }

    /// Reproject the actual native item rectangle (USER32 may add a frame allowance).
    /// Saturate smaller transient bounds rather than producing negative or overlapping rectangles.
    pub(crate) fn row(self, bounds: Rect, mirror: bool) -> MenuRow {
        let t = self.tokens;
        let x = (t.inset_x + t.pad_x).min(bounds.w / 2);
        let vertical = (t.inset_y + t.pad_y).min(bounds.h / 2);
        let y0 = bounds.y + vertical;
        let y1 = bounds.bottom() - vertical;
        let mut left = bounds.x + x;
        let mut right = bounds.right() - x;
        let slot = |l: i32, r: i32| Rect::from_edges(l, y0, r, y1);
        let take_left = |left: &mut i32, right: i32, present: bool| {
            let a = *left;
            if present {
                *left = (*left + t.icon).min(right);
            }
            let rect = slot(a, *left);
            if present {
                *left = (*left + t.gap).min(right);
            }
            rect
        };
        let take_right = |right: &mut i32, left: i32, width: i32, gap: i32| {
            let b = *right;
            *right = (*right - width).max(left);
            let rect = slot(*right, b);
            if width > 0 {
                *right = (*right - gap).max(left);
            }
            rect
        };
        let check = take_left(&mut left, right, self.checks);
        let icon = take_left(&mut left, right, self.icons);
        let arrow = take_right(
            &mut right,
            left,
            if self.arrows { t.icon } else { 0 },
            t.gap,
        );
        let shortcut = take_right(&mut right, left, self.shortcut, t.shortcut_gap);
        let label = slot(left, right);
        let ix = t.inset_x.min(bounds.w / 2);
        let iy = t.inset_y.min(bounds.h / 2);
        let project = |r: Rect| {
            if mirror {
                Rect {
                    x: bounds.x + bounds.right() - r.right(),
                    ..r
                }
            } else {
                r
            }
        };
        MenuRow {
            highlight: Rect::from_edges(
                bounds.x + ix,
                bounds.y + iy,
                bounds.right() - ix,
                bounds.bottom() - iy,
            ),
            check: project(check),
            icon: project(icon),
            label: project(label),
            shortcut: project(shortcut),
            arrow: project(arrow),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_density_minima_and_measured_line_are_independent_of_file_rows() {
        for (density, min, group) in [
            (Density::Compact, 24, 4),
            (Density::Balanced, 32, 8),
            (Density::Gallery, 32, 8),
            (Density::Roomy, 36, 8),
        ] {
            let t = MenuTokens::at(96, density);
            assert_eq!((t.action_height(18), t.group), (min, group));
            assert_eq!(t.action_height(40), 40 + 2 * (t.pad_y + t.inset_y));
        }
    }

    #[test]
    fn measured_columns_conserve_bounds_and_mirror_at_fractional_dpi() {
        for dpi in [96, 120, 144, 192] {
            for line in [18, 40, 70] {
                let t = MenuTokens::at(dpi, Density::Balanced);
                for work in [180, 260, 640, 1440] {
                    let Some(p) = MenuPlan::solve(
                        t,
                        line,
                        work,
                        &[
                            MenuMeasure {
                                label: 900,
                                shortcut: 200,
                                check: true,
                                icon: true,
                                arrow: true,
                            },
                            MenuMeasure {
                                label: 50,
                                ..Default::default()
                            },
                        ],
                    ) else {
                        continue;
                    };
                    assert!(p.width <= work - 2 * t.icon);
                    assert!(p.row_height >= line + 2 * (t.pad_y + t.inset_y));
                    for actual_width in [10, p.width, p.width + 10] {
                        let bounds = Rect {
                            x: 17,
                            y: 13,
                            w: actual_width,
                            h: p.row_height,
                        };
                        let a = p.row(bounds, false);
                        let b = p.row(bounds, true);
                        for (l, r) in [
                            (a.check, b.check),
                            (a.icon, b.icon),
                            (a.label, b.label),
                            (a.shortcut, b.shortcut),
                            (a.arrow, b.arrow),
                        ] {
                            assert!(
                                l.x >= bounds.x
                                    && l.right() <= bounds.right()
                                    && l.y >= bounds.y
                                    && l.bottom() <= bounds.bottom()
                            );
                            assert_eq!(l.w, r.w);
                            assert_eq!(l.x + r.right(), bounds.x + bounds.right());
                        }
                        assert!(
                            a.check.right() <= a.icon.x
                                && a.icon.right() <= a.label.x
                                && a.label.right() <= a.shortcut.x
                                && a.shortcut.right() <= a.arrow.x
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn text_only_does_not_reserve_unused_columns() {
        let t = MenuTokens::at(96, Density::Balanced);
        let p = MenuPlan::solve(
            t,
            18,
            800,
            &[MenuMeasure {
                label: 100,
                ..Default::default()
            }],
        )
        .unwrap();
        let r = p.row(
            Rect {
                x: 0,
                y: 0,
                w: p.width,
                h: p.row_height,
            },
            false,
        );
        assert_eq!(r.label.w, 100);
        assert_eq!((r.icon.w, r.check.w, r.shortcut.w, r.arrow.w), (0, 0, 0, 0));
        assert!(MenuPlan::solve(t, 18, 10, &[]).is_none());
    }
}

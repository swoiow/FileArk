//! Tile/Content geometry: semantic baselines projected against the native
//! cell and actual content measurements. No HWND or state-dependent input.
use super::{DpiScale, Rect};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TileMetrics {
    pub dpi: u32,
    pub line: i32,
    pub lines: usize,
    pub icon: (i32, i32),
    pub check: (i32, i32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TilePlan {
    pub background: Rect,
    pub content: Rect,
    pub checkbox: Option<Rect>,
    pub icon: Rect,
    pub label: Rect,
    lines: usize,
}

impl TilePlan {
    /// Split the available label rectangle once, assigning rounding
    /// remainder to the same lines for text and storage gauges.
    pub(crate) fn line(self, index: usize) -> Rect {
        let index = index.min(self.lines - 1) as i32;
        let count = self.lines as i32;
        Rect::from_edges(
            self.label.x,
            self.label.y + self.label.h * index / count,
            self.label.right(),
            self.label.y + self.label.h * (index + 1) / count,
        )
    }
}

impl TileMetrics {
    // Logical DIP role baselines, independent of text scale and row state.
    const BACKGROUND_INSET: i32 = 2;
    const CONTENT_PAD_X: i32 = 8;
    const CONTENT_PAD_Y: i32 = 6;
    const CHECK_GAP: i32 = 4;
    const ICON_GAP: i32 = 8;

    pub(crate) fn outer(dpi: u32) -> i32 {
        DpiScale::new(dpi, 100).geometry_round(Self::BACKGROUND_INSET)
    }

    fn px(self, dip: i32) -> i32 {
        DpiScale::new(self.dpi, 100).geometry_round(dip)
    }

    pub(crate) fn pad_x(self) -> i32 {
        self.px(Self::CONTENT_PAD_X)
    }
    pub(crate) fn pad_y(self) -> i32 {
        self.px(Self::CONTENT_PAD_Y)
    }

    fn count(self) -> usize {
        self.lines.clamp(1, 4)
    }

    fn content_height(self) -> i32 {
        (self.line.max(1) * self.count() as i32).max(self.icon.1).max(self.check.1)
    }

    /// Minimum measured height of the whole allocated tile, not a
    /// fixed font-independent row height.
    pub(crate) fn height(self) -> i32 {
        self.content_height() + 2 * (Self::outer(self.dpi) + self.pad_y())
    }

    pub(crate) fn solve(self, bounds: Rect) -> Option<TilePlan> {
        let outer = Self::outer(self.dpi);
        let bg = Rect::from_edges(
            bounds.x + outer,
            bounds.y + outer,
            bounds.right() - outer,
            bounds.bottom() - outer,
        );
        let icon = self.icon;
        if icon.0 <= 0 || icon.1 <= 0 || bg.h < self.content_height() {
            return None;
        }
        let check = if self.check.0 > 0 && self.check.1 > 0 {
            self.check
        } else {
            (0, 0)
        };
        let check_gap = if check.0 > 0 {
            self.px(Self::CHECK_GAP)
        } else {
            0
        };
        let icon_gap = self.px(Self::ICON_GAP);
        // Protect real icon/check sizes and at least a pixel of label.
        // Content is clipped/ellipsized at the label, never at the icon.
        let fixed = icon.0 + check.0 + check_gap + icon_gap + 1;
        if bg.w < fixed {
            return None;
        }
        let xpad = self.pad_x().min((bg.w - fixed) / 2);
        let ypad = self.pad_y().min((bg.h - self.content_height()) / 2);
        let content = Rect::from_edges(
            bg.x + xpad,
            bg.y + ypad,
            bg.right() - xpad,
            bg.bottom() - ypad,
        );
        let centered = |x, (w, h)| Rect {
            x,
            y: content.y + (content.h - h) / 2,
            w,
            h,
        };
        let checkbox = (check.0 > 0).then(|| centered(content.x, check));
        let icon = centered(content.x + check.0 + check_gap, icon);
        let label = Rect::from_edges(
            icon.right() + icon_gap,
            content.y,
            content.right(),
            content.bottom(),
        );
        Some(TilePlan {
            background: bg,
            content,
            checkbox,
            icon,
            label,
            lines: self.count(),
        })
    }
}

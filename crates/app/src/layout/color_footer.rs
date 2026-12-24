//! Pinned sidebar color shortcuts. One projection for paint, input and MSAA;
//! the ordinary navigation rows retain their own scrollable geometry.
use super::{DpiScale, Rect};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ColorFooter {
    pub band: Rect,
    pub heading: Rect,
    pub columns: usize,
    count: usize,
    left: i32,
    first_y: i32,
    cell_w: i32,
    cell_h: i32,
}

impl ColorFooter {
    const PAD_DIP: i32 = 6;
    const CELL_PREF_DIP: i32 = 26;
    const CELL_MIN_DIP: i32 = 22;

    pub(crate) fn solve(
        width: i32,
        height: i32,
        dpi: u32,
        heading_line: i32,
        count: usize,
    ) -> Option<Self> {
        if width <= 0 || height <= 0 || count == 0 {
            return None;
        }
        let scale = DpiScale::new(dpi, 100);
        let px = |v| scale.geometry_round(v).max(1);
        let pad = px(Self::PAD_DIP).min(width / 4).min(height / 4);
        let usable = width - 2 * pad;
        let available_h = height - 2 * pad;
        let count_i = i32::try_from(count).ok()?;
        let columns = (usable / px(Self::CELL_MIN_DIP))
            .max(1)
            .min(count_i)
            // When the client is unusually short, retain the actions
            // before the preferred cell width or the heading.
            .max(count.div_ceil(available_h.max(1) as usize) as i32)
            .min(usable);
        if columns < 1 {
            return None;
        }
        let rows = count.div_ceil(columns as usize) as i32;
        if available_h < rows {
            return None;
        }
        let preferred = px(Self::CELL_PREF_DIP);
        let requested_heading = heading_line.max(1) + px(4);
        let preferred_h = preferred.max(requested_heading);
        let heading_h = if requested_heading + rows * preferred_h <= available_h {
            requested_heading
        } else {
            0
        };
        let cell_h = preferred_h.min((available_h - heading_h) / rows);
        let cell_w = preferred.min(usable / columns);
        let band_h = 2 * pad + heading_h + rows * cell_h;
        let top = height - band_h;
        Some(Self {
            band: Rect::from_edges(0, top, width, height),
            heading: Rect::from_edges(pad, top + pad, width - pad, top + pad + heading_h),
            columns: columns as usize,
            count,
            left: pad,
            first_y: top + pad + heading_h,
            cell_w,
            cell_h,
        })
    }

    pub(crate) fn cell(self, index: usize) -> Option<Rect> {
        if index >= self.count {
            return None;
        }
        let x = self.left + (index % self.columns) as i32 * self.cell_w;
        let y = self.first_y + (index / self.columns) as i32 * self.cell_h;
        Some(Rect {
            x,
            y,
            w: self.cell_w,
            h: self.cell_h,
        })
    }

    pub(crate) fn hit(self, x: i32, y: i32) -> Option<usize> {
        (0..self.count).find(|&i| {
            self.cell(i)
                .is_some_and(|r| (r.x..r.right()).contains(&x) && (r.y..r.bottom()).contains(&y))
        })
    }
}

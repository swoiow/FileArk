//! Native scrollbar visual geometry. The OS owns the lane, thumb position,
//! thumb length and input; this solver changes only cross-axis thickness.
use super::{DpiScale, Rect};

pub(crate) const SCROLL_REST_DIP: i32 = 6;
pub(crate) const SCROLL_HOT_DIP: i32 = 8;
pub(crate) const SCROLL_HIT_DIP: i32 = 16;

/// Thumb coordinates are offsets from the native lane's first edge.
/// Do not inflate the native thumb along its direction of travel: a painted
/// but unclickable extension would dispatch a page action instead of a drag.
pub(crate) fn scroll_thumb(
    lane: Rect,
    vertical: bool,
    start: i32,
    end: i32,
    dpi: u32,
    hot: bool,
) -> Option<Rect> {
    let scale = DpiScale::new(dpi, 100);
    let (cross, length) = if vertical {
        (lane.w, lane.h)
    } else {
        (lane.h, lane.w)
    };
    if cross < scale.geometry_round(SCROLL_HIT_DIP) || start < 0 || end > length || start >= end {
        return None;
    }
    let width = scale
        .geometry_round(if hot { SCROLL_HOT_DIP } else { SCROLL_REST_DIP })
        .min(cross)
        .min(end - start)
        .max(1);
    let inset = (cross - width) / 2;
    Some(if vertical {
        Rect::from_edges(
            lane.x + inset,
            lane.y + start,
            lane.x + inset + width,
            lane.y + end,
        )
    } else {
        Rect::from_edges(
            lane.x + start,
            lane.y + inset,
            lane.x + end,
            lane.y + inset + width,
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cross_axis_is_dpi_scaled_without_moving_native_thumb() {
        for dpi in [96, 120, 144, 192] {
            let scale = DpiScale::new(dpi, 100);
            let width = scale.geometry_round(17);
            let lane = Rect::from_edges(10, 20, 10 + width, 220);
            for hot in [false, true] {
                let thumb = scroll_thumb(lane, true, 17, 81, dpi, hot).unwrap();
                assert_eq!((thumb.y, thumb.bottom()), (37, 101));
                assert_eq!(thumb.w, scale.geometry_round(if hot { 8 } else { 6 }));
                assert!(thumb.x >= lane.x && thumb.right() <= lane.right());
            }
        }
    }

    #[test]
    fn horizontal_and_short_thumb_keep_the_same_hit_interval() {
        let lane = Rect::from_edges(0, 0, 400, 17);
        let thumb = scroll_thumb(lane, false, 200, 205, 96, true).unwrap();
        assert_eq!((thumb.x, thumb.right(), thumb.h), (200, 205, 5));
        assert_eq!(
            scroll_thumb(lane, false, 0, 400, 96, false).unwrap().right(),
            400
        );
    }

    #[test]
    fn undersized_or_invalid_native_lane_retains_system_paint() {
        let lane = Rect::from_edges(0, 0, 13, 100);
        assert!(scroll_thumb(lane, true, 10, 30, 96, false).is_none());
        let lane = Rect::from_edges(0, 0, 17, 100);
        for (a, b) in [(-1, 10), (9, 9), (80, 101), (20, 10)] {
            assert!(scroll_thumb(lane, true, a, b, 96, true).is_none());
        }
    }
}

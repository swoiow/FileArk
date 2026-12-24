//! Semantic color-marker geometry. A badge sits *inside* the measured icon
//! square; standalone markers retain their own centered role. No selection
//! state, label width or font scale participates in these bounds.
use super::{DpiScale, Rect, image_origin};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ColorMarkerRole {
    Column,
    Footer,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ColorMarker {
    pub rect: Rect,
    /// Knockout rim in eighths of a physical pixel (0.75 DIP for an
    /// icon overlay; absent on a plain color cell/footer).
    pub rim_eighths: i32,
}

impl ColorMarker {
    const BADGE_MIN_DIP: i32 = 8;
    const BADGE_MAX_DIP: i32 = 14;
    const COLUMN_DIP: i32 = 10;
    const FOOTER_DIP: i32 = 12;

    pub(crate) fn badge(slot: Rect, image: (i32, i32), dpi: u32) -> Option<Self> {
        let (w, h) = image;
        let side = w.min(h);
        let scale = DpiScale::new(dpi, 100);
        let size = (side / 6)
            .max(scale.geometry_round(Self::BADGE_MIN_DIP))
            .min(scale.geometry_round(Self::BADGE_MAX_DIP))
            .min(side / 2);
        if size < 3 || w <= 0 || h <= 0 {
            return None;
        }
        let x = image_origin(slot.x, slot.w, w);
        let y = image_origin(slot.y, slot.h, h);
        let top = y + (h - side) / 2;
        Some(Self {
            rect: Rect {
                x: x + w - size,
                y: top,
                w: size,
                h: size,
            },
            // 0.75 DIP, projected in 1/8-pixel units. Keep a real colored center.
            rim_eighths: scale.geometry_round(6).clamp(1, (size - 2) * 4),
        })
    }

    pub(crate) fn centered(bounds: Rect, dpi: u32, role: ColorMarkerRole) -> Option<Self> {
        let px = DpiScale::new(dpi, 100);
        let (diameter, pad) = match role {
            ColorMarkerRole::Column => (Self::COLUMN_DIP, 0),
            ColorMarkerRole::Footer => (Self::FOOTER_DIP, 1),
        };
        let size = px.geometry_round(diameter).min(bounds.w - 2 * pad).min(bounds.h - 2 * pad);
        if size < 3 {
            return None;
        }
        Some(Self {
            rect: Rect {
                x: bounds.x + (bounds.w - size) / 2,
                y: bounds.y + (bounds.h - size) / 2,
                w: size,
                h: size,
            },
            rim_eighths: 0,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn badge_and_plain_dot_preserve_their_semantic_sizes() {
        for dpi in [96, 120, 144, 192, 216] {
            let scale = DpiScale::new(dpi, 100);
            for logical in [16, 48, 96, 256] {
                let side = scale.geometry_round(logical);
                let slot = Rect {
                    x: 17,
                    y: 31,
                    w: side,
                    h: side + 6,
                };
                let marker = ColorMarker::badge(slot, (side, side + 6), dpi).unwrap();
                assert!(marker.rect.w >= scale.geometry_round(8).min(side / 2));
                assert!(marker.rect.w <= (side / 2).min(scale.geometry_round(14)));
                assert_eq!(marker.rect.right(), slot.right());
                assert_eq!(marker.rect.w, marker.rect.h);
                assert!(marker.rect.y >= slot.y && marker.rect.bottom() <= slot.bottom());
                assert!(marker.rim_eighths > 0);
            }
            for (role, dip) in [(ColorMarkerRole::Column, 10), (ColorMarkerRole::Footer, 12)] {
                let cell = Rect {
                    x: 23,
                    y: 40,
                    w: 70,
                    h: 60,
                };
                let marker = ColorMarker::centered(cell, dpi, role).unwrap();
                assert_eq!(marker.rect.w, scale.geometry_round(dip));
                assert_eq!(marker.rect.h, marker.rect.w);
                assert_eq!(marker.rim_eighths, 0);
                assert!((marker.rect.x + marker.rect.right() - cell.x - cell.right()).abs() <= 1);
                assert!((marker.rect.y + marker.rect.bottom() - cell.y - cell.bottom()).abs() <= 1);
            }
        }
        assert!(
            ColorMarker::centered(
                Rect {
                    x: 0,
                    y: 0,
                    w: 2,
                    h: 6
                },
                96,
                ColorMarkerRole::Column
            )
            .is_none()
        );
    }
}

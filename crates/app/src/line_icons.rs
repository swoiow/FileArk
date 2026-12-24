//! Filebox's original 16-unit command outlines, shared by every app-owned
//! glyph surface. The Segoe codepoint remains the native/high-contrast
//! fallback; Shell/file/provider bitmaps, UAC shield, cloud marks and
//! system check/radio-state glyphs never enter this registry.

mod geometry;
use std::cell::RefCell;
use std::collections::VecDeque;

use geometry::{Segment, segments};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Gdi::*;

/// Disambiguate Filebox commands that previously shared the same copy glyph. IDs
/// are meaningful only alongside their expected original glyph (other providers reuse numbers).
pub(crate) fn menu_glyph(id: usize, glyph: u16) -> u32 {
    match (id, glyph) {
        (i, 0xE8C8) if i == crate::CMD_COPY_PATH as usize => 0x10001,
        (i, 0xE8C8) if i == crate::CMD_COPY_SHA256 as usize => 0x10002,
        (i, 0xE8A7)
            if i == crate::list::OPEN_TAB
                || i == crate::panes::SIDE_TAB
                || i == crate::CMD_OPEN_TAB as usize =>
        {
            0x10003
        }
        (i, 0xE8AC) if i == crate::CMD_RENAME_SEVERAL as usize => 0x10005,
        (i, 0xE77F) if i == crate::CMD_PASTE_SHORTCUT as usize => 0x10004,
        _ => glyph as u32,
    }
}

/// Round 1.25-DIP strokes in a normalized 16-unit square. A shared
/// supersampled mask avoids rounding subpixel geometry differently in the
/// native menu bitmap and the painted toolbar/status/other command glyphs.
const STROKE_RADIUS: f32 = 1.25 / 2.0;
const MAX_SIDE: i32 = 128;
const MASK_BUDGET: usize = 96 * 1024;
const MAX_MASKS: usize = 128;

fn near(px: f32, py: f32, &[a, b, c, d]: &Segment) -> bool {
    let (dx, dy) = (c - a, d - b);
    let length2 = dx * dx + dy * dy;
    let t = if length2 > 0.0 {
        (((px - a) * dx + (py - b) * dy) / length2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let (ex, ey) = (px - a - t * dx, py - b - t * dy);
    ex * ex + ey * ey <= STROKE_RADIUS * STROKE_RADIUS
}

/// Union of round-capped line segments at 4x4 samples/pixel. A line only
/// visits its expanded bounding box; bit union prevents dark overlaps at
/// joins (including arcs). The cache retains only the resulting alpha mask.
fn coverage(lines: &[Segment], side: i32) -> Vec<u8> {
    let s = side as f32 / 16.0;
    let mut samples = vec![0u16; (side * side) as usize];
    for &[a, b, c, d] in lines {
        let x0 = ((a.min(c) - STROKE_RADIUS) * s).floor() as i32;
        let y0 = ((b.min(d) - STROKE_RADIUS) * s).floor() as i32;
        let x1 = ((a.max(c) + STROKE_RADIUS) * s).ceil() as i32;
        let y1 = ((b.max(d) + STROKE_RADIUS) * s).ceil() as i32;
        for y in y0.max(0)..y1.min(side) {
            for x in x0.max(0)..x1.min(side) {
                let bits = &mut samples[(y * side + x) as usize];
                if *bits == u16::MAX {
                    continue;
                }
                for j in 0..4 {
                    for i in 0..4 {
                        let bit = 1 << (j * 4 + i);
                        if *bits & bit != 0 {
                            continue;
                        }
                        let px = (x as f32 + (i as f32 + 0.5) / 4.0) / s;
                        let py = (y as f32 + (j as f32 + 0.5) / 4.0) / s;
                        if near(px, py, &[a, b, c, d]) {
                            *bits |= bit;
                        }
                    }
                }
            }
        }
    }
    samples
        .into_iter()
        .map(|bits| ((bits.count_ones() * 255 + 8) / 16) as u8)
        .collect()
}

struct Mask {
    key: (u32, i32),
    alpha: Vec<u8>,
}

#[derive(Default)]
struct Masks {
    used: usize,
    entries: VecDeque<Mask>,
}

impl Masks {
    fn get(&mut self, glyph: u32, side: i32, lines: &[Segment]) -> Option<&[u8]> {
        let key = (glyph, side);
        let entry = if let Some(i) = self.entries.iter().position(|e| e.key == key)
            && let Some(entry) = self.entries.remove(i)
        {
            entry
        } else {
            let alpha = coverage(lines, side);
            self.used += alpha.len();
            while self.entries.len() >= MAX_MASKS || self.used > MASK_BUDGET {
                let Some(old) = self.entries.pop_front() else {
                    break;
                };
                self.used -= old.alpha.len();
            }
            Mask { key, alpha }
        };
        self.entries.push_back(entry);
        self.entries.back().map(|entry| entry.alpha.as_slice())
    }
}

thread_local! {
    // UI-thread-only CPU masks, <96 KiB of alpha data; no retained HBITMAP,
    // DC, theme color or DPI-dependent native resource is carried across paint.
    static MASKS: RefCell<Masks> = RefCell::new(Masks::default());
}

/// Premultiplied BGRA, with an explicit row stride so the scratch DIB can
/// reuse one larger surface without copying/colorizing a temporary bitmap.
fn raster_strided(glyph: u32, side: i32, pixels: &mut [u8], stride: usize, color: u32) -> bool {
    let Some(lines) = segments(glyph) else {
        return false;
    };
    if !(10..=MAX_SIDE).contains(&side) {
        return false;
    }
    let width = side as usize * 4;
    let needed = (side as usize - 1).saturating_mul(stride).saturating_add(width);
    if stride < width || pixels.len() < needed {
        return false;
    }
    let (r, g, b) = (color & 255, (color >> 8) & 255, (color >> 16) & 255);
    MASKS
        .try_with(|cell| {
            let Ok(mut masks) = cell.try_borrow_mut() else {
                return false;
            };
            let Some(alpha) = masks.get(glyph, side, lines) else {
                return false;
            };
            for (y, scan) in alpha.chunks_exact(side as usize).enumerate() {
                let row = &mut pixels[y * stride..y * stride + width];
                for (pixel, &a) in row.as_chunks_mut::<4>().0.iter_mut().zip(scan) {
                    let n = a as u32;
                    *pixel = [(b * n / 255) as u8, (g * n / 255) as u8, (r * n / 255) as u8, a];
                }
            }
            true
        })
        .unwrap_or(false)
}

/// Exact-size native menu HBITMAP (owned by the popup).
pub(crate) fn raster_menu(glyph: u32, side: i32, pixels: &mut [u8], color: u32) -> bool {
    if !(10..=MAX_SIDE).contains(&side) || pixels.len() != (side * side * 4) as usize {
        return false;
    }
    raster_strided(glyph, side, pixels, side as usize * 4, color)
}

struct Scratch {
    dc: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u8,
}

impl Scratch {
    unsafe fn new() -> Option<Self> {
        let (bitmap, bits) = crate::views::dib(MAX_SIDE, MAX_SIDE)?;
        let dc = CreateCompatibleDC(None);
        if dc.is_invalid() {
            let _ = DeleteObject(bitmap.into());
            return None;
        }
        let old = SelectObject(dc, bitmap.into());
        if old.is_invalid() {
            let _ = DeleteDC(dc);
            let _ = DeleteObject(bitmap.into());
            return None;
        }
        Some(Self {
            dc,
            bitmap,
            old,
            bits,
        })
    }

    unsafe fn render(
        &mut self,
        dc: HDC,
        x: i32,
        y: i32,
        side: i32,
        raster: impl FnOnce(&mut [u8], usize) -> bool,
    ) -> bool {
        // Finish any pending GDI read of the DIB before directly writing its storage.
        let _ = GdiFlush();
        let layout = GetLayout(dc);
        if layout == u32::MAX || SetLayout(self.dc, DC_LAYOUT(layout)) == u32::MAX {
            return false;
        }
        // Both DCs use the same layout. A mirrored source DC starts at the
        // right edge of its bitmap: put the pixels there, in physical
        // left-to-right order, so copying preserves the caller's already
        // selected semantic glyph direction, not a second mirror.
        let offset = if layout & LAYOUT_RTL.0 != 0 {
            MAX_SIDE - side
        } else {
            0
        };
        let pixels = std::slice::from_raw_parts_mut(self.bits, (MAX_SIDE * MAX_SIDE * 4) as usize);
        let row_start = (offset * 4) as usize;
        if !raster(&mut pixels[row_start..], MAX_SIDE as usize * 4) {
            return false;
        }
        AlphaBlend(
            dc,
            x,
            y,
            side,
            side,
            self.dc,
            0,
            0,
            side,
            side,
            BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            },
        )
        .as_bool()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        unsafe {
            let _ = GdiFlush();
            SelectObject(self.dc, self.old);
            let _ = DeleteDC(self.dc);
            let _ = DeleteObject(self.bitmap.into());
        }
    }
}

thread_local! {
    // One 64-KiB source surface and DC per UI thread, reused at every glyph
    // size; never a per-icon native cache. The thread owns all selected GDI
    // objects and drops them after its last paint.
    static SCRATCH: RefCell<Option<Scratch>> = const { RefCell::new(None) };
}

/// Composites the same geometry/stroke as the native menu. If scratch
/// initialization, an exotic DC layout, or a nested paint fails, the caller
/// still has the native font fallback and no partially retained handles.
pub(crate) unsafe fn draw(dc: HDC, glyph: u32, bounds: &RECT, px: i32, color: u32) -> bool {
    let side = px.min(bounds.right - bounds.left).min(bounds.bottom - bounds.top);
    if !(10..=MAX_SIDE).contains(&side) || segments(glyph).is_none() {
        return false;
    }
    draw_square(dc, bounds, side, |pixels, stride| {
        raster_strided(glyph, side, pixels, stride, color)
    })
}

/// Reuse the existing UI-thread scratch DIB for other small premultiplied
/// vector marks. No new per-marker HBITMAP/DC or cache is allocated.
pub(crate) unsafe fn draw_square(
    dc: HDC,
    bounds: &RECT,
    side: i32,
    raster: impl FnOnce(&mut [u8], usize) -> bool,
) -> bool {
    if !(3..=MAX_SIDE).contains(&side)
        || side > bounds.right - bounds.left
        || side > bounds.bottom - bounds.top
    {
        return false;
    }
    let x = bounds.left + (bounds.right - bounds.left - side) / 2;
    let y = bounds.top + (bounds.bottom - bounds.top - side) / 2;
    SCRATCH
        .try_with(|cell| {
            let Ok(mut scratch) = cell.try_borrow_mut() else {
                return false;
            };
            if scratch.is_none() {
                *scratch = Scratch::new();
            }
            scratch.as_mut().is_some_and(|s| s.render(dc, x, y, side, raster))
        })
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Approved app-owned visual roles (rename/address share a shape; copy
    // address reuses Copy). Native state/security glyphs stay unmapped.
    const GLYPHS: &[u32] = &[
        0xE710, 0xE8C6, 0xE8C8, 0xE77F, 0xE8AC, 0xE70F, 0xE72D, 0xE74D, 0xE8CB, 0xE8A9, 0xE945,
        0xE8FD, 0xF0E2, 0xE90C, 0xE713, 0xE71C, 0xE712, 0xE7B3, 0xE72B, 0xE72A, 0xE74A, 0xE72C,
        0xE711, 0xE70D, 0xE76B, 0xE76C, 0xE70E, 0xE8E5, 0xE7B7, 0x10003, 0xE8A7, 0xE721, 0xE8BB,
        0xE8F4, 0xE8B0, 0xE8AB, 0x10001, 0x10002, 0x10004, 0xE777, 0xE8EC, 0xE894, 0x10005, 0xE756,
        0xE968, 0xE946, 0xE718, 0xE77A,
    ];

    #[test]
    fn geometry_is_bounded_and_falls_back() {
        for &g in GLYPHS {
            let lines = segments(g).unwrap();
            assert!(!lines.is_empty() && lines.len() <= 100, "{g:x}");
            assert!(
                lines.iter().flatten().all(|v| (1.0..=15.0).contains(v)),
                "{g:x}"
            );
        }
        for g in [0, 0xEA18, 0xE753, 0xEC61, 0xE73E, 0xECCA, 0xECCB] {
            assert!(segments(g).is_none(), "{g:x}");
        }
    }

    fn rendered(glyph: u32, side: i32) -> Vec<u8> {
        let mut image = vec![0; (side * side * 4) as usize];
        assert!(raster_menu(glyph, side, &mut image, 0x123456));
        image
    }

    #[test]
    fn important_distinct_roles_never_share_a_mask() {
        for side in [16, 20, 24, 32] {
            for pair in [
                (0xF0E2, 0xE90C),
                (0xE90C, 0xE7B3),
                (0xE7B3, 0xE8A7),
                (0xE8A7, 0x10003),
                (0xE713, 0xE71C),
                (0xE8C6, 0xE8C8),
                (0xE8B0, 0xE8AB),
                (0xE8EC, 0xE894),
                (0xE718, 0xE77A),
                (0xE756, 0xE968),
                (0xE8AC, 0x10005),
                (0xE8A9, 0xE8FD),
                (0xE711, 0xE8BB),
            ] {
                assert_ne!(
                    rendered(pair.0, side),
                    rendered(pair.1, side),
                    "{pair:x?} / {side}"
                );
            }
        }
        assert_eq!(menu_glyph(crate::CMD_COPY_PATH as usize, 0xE8C8), 0x10001);
        assert_eq!(menu_glyph(crate::CMD_COPY_SHA256 as usize, 0xE8C8), 0x10002);
        assert_eq!(
            menu_glyph(crate::CMD_RENAME_SEVERAL as usize, 0xE8AC),
            0x10005
        );
        assert_eq!(
            menu_glyph(crate::CMD_PASTE_SHORTCUT as usize, 0xE77F),
            0x10004
        );
        assert_eq!(menu_glyph(crate::list::OPEN_TAB, 0xE8A7), 0x10003);
        assert_eq!(menu_glyph(crate::panes::SIDE_TAB, 0xE8A7), 0x10003);
    }

    #[test]
    fn scratch_rows_match_the_menu_bitmap_and_do_not_touch_other_pixels() {
        let side = 24;
        let expected = rendered(0xE8AC, side);
        let stride = MAX_SIDE as usize * 4;
        let total = stride * MAX_SIDE as usize;
        for offset in [0, (MAX_SIDE - side) as usize * 4] {
            let mut scratch = vec![0xAB; total];
            assert!(raster_strided(
                0xE8AC,
                side,
                &mut scratch[offset..],
                stride,
                0x123456
            ));
            for y in 0..side as usize {
                let start = y * stride + offset;
                let width = side as usize * 4;
                assert_eq!(
                    &scratch[start..start + width],
                    &expected[y * width..(y + 1) * width]
                );
                assert!(scratch[y * stride..start].iter().all(|&v| v == 0xAB));
                assert!(scratch[start + width..(y + 1) * stride].iter().all(|&v| v == 0xAB));
            }
            assert!(scratch[side as usize * stride..].iter().all(|&v| v == 0xAB));
        }
    }

    #[test]
    fn mask_is_premultiplied_and_cache_is_bounded() {
        let mut masks = Masks::default();
        for side in [16, 20, 24, 32, 40, 64, 128] {
            for &g in GLYPHS {
                let image = rendered(g, side);
                let pixels = image.as_chunks::<4>().0;
                assert!(pixels.iter().any(|p| p[3] > 0 && p[3] < 255));
                assert!(pixels.iter().all(|p| p[..3].iter().all(|v| *v <= p[3])));
                assert_eq!(&image[..4], &[0; 4]);
                let _ = masks.get(g, side, segments(g).unwrap());
                assert!(masks.used <= MASK_BUDGET && masks.entries.len() <= MAX_MASKS);
            }
        }
        let img = rendered(0xF0E2, 16);
        assert_eq!(img, rendered(0xF0E2, 16));
    }
}

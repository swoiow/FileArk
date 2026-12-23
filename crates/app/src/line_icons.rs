//! Original, normalized outline geometry for FileArk's Mac-inspired command chrome.
//! File and folder icons, provider bitmaps and the native shell menu are not replaced.
//!
//! Icon semantics, one group per meaning; `segments` below is arranged in this order:
//! 1. command bar (功能区) — the main toolbar functions, in bar order;
//! 2. navigation — back/forward/up/refresh, open, new tab;
//! 3. file operations beyond the bar — context-menu verbs;
//! 4. system and information — terminal, properties;
//! 5. state and marks — pin/unpin.
//!
//! Glyphs with no line geometry stay on the Segoe font fallback by design: grid view
//! (0xF0E2, command bar and status bar), connect (0xE968), the elevated shield
//! (0xEA18), search (0xE721), chevron left/right and up (0xE76B/0xE76C/0xE70E),
//! tab close (0xE8BB), cloud marks (0xE753/0xEC61, views.rs) and the settings
//! check/radio marks (0xE73E/0xECCA/0xECCB, folder_options.rs). Shell bitmap icons
//! (files, folders, sidebar places, desktop) are a separate system: core/icons.rs,
//! row_icons.rs, desktop_icons.rs — not semantic glyphs, not grouped here.
use windows::Win32::Foundation::{COLORREF, POINT, RECT};
use windows::Win32::Graphics::Gdi::*;

// Each line occupies a 16-unit square (with optical 2-unit insets). The existing
// Segoe semantic glyph is the bridge, not an asset dependency. Unmapped glyphs fall back.
type Segment = [i32; 4];

fn segments(glyph: u32) -> Option<&'static [Segment]> {
    Some(match glyph {
        // Group 1 — command bar (功能区): the main toolbar functions, in bar order (commands.rs).
        0xE710 => &[[3, 8, 13, 8], [8, 3, 8, 13]], // new
        0xE8C6 => &[
            // cut
            [3, 3, 6, 3],
            [6, 3, 6, 6],
            [6, 6, 3, 6],
            [3, 6, 3, 3],
            [3, 10, 6, 10],
            [6, 10, 6, 13],
            [6, 13, 3, 13],
            [3, 13, 3, 10],
            [6, 6, 13, 13],
            [6, 10, 13, 3],
        ],
        0xE8C8 => &[
            // copy
            [5, 2, 13, 2],
            [13, 2, 13, 10],
            [13, 10, 11, 10],
            [5, 2, 5, 4],
            [3, 5, 10, 5],
            [10, 5, 10, 13],
            [10, 13, 3, 13],
            [3, 13, 3, 5],
        ],
        0xE77F => &[
            // paste
            [5, 3, 3, 3],
            [3, 3, 3, 14],
            [3, 14, 13, 14],
            [13, 14, 13, 3],
            [13, 3, 11, 3],
            [5, 2, 11, 2],
            [11, 2, 11, 5],
            [11, 5, 5, 5],
            [5, 5, 5, 2],
            [6, 8, 10, 8],
            [6, 11, 10, 11],
        ],
        0xE8AC | 0xE70F => &[
            // rename / edit address
            [3, 10, 11, 2],
            [11, 2, 14, 5],
            [14, 5, 6, 13],
            [6, 13, 2, 14],
            [2, 14, 3, 10],
            [9, 4, 12, 7],
        ],
        0xE72D => &[
            // share
            [8, 10, 8, 2],
            [8, 2, 5, 5],
            [8, 2, 11, 5],
            [5, 7, 3, 7],
            [3, 7, 3, 14],
            [3, 14, 13, 14],
            [13, 14, 13, 7],
            [13, 7, 11, 7],
        ],
        0xE74D => &[
            // delete
            [2, 4, 14, 4],
            [5, 2, 11, 2],
            [11, 2, 11, 4],
            [4, 4, 5, 14],
            [5, 14, 11, 14],
            [11, 14, 12, 4],
            [7, 6, 7, 12],
            [9, 6, 9, 12],
        ],
        0xE8CB => &[
            // sort
            [4, 3, 4, 13],
            [4, 13, 2, 10],
            [4, 13, 6, 10],
            [8, 4, 14, 4],
            [8, 7, 12, 7],
            [8, 10, 10, 10],
        ],
        0xE8A9 | 0xE8FD => &[
            // view menu / details
            [2, 3, 14, 3],
            [14, 3, 14, 13],
            [14, 13, 2, 13],
            [2, 13, 2, 3],
            [2, 6, 14, 6],
            [2, 9, 14, 9],
            [6, 3, 6, 13],
        ],
        0xE945 => &[
            // auto view
            [8, 2, 9, 6],
            [9, 6, 13, 8],
            [13, 8, 9, 9],
            [9, 9, 8, 14],
            [8, 14, 7, 9],
            [7, 9, 3, 8],
            [3, 8, 7, 6],
            [7, 6, 8, 2],
        ],
        0xE90C => &[
            // column browser: three equal columns, not Preview's side pane
            [2, 3, 14, 3],
            [14, 3, 14, 13],
            [14, 13, 2, 13],
            [2, 13, 2, 3],
            [6, 3, 6, 13],
            [10, 3, 10, 13],
        ],
        0xE713 | 0xE71C => &[
            // view settings / search options, column filter
            [3, 4, 13, 4],
            [6, 2, 6, 6],
            [3, 8, 13, 8],
            [10, 6, 10, 10],
            [3, 12, 13, 12],
            [6, 10, 6, 14],
        ],
        0xE712 => &[[3, 8, 4, 8], [7, 8, 8, 8], [11, 8, 12, 8]], // more
        0xE7B3 | 0xE8A7 => {
            // preview / open in new window or tab (shared pane geometry)
            &[[2, 3, 14, 3], [14, 3, 14, 13], [14, 13, 2, 13], [2, 13, 2, 3], [10, 3, 10, 13]]
        }
        // Group 2 — navigation: move through folders, tabs and loads (ui.rs nav bar, menus).
        0xE72B => &[[13, 8, 3, 8], [3, 8, 7, 4], [3, 8, 7, 12]], // back
        0xE72A => &[[3, 8, 13, 8], [13, 8, 9, 4], [13, 8, 9, 12]], // forward
        0xE74A => &[[8, 13, 8, 3], [8, 3, 4, 7], [8, 3, 12, 7]], // up
        0xE72C => &[
            // refresh
            [13, 7, 12, 4],
            [12, 4, 9, 2],
            [9, 2, 5, 3],
            [5, 3, 2, 6],
            [2, 6, 2, 10],
            [2, 10, 5, 13],
            [5, 13, 10, 13],
            [10, 13, 13, 10],
            [13, 2, 13, 7],
            [13, 7, 8, 7],
        ],
        0xE711 => &[[4, 4, 12, 12], [12, 4, 4, 12]], // stop load / close
        0xE70D => &[[3, 6, 8, 11], [8, 11, 13, 6]],  // chevron down (dropdown, unfold, sort desc)
        0xE8E5 => &[
            // open
            [2, 5, 6, 5],
            [6, 5, 7, 7],
            [7, 7, 14, 7],
            [14, 7, 12, 13],
            [12, 13, 2, 13],
            [2, 13, 2, 5],
            [3, 5, 3, 3],
            [3, 3, 8, 3],
            [8, 3, 10, 5],
            [10, 5, 13, 5],
        ],
        0xE7B7 => &[
            // open file location
            [2, 5, 6, 5],
            [6, 5, 8, 7],
            [8, 7, 14, 7],
            [14, 7, 14, 13],
            [14, 13, 2, 13],
            [2, 13, 2, 5],
            [8, 3, 13, 3],
            [13, 3, 13, 6],
            [13, 3, 10, 6],
        ],
        0x10003 => &[
            // open in new tab (menu_glyph)
            [2, 3, 14, 3],
            [14, 3, 14, 13],
            [14, 13, 2, 13],
            [2, 13, 2, 3],
            [2, 6, 14, 6],
            [8, 7, 8, 12],
            [5, 9, 11, 9],
        ],
        // Group 3 — file operations beyond the bar: context-menu verbs (context_menu/list_provider.rs).
        0xE8F4 => &[
            // new folder
            [2, 4, 6, 4],
            [6, 4, 8, 6],
            [8, 6, 14, 6],
            [14, 6, 14, 13],
            [14, 13, 2, 13],
            [2, 13, 2, 4],
            [6, 10, 10, 10],
            [8, 8, 8, 12],
        ],
        0xE8B0 | 0xE8AB => &[
            // copy / move to other pane
            [2, 3, 7, 3],
            [7, 3, 7, 13],
            [7, 13, 2, 13],
            [2, 13, 2, 3],
            [10, 3, 14, 3],
            [14, 3, 14, 13],
            [14, 13, 10, 13],
            [5, 8, 12, 8],
            [12, 8, 10, 6],
            [12, 8, 10, 10],
        ],
        0x10001 => &[
            // copy path (menu_glyph)
            [2, 5, 6, 5],
            [6, 5, 8, 7],
            [8, 7, 14, 7],
            [14, 7, 14, 13],
            [14, 13, 2, 13],
            [2, 13, 2, 5],
            [5, 10, 11, 10],
        ],
        0x10002 => &[[6, 2, 4, 14], [12, 2, 10, 14], [3, 6, 13, 6], [2, 10, 12, 10]], // copy SHA-256 (menu_glyph)
        0x10004 => &[
            // paste shortcut / link (menu_glyph)
            [3, 2, 9, 2],
            [9, 2, 13, 6],
            [13, 6, 13, 14],
            [13, 14, 3, 14],
            [3, 14, 3, 2],
            [9, 2, 9, 6],
            [9, 6, 13, 6],
            [5, 11, 10, 8],
            [10, 8, 7, 8],
            [10, 8, 10, 11],
        ],
        0xE777 => &[
            // restore all (recycle bin)
            [13, 7, 12, 4],
            [12, 4, 8, 2],
            [8, 2, 4, 4],
            [4, 4, 2, 8],
            [2, 8, 4, 12],
            [4, 12, 8, 14],
            [8, 14, 12, 12],
            [13, 2, 13, 7],
            [13, 7, 8, 7],
            [8, 5, 8, 9],
            [8, 9, 11, 9],
        ],
        0xE8EC | 0xE894 => &[
            // tags / remove tags
            [2, 3, 8, 3],
            [8, 3, 14, 9],
            [14, 9, 9, 14],
            [9, 14, 2, 7],
            [2, 7, 2, 3],
            [4, 5, 5, 5],
        ],
        // Group 4 — system and information.
        0xE756 => &[
            // terminal
            [2, 3, 14, 3],
            [14, 3, 14, 13],
            [14, 13, 2, 13],
            [2, 13, 2, 3],
            [4, 6, 7, 8],
            [7, 8, 4, 10],
            [9, 10, 12, 10],
        ],
        0xE946 => &[
            // properties
            [8, 2, 11, 3],
            [11, 3, 13, 5],
            [13, 5, 14, 8],
            [14, 8, 13, 11],
            [13, 11, 11, 13],
            [11, 13, 8, 14],
            [8, 14, 5, 13],
            [5, 13, 3, 11],
            [3, 11, 2, 8],
            [2, 8, 3, 5],
            [3, 5, 5, 3],
            [5, 3, 8, 2],
            [8, 7, 8, 11],
            [8, 5, 8, 6],
        ],
        // Group 5 — state and marks.
        0xE718 | 0xE77A => &[
            // pin / unpin (one geometry; direction is the label's)
            [5, 2, 11, 2],
            [11, 2, 10, 6],
            [10, 6, 13, 9],
            [13, 9, 3, 9],
            [3, 9, 6, 6],
            [6, 6, 5, 2],
            [8, 9, 8, 14],
        ],
        _ => return None,
    })
}

/// Disambiguate FileArk commands that previously shared the same copy glyph. IDs
/// are meaningful only alongside their expected original glyph (other providers reuse numbers).
pub(crate) fn menu_glyph(id: usize, glyph: u16) -> u32 {
    match (id, glyph) {
        (i, 0xE8C8) if i == crate::CMD_COPY_PATH as usize => 0x10001,
        (i, 0xE8C8) if i == crate::CMD_COPY_SHA256 as usize => 0x10002,
        (i, 0xE8A7) if i == crate::list::OPEN_TAB => 0x10003,
        (i, 0xE77F) if i == crate::CMD_PASTE_SHORTCUT as usize => 0x10004,
        _ => glyph as u32,
    }
}

/// Supersampled, round-cap line coverage for a short-lived premultiplied
/// BGRA menu bitmap. No font/DC/GDI pen, cache or temporary surface is needed.
pub(crate) fn raster_menu(glyph: u32, side: i32, pixels: &mut [u8], color: u32) -> bool {
    let Some(lines) = segments(glyph) else {
        return false;
    };
    if !(10..=64).contains(&side) || pixels.len() != (side * side * 4) as usize {
        return false;
    }
    let scale = 16.0 / side as f32;
    let (r, g, b) = (color & 255, color >> 8 & 255, color >> 16 & 255);
    // A 1.25-DIP optical stroke with consistent rounded endpoints.
    let radius = 0.625f32;
    let near = |px: f32, py: f32, line: &Segment| {
        let [a, b, c, d] = line.map(|v| v as f32);
        if px < a.min(c) - radius
            || px > a.max(c) + radius
            || py < b.min(d) - radius
            || py > b.max(d) + radius
        {
            return false;
        }
        let (dx, dy) = (c - a, d - b);
        let length2 = dx * dx + dy * dy;
        let t = if length2 > 0.0 {
            (((px - a) * dx + (py - b) * dy) / length2).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let (ex, ey) = (px - a - t * dx, py - b - t * dy);
        ex * ex + ey * ey <= radius * radius
    };
    for y in 0..side {
        for x in 0..side {
            let mut n = 0u32;
            for j in 0..4 {
                for i in 0..4 {
                    let px = (x as f32 + (i as f32 + 0.5) / 4.0) * scale;
                    let py = (y as f32 + (j as f32 + 0.5) / 4.0) * scale;
                    if lines.iter().any(|line| near(px, py, line)) {
                        n += 1;
                    }
                }
            }
            let a = (n * 255 + 8) / 16;
            let at = ((y * side + x) * 4) as usize;
            pixels[at..at + 4].copy_from_slice(&[
                (b * a / 255) as u8,
                (g * a / 255) as u8,
                (r * a / 255) as u8,
                a as u8,
            ]);
        }
    }
    true
}

/// Draws a bounded outline directly into the destination DC. No icon asset or GDI handle is
/// retained; the menu's existing short-lived DIB/alpha conversion also uses this geometry.
/// The caller keeps font/native fallbacks for small/extreme sizes, high contrast and unmapped icons.
pub(crate) unsafe fn draw(dc: HDC, glyph: u32, bounds: &RECT, px: i32, color: u32) -> bool {
    let Some(lines) = segments(glyph) else {
        return false;
    };
    let side = px.min(bounds.right - bounds.left).min(bounds.bottom - bounds.top);
    if !(10..=128).contains(&side) {
        return false;
    }
    let x = bounds.left + (bounds.right - bounds.left - side) / 2;
    let y = bounds.top + (bounds.bottom - bounds.top - side) / 2;
    let point = |a: i32, b: i32| POINT {
        x: x + (a * side + 8) / 16,
        y: y + (b * side + 8) / 16,
    };
    let pen = CreatePen(PS_SOLID, ((side + 8) / 16).max(1), COLORREF(color));
    if pen.is_invalid() {
        return false;
    }
    let old = SelectObject(dc, pen.into());
    if old.is_invalid() {
        let _ = DeleteObject(pen.into());
        return false;
    }
    for &[a, b, c, d] in lines {
        let pts = [point(a, b), point(c, d)];
        let _ = Polyline(dc, &pts);
    }
    let _ = SelectObject(dc, old);
    let _ = DeleteObject(pen.into());
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn geometry_is_bounded_and_falls_back() {
        for g in [
            0xE72B, 0xE72A, 0xE74A, 0xE70D, 0xE710, 0xE711, 0xE72C, 0xE8C8, 0xE8C6, 0xE77F, 0xE8AC,
            0xE74D, 0xE72D, 0xE8CB, 0xE8A9, 0xE8FD, 0xE7B3, 0xE8A7, 0xE90C, 0xE8E5, 0xE8F4, 0xE946,
            0xE756, 0xE712, 0xE713, 0xE71C, 0xE945,
        ] {
            let lines = segments(g).unwrap();
            assert!(!lines.is_empty() && lines.len() <= 16);
            assert!(lines.iter().flatten().all(|v| (2..=14).contains(v)));
        }
        assert!(segments(0).is_none());
        assert!(segments(0xEA18).is_none()); // elevated shield remains the Windows glyph
    }
    #[test]
    fn menu_raster_has_premultiplied_antialias_and_distinct_commands() {
        for side in [16, 20, 32] {
            let mut image = vec![0; (side * side * 4) as usize];
            assert!(raster_menu(0xE8AC, side, &mut image, 0x123456));
            assert!(image.as_chunks::<4>().0.iter().any(|p| p[3] > 0 && p[3] < 255));
            assert!(image.as_chunks::<4>().0.iter().all(|p| p[..3].iter().all(|v| *v <= p[3])));
            assert_eq!(&image[..4], &[0; 4]);
        }
        assert_eq!(menu_glyph(crate::CMD_COPY_PATH as usize, 0xE8C8), 0x10001);
        assert_eq!(menu_glyph(crate::CMD_COPY_SHA256 as usize, 0xE8C8), 0x10002);
        assert_eq!(
            menu_glyph(crate::CMD_PASTE_SHORTCUT as usize, 0xE77F),
            0x10004
        );
        let mut bitmaps = [vec![0; 16 * 16 * 4], vec![0; 16 * 16 * 4], vec![0; 16 * 16 * 4]];
        for (im, id) in bitmaps.iter_mut().zip([0xE8C8, 0x10001, 0x10002]) {
            assert!(raster_menu(id, 16, im, 0x00FFFFFF));
        }
        assert_ne!(bitmaps[0], bitmaps[1]);
        assert_ne!(bitmaps[1], bitmaps[2]);
        assert_ne!(bitmaps[0], bitmaps[2]);
    }
}

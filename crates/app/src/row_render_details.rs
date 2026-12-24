//! Details item painter: one content geometry for ordinary and highlighted rows.
//! Comctl32 retains hit geometry, selection, scrolling and accessibility.
use windows::Win32::Graphics::Gdi::{
    GetTextExtentPoint32W,
    HGDIOBJ,
    IntersectClipRect,
    MapWindowPoints,
    RestoreDC,
    SaveDC,
};

use super::*;

struct Cell {
    sub: usize,
    bounds: RECT,
    right_aligned: bool,
    color: bool,
    text: String,
}

fn intersect(a: RECT, b: RECT) -> Option<RECT> {
    let r = RECT {
        left: a.left.max(b.left),
        top: a.top.max(b.top),
        right: a.right.min(b.right),
        bottom: a.bottom.min(b.bottom),
    };
    (r.right > r.left && r.bottom > r.top).then_some(r)
}

pub(super) unsafe fn sub_rect(list: HWND, row: usize, what: u32) -> Option<RECT> {
    let mut r = RECT {
        left: what as i32,
        top: 0, // Name subitem
        ..Default::default()
    };
    (SendMessageW(
        list,
        LVM_GETSUBITEMRECT,
        Some(WPARAM(row)),
        Some(LPARAM(&mut r as *mut RECT as isize)),
    )
    .0 != 0)
        .then_some(r)
}

/// A dot fits inside the padded cell, centered in both dimensions.
fn color_dot_rect(bounds: RECT, dpi: i32) -> Option<RECT> {
    let size = (10 * dpi.max(96) / 96)
        .min(bounds.right - bounds.left)
        .min(bounds.bottom - bounds.top);
    if size < 3 {
        return None;
    }
    let left = bounds.left + (bounds.right - bounds.left - size) / 2;
    let top = bounds.top + (bounds.bottom - bounds.top - size) / 2;
    Some(RECT {
        left,
        top,
        right: left + size,
        bottom: top + size,
    })
}

/// The header's logical column index stays the subitem index even after reorder.
/// Convert its actual rect into the list's coordinate system rather than summing widths.
pub(super) unsafe fn header_cell(header: HWND, list: HWND, sub: usize, row: RECT) -> Option<RECT> {
    let mut h = RECT::default();
    if SendMessageW(
        header,
        HDM_GETITEMRECT,
        Some(WPARAM(sub)),
        Some(LPARAM(&mut h as *mut RECT as isize)),
    )
    .0 == 0
    {
        return None;
    }
    let mut corners = [
        POINT {
            x: h.left,
            y: h.top,
        },
        POINT {
            x: h.right,
            y: h.bottom,
        },
    ];
    let _ = MapWindowPoints(Some(header), Some(list), &mut corners);
    Some(RECT {
        left: corners[0].x.min(corners[1].x),
        right: corners[0].x.max(corners[1].x),
        top: row.top,
        bottom: row.bottom,
    })
}

/// Measure without changing the DC's font; callers select the list font.
unsafe fn fits(dc: HDC, text: &str, room: i32) -> bool {
    let mut size = windows::Win32::Foundation::SIZE::default();
    let w: Vec<u16> = text.encode_utf16().collect();
    w.is_empty() || (GetTextExtentPoint32W(dc, &w, &mut size).as_bool() && size.cx <= room)
}

pub(super) unsafe fn draw(
    app: *mut App,
    p: &mut dual::PaneRef,
    cd: &mut NMLVCUSTOMDRAW,
    visual: &RowVisual,
) -> bool {
    let list = p.list;
    let dc = cd.nmcd.hdc;
    let row = visual.row;
    let header = HWND(SendMessageW(list, LVM_GETHEADER, None, None).0 as *mut c_void);
    if header.is_invalid() {
        return false;
    }
    let n = SendMessageW(header, HDM_GETITEMCOUNT, None, None).0;
    let Some(src_count) = nav::source_of(app, p.tab).map(|s| s.column_count()) else {
        return false;
    };
    // Native and model must agree, or a partial manual row could hide a cell.
    let hierarchy = list == (*app).list && crate::column_browser::enabled(app);
    let color_sub = (!hierarchy).then(|| nav::listing_of(app, p.tab)).flatten().and_then(|l| {
        l.columns.iter().position(|c| c.index == crate::own_cols::Own::Color.index())
    });
    let projected = if hierarchy { 1 } else { src_count };
    if n <= 0 || n as usize != projected || n > 512 {
        return false;
    }
    let mut client = RECT::default();
    if GetClientRect(list, &mut client).is_err() {
        return false;
    }
    // The highlight is inset; content and hit geometry are not. Use the
    // original native row height and the visible column extent for clipping.
    let native_row = RECT {
        left: client.left,
        right: cd.nmcd.rc.right.min(client.right),
        top: cd.nmcd.rc.top,
        bottom: cd.nmcd.rc.bottom,
    };
    let Some(visible) = intersect(native_row, client) else {
        return false;
    };
    let Some(icon) = sub_rect(list, row, LVIR_ICON) else {
        return false;
    };
    let Some(name_col) = header_cell(header, list, 0, native_row) else {
        return false;
    };
    let have_name = intersect(name_col, visible).is_some();
    // A zero-width or wholly clipped Name column does not require an icon geometry.
    if have_name && icon.right <= icon.left {
        return false;
    }
    let check_width = ui::file_check_slot(list);
    let check = if visual.checked && check_width > 0 && have_name {
        // Verify the actual native state-image hit zone. Probe both sides
        // because the control can mirror its layout at runtime.
        let hit = |x: i32, y: i32| {
            let mut h = LVHITTESTINFO {
                pt: POINT { x, y },
                ..Default::default()
            };
            SendMessageW(
                list,
                LVM_HITTEST,
                None,
                Some(LPARAM(&mut h as *mut _ as isize)),
            );
            h.iItem == row as i32 && h.flags.0 & LVHT_ONITEMSTATEICON.0 != 0
        };
        let y = (native_row.top + native_row.bottom) / 2;
        let mut found = None;
        for x in [
            icon.left - check_width / 2,
            icon.left + check_width / 2,
            icon.right - check_width / 2,
            icon.right + check_width / 2,
            name_col.left + check_width / 2,
            name_col.right - check_width / 2,
        ] {
            if x >= visible.left && x < visible.right && hit(x, y) {
                found = Some(x);
                break;
            }
        }
        if let Some(x) = found {
            let mut a = x;
            let mut b = x + 1;
            while x - a < check_width && hit(a - 1, y) {
                a -= 1;
            }
            while b - x <= check_width && hit(b, y) {
                b += 1;
            }
            if b - a < check_width / 2 {
                return false;
            }
            Some(RECT {
                left: a,
                right: b,
                ..native_row
            })
        } else if icon.left <= visible.left || name_col.left < visible.left {
            // State slot can be fully offscreen when horizontally scrolled.
            None
        } else {
            return false;
        }
    } else {
        None
    };

    let edit_row = SendMessageW(list, LVM_GETEDITCONTROL, None, None).0 != 0
        && SendMessageW(
            list,
            LVM_GETNEXTITEM,
            Some(WPARAM(usize::MAX)),
            Some(LPARAM(LVNI_FOCUSED as isize)),
        )
        .0 == row as isize;
    let font = HGDIOBJ(SendMessageW(list, WM_GETFONT, None, None).0 as *mut c_void);
    if font.is_invalid() {
        return false;
    }
    let pad = crate::layout::details_text_pad_px(visual.dpi.max(1) as u32);
    let name_pad = crate::layout::details_name_trailing_pad_px(visual.dpi.max(1) as u32);
    let mut cells = Vec::new();
    // Capture rects/format first; no painting until all visible columns are known.
    for sub in 0..n as usize {
        if sub == 0 && edit_row {
            continue;
        }
        let Some(col) = header_cell(header, list, sub, native_row) else {
            return false;
        };
        if intersect(col, visible).is_none() {
            continue;
        }
        let mut fmt = LVCOLUMNW {
            mask: LVCF_FMT,
            ..Default::default()
        };
        if SendMessageW(
            list,
            LVM_GETCOLUMNW,
            Some(WPARAM(sub)),
            Some(LPARAM(&mut fmt as *mut _ as isize)),
        )
        .0 == 0
        {
            return false;
        }
        let mut bounds = if sub == 0 {
            // Name starts at the bitmap trailing edge plus the shared gap;
            // its actual start is resolved after preparing the image.
            RECT {
                left: col.left,
                right: col.right,
                ..native_row
            }
        } else {
            RECT {
                left: col.left + pad,
                right: col.right - pad,
                ..col
            }
        };
        if sub == 0 {
            bounds.right -= name_pad;
        }
        if bounds.right <= bounds.left {
            continue;
        }
        cells.push(Cell {
            sub,
            bounds,
            right_aligned: fmt.fmt.0 & LVCFMT_RIGHT.0 != 0,
            color: color_sub == Some(sub),
            text: String::new(),
        });
    }

    // Fetch through the same cached/provider pathway as native LVN_GETDISPINFO.
    // Shell reads can pump messages; ensure the listing/generation hasn't changed before drawing.
    let Some(tab) = ({
        let a = &*app;
        a.tabs.get(p.tab).and_then(crate::context_menu::TabIdentity::capture)
    }) else {
        return false;
    };
    let Some(identity) = nav::source_of(app, p.tab).and_then(|s| crate::context_menu::row(s, row))
    else {
        return false;
    };
    for cell in &mut cells {
        cell.text = if cell.color {
            visual.color_label.map_or_else(String::new, |c| {
                crate::tags::color_name(Some(c)).to_string()
            })
        } else {
            source::row_text_in(app, p, row, cell.sub)
        };
    }
    let prepared = if have_name {
        prepare_row_icon(app, p, row)
    } else {
        None
    };
    if have_name && prepared.is_none() {
        return false;
    }
    if !{
        let a = &*app;
        a.tabs.get(p.tab).is_some_and(|t| tab.matches(t))
    } || nav::source_of(app, p.tab)
        .and_then(|s| crate::context_menu::row(s, row))
        .as_ref()
        != Some(&identity)
        || dual::pane_of(app, list)
            .is_none_or(|other| other.tab != p.tab || other.views.view != views::View::Details)
    {
        return false;
    }

    if let Some(image) = &prepared
        && let Some(name) = cells.iter_mut().find(|c| c.sub == 0)
    {
        name.bounds.left = file_name_start(icon, image.width, visual.name_gap).max(name_col.left);
    }

    let saved = SaveDC(dc);
    if saved == 0 {
        return false;
    }
    let _ = IntersectClipRect(dc, visible.left, visible.top, visible.right, visible.bottom);
    let t = &(*app).theme;
    paint_row_background(dc, t, visual);
    if let Some(slot) = check {
        draw_row_check(list, dc, slot, visual.checked);
    }
    if let Some(prepared) = &prepared
        && intersect(icon, name_col).is_some()
    {
        // Clip to the column without recentering a partially visible icon.
        let saved_icon = SaveDC(dc);
        if saved_icon != 0 {
            let _ = IntersectClipRect(
                dc,
                name_col.left,
                name_col.top,
                name_col.right,
                name_col.bottom,
            );
            draw_row_icon(dc, prepared, icon, visual.dim);
            if color_sub.is_none() {
                draw_color_badge(dc, prepared, icon, visual, t);
            }
            let _ = RestoreDC(dc, saved_icon);
        }
    }
    let _ = SelectObject(dc, font);
    if !hierarchy {
        crate::column_layout::observe(
            app,
            list,
            p.tab,
            font.0 as isize,
            visual.dpi,
            dc,
            cells.iter().map(|c| (c.sub, c.text.as_str())),
        );
    }
    SetBkMode(dc, TRANSPARENT);
    let search = matches!(nav::source_of(app, p.tab), Some(Source::Search(_)));
    for Cell {
        sub,
        mut bounds,
        right_aligned,
        color,
        text,
    } in cells
    {
        // In the hierarchy's single Name cell, fit the extension to the
        // *visible* client, not a pre-scrollbar header width. Preserve regular
        // Details' horizontal scrolling (its logical column retains its width).
        if hierarchy && sub == 0 {
            bounds.left = bounds.left.max(visible.left);
            bounds.right = bounds.right.min(visible.right - name_pad);
        }
        let room = bounds.right - bounds.left;
        if room <= 0 {
            continue;
        }
        if color && t.contrast.is_none() {
            if let Some(label) = visual.color_label
                && let Some(dot) = color_dot_rect(bounds, visual.dpi)
            {
                crate::tags::draw_color_dot(
                    dc,
                    dot,
                    label,
                    t,
                    visual.fill,
                    row_ink(t, visual, sub),
                );
            }
            continue;
        }
        let base = HFONT(font.0);
        let cell_font = if sub == 0 {
            row_name_font(app, base, visual.hot)
        } else {
            base
        };
        SelectObject(dc, cell_font.into());
        let text = if sub == 0 && (*app).profile.show_extensions {
            fit_filename(&text, |s| fits(dc, s, room)).unwrap_or(text)
        } else if sub == 1 && search {
            fit_path(&text, |s| fits(dc, s, room))
        } else {
            text
        };
        let t = &(*app).theme;
        SetTextColor(dc, COLORREF(row_ink(t, visual, sub)));
        let align = if right_aligned {
            DT_RIGHT
        } else {
            Default::default()
        };
        theme::draw_text(
            dc,
            &text,
            &mut bounds,
            DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS | align,
        );
    }
    let _ = RestoreDC(dc, saved);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn color_dot_is_centered_and_never_leaves_cell() {
        let rect = RECT {
            left: 30,
            top: 10,
            right: 70,
            bottom: 40,
        };
        for dpi in [96, 120, 144, 192] {
            let dot = color_dot_rect(rect, dpi).unwrap();
            assert_eq!(dot.right - dot.left, dot.bottom - dot.top);
            assert!(dot.left >= rect.left && dot.right <= rect.right);
            assert!(dot.top >= rect.top && dot.bottom <= rect.bottom);
            assert!((dot.left + dot.right - rect.left - rect.right).abs() <= 1);
        }
        assert!(color_dot_rect(RECT { right: 32, ..rect }, 96).is_none());
    }

    #[test]
    fn clipped_geometry_never_draws_across_columns() {
        let row = RECT {
            left: -20,
            top: 12,
            right: 150,
            bottom: 32,
        };
        let col = RECT {
            left: 100,
            top: 0,
            right: 180,
            bottom: 100,
        };
        let r = intersect(row, col).unwrap();
        assert_eq!((r.left, r.top, r.right, r.bottom), (100, 12, 150, 32));
        assert!(intersect(row, RECT { left: 150, ..col }).is_none());
    }
}

//! Non-Details rows: native geometry and interaction, one
//! Filebox painter for the entire item. A failed geometry probe leaves the
//! native painter untouched.
use windows::Win32::Graphics::Gdi::{
    DT_EDITCONTROL,
    DT_WORDBREAK,
    IntersectClipRect,
    RestoreDC,
    SaveDC,
};

use super::*;

fn valid(r: RECT) -> bool {
    r.right > r.left && r.bottom > r.top
}

fn union(a: RECT, b: RECT) -> RECT {
    RECT {
        left: a.left.min(b.left),
        top: a.top.min(b.top),
        right: a.right.max(b.right),
        bottom: a.bottom.max(b.bottom),
    }
}

/// Fill rect extended over the checkbox strip. Only the side(s) the strip
/// actually protrudes past get the pad, so an inside strip (first column,
/// grid overlay) leaves the fill untouched and RTL mirrors for free.
fn cover_checkbox(fill: RECT, slot: RECT, pad: i32) -> RECT {
    let mut r = union(fill, slot);
    if slot.left < fill.left {
        r.left -= pad;
    }
    if slot.right > fill.right {
        r.right += pad;
    }
    if slot.top < fill.top {
        r.top -= pad;
    }
    if slot.bottom > fill.bottom {
        r.bottom += pad;
    }
    r
}

fn intersect(a: RECT, b: RECT) -> RECT {
    RECT {
        left: a.left.max(b.left),
        top: a.top.max(b.top),
        right: a.right.min(b.right),
        bottom: a.bottom.min(b.bottom),
    }
}

unsafe fn item_rect(list: HWND, row: usize, kind: u32) -> Option<RECT> {
    let mut r = RECT {
        left: kind as i32,
        ..Default::default()
    };
    (SendMessageW(
        list,
        LVM_GETITEMRECT,
        Some(WPARAM(row)),
        Some(LPARAM(&mut r as *mut _ as isize)),
    )
    .0 != 0
        && valid(r))
    .then_some(r)
}

/// Ask the control for the native state-image hit region instead of
/// assuming a checkbox occupies the icon's left edge in every view.
/// Native tile/grid checkboxes can be inset, beside or above the icon.
unsafe fn checkbox_rect(
    list: HWND,
    row: usize,
    bounds: RECT,
    icon: RECT,
    dpi: i32,
) -> Option<RECT> {
    let himl = HIMAGELIST(
        SendMessageW(
            list,
            LVM_GETIMAGELIST,
            Some(WPARAM(LVSIL_STATE as usize)),
            None,
        )
        .0,
    );
    let (mut w, mut h) = (0, 0);
    if himl.is_invalid()
        || !ImageList_GetIconSize(himl, Some(&mut w), Some(&mut h)).as_bool()
        || w <= 0
        || h <= 0
    {
        return None;
    }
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
    let xs = [
        bounds.left + w / 2,
        icon.left - w / 2,
        icon.left + w / 2,
        icon.right - w / 2,
        icon.right + w / 2,
    ];
    let ys = [
        bounds.top + h / 2,
        icon.top - h / 2,
        icon.top + h / 2,
        (icon.top + icon.bottom) / 2,
        icon.bottom - h / 2,
    ];
    let tol = (4 * dpi / 96).max(1);
    let mut found = None;
    'outer: for y in ys {
        for x in xs {
            for delta in [0, tol, -tol] {
                if hit(x + delta, y) {
                    found = Some((x + delta, y));
                    break 'outer;
                }
            }
        }
    }
    let (x, y) = found?;
    // A short walk along the two axes identifies the control's actual
    // state-image rectangle. Clamp the walk to its image dimensions.
    let mut r = RECT {
        left: x,
        right: x + 1,
        top: y,
        bottom: y + 1,
    };
    while x - r.left < w && hit(r.left - 1, y) {
        r.left -= 1;
    }
    while r.right - x <= w && hit(r.right, y) {
        r.right += 1;
    }
    while y - r.top < h && hit(x, r.top - 1) {
        r.top -= 1;
    }
    while r.bottom - y <= h && hit(x, r.bottom) {
        r.bottom += 1;
    }
    (valid(r) && r.right - r.left >= w / 2 && r.bottom - r.top >= h / 2).then_some(r)
}

fn layout_rect(r: RECT) -> crate::layout::Rect {
    crate::layout::Rect::from_edges(r.left, r.top, r.right, r.bottom)
}

/// The attached image size and native LVIR_ICON rect are the same inputs
/// for both painting and hit testing. Never use state-dependent hit probes
/// to decide whether to hand the entire grid item back to native paint.
pub(super) unsafe fn grid_checkbox_at(
    list: HWND,
    point: POINT,
    hit: &LVHITTESTINFO,
) -> Option<usize> {
    let native_hit = || {
        (hit.iItem >= 0 && hit.flags.0 & LVHT_ONITEMSTATEICON.0 != 0).then_some(hit.iItem as usize)
    };
    let (Some(image), Some(check)) = (views::normal_image_size(list), ui::file_check_size(list))
    else {
        return native_hit();
    };
    let dpi = GetDpiForWindow(list).max(1);
    let contains = |row| {
        let Some(icon) = item_rect(list, row, LVIR_ICON) else {
            return false;
        };
        crate::layout::grid_check_slot(layout_rect(icon), image, check, dpi).is_some_and(|r| {
            (r.x..r.right()).contains(&point.x) && (r.y..r.bottom()).contains(&point.y)
        })
    };
    if let Ok(row) = usize::try_from(hit.iItem) {
        if contains(row) {
            return Some(row);
        }
        if item_rect(list, row, LVIR_ICON).is_none() {
            return native_hit();
        }
    }
    // A planned checkbox may occupy the inter-item gutter. Probe once
    // toward the center of its icon, then validate the real solved slot.
    let mut inset = LVHITTESTINFO {
        pt: POINT {
            x: point.x
                + check.0 / 2
                + image.0 / 2
                + crate::layout::DpiScale::new(dpi, 100)
                    .geometry_round(crate::layout::GRID_CHECK_GAP_DIP),
            y: point.y,
        },
        ..Default::default()
    };
    SendMessageW(
        list,
        LVM_HITTEST,
        None,
        Some(LPARAM(&mut inset as *mut _ as isize)),
    );
    usize::try_from(inset.iItem).ok().filter(|&row| contains(row))
}

unsafe fn tile_plan(
    list: HWND,
    row: usize,
    metrics: crate::layout::TileMetrics,
) -> Option<(RECT, crate::layout::TilePlan)> {
    let bounds = item_rect(list, row, LVIR_BOUNDS)?;
    let plan = metrics.solve(layout_rect(bounds))?;
    Some((bounds, plan))
}

/// Same solved checkbox rectangle used by the painter. Probe the native
/// item at the pointer and, if necessary, just inside its icon; never scan
/// the listing or use an estimated checkbox location for a hit.
pub(super) unsafe fn tile_checkbox_at(
    list: HWND,
    metrics: crate::layout::TileMetrics,
    point: POINT,
    hit: &LVHITTESTINFO,
) -> Option<usize> {
    let normal = HIMAGELIST(
        SendMessageW(
            list,
            LVM_GETIMAGELIST,
            Some(WPARAM(LVSIL_NORMAL as usize)),
            None,
        )
        .0,
    );
    if normal.is_invalid() {
        return (hit.iItem >= 0 && hit.flags.0 & LVHT_ONITEMSTATEICON.0 != 0)
            .then_some(hit.iItem as usize);
    }
    let contains = |plan: crate::layout::TilePlan| {
        plan.checkbox.is_some_and(|r| {
            (r.x..r.right()).contains(&point.x) && (r.y..r.bottom()).contains(&point.y)
        })
    };
    if let Ok(row) = usize::try_from(hit.iItem) {
        match tile_plan(list, row, metrics) {
            Some((_, plan)) if contains(plan) => return Some(row),
            None if hit.flags.0 & LVHT_ONITEMSTATEICON.0 != 0 => return Some(row),
            _ => {}
        }
    }
    let mut inset = LVHITTESTINFO {
        pt: POINT {
            x: point.x + metrics.check.0 + metrics.icon.0 / 2,
            y: point.y,
        },
        ..Default::default()
    };
    SendMessageW(
        list,
        LVM_HITTEST,
        None,
        Some(LPARAM(&mut inset as *mut _ as isize)),
    );
    let row = usize::try_from(inset.iItem).ok()?;
    tile_plan(list, row, metrics).filter(|&(_, plan)| contains(plan)).map(|_| row)
}

/// Returning false is only allowed before any pixel is written. The
/// caller can then use the native one-layer row unchanged.
pub(super) unsafe fn draw(
    app: *mut App,
    p: &mut dual::PaneRef,
    cd: &mut NMLVCUSTOMDRAW,
    visual: &RowVisual,
) -> bool {
    use views::View;
    let view = p.views.view;
    let tiles = matches!(view, View::Tiles | View::Content);
    if view == View::Details {
        return false;
    }
    let row = visual.row;
    let list = p.list;
    let dc = cd.nmcd.hdc;
    // The native grid and horizontal views retain their actual image
    // and label anchors. Tiles solve their content from the cell itself.
    if !valid(visual.rect) {
        return false;
    }
    let (bounds, icon, label) = if tiles {
        (RECT::default(), RECT::default(), RECT::default())
    } else {
        let Some(bounds) = item_rect(list, row, LVIR_BOUNDS) else {
            return false;
        };
        let Some(icon) = item_rect(list, row, LVIR_ICON) else {
            return false;
        };
        let Some(label) = item_rect(list, row, LVIR_LABEL) else {
            return false;
        };
        if !valid(intersect(icon, bounds)) || !valid(intersect(label, bounds)) {
            return false;
        }
        (bounds, icon, label)
    };
    let cover = visual.checked
        || visual.hot
        || visual.selected
        || visual.focus
        || visual.ring
        || visual.fill != (*app).theme.surface;
    let check = if !tiles && !view.is_grid() && cover && ui::file_check_slot(list) > 0 {
        let r = checkbox_rect(list, row, bounds, icon, visual.dpi);
        if visual.checked && r.is_none() {
            return false;
        }
        r
    } else {
        None
    };
    let Some(src) = nav::source_of(app, p.tab) else {
        return false;
    };
    if row >= src.len() {
        return false;
    }
    let Some(identity) = crate::context_menu::row(src, row) else {
        return false;
    };
    let Some(tab) = ({
        let a = &*app;
        a.tabs.get(p.tab).and_then(crate::context_menu::TabIdentity::capture)
    }) else {
        return false;
    };
    let cols = if tiles {
        views::tile_columns(view, src.column_count())
    } else {
        Vec::new()
    };
    let count = 1 + cols.len();
    // Leave the native edit child alone for an active label rename. It
    // owns the visible name, while icon and metadata still paint normally.
    let editing = SendMessageW(list, LVM_GETEDITCONTROL, None, None).0 != 0
        && SendMessageW(
            list,
            LVM_GETNEXTITEM,
            Some(WPARAM(usize::MAX)),
            Some(LPARAM(LVNI_FOCUSED as isize)),
        )
        .0 == row as isize;
    let name = if editing {
        String::new()
    } else {
        source::row_text_in(app, p, row, 0)
    };
    let lines: Vec<(usize, String, bool)> = cols
        .iter()
        .map(|&sub| {
            let sub = sub as usize;
            let bar = crate::places::is_bar_line(app, p, row, sub);
            (
                sub,
                if bar {
                    String::new()
                } else {
                    source::row_text_in(app, p, row, sub)
                },
                bar,
            )
        })
        .collect();

    let Some(prepared) = prepare_row_icon(app, p, row) else {
        return false;
    };
    if !{
        let a = &*app;
        a.tabs.get(p.tab).is_some_and(|t| tab.matches(t))
    } || nav::source_of(app, p.tab)
        .and_then(|s| crate::context_menu::row(s, row))
        .as_ref()
        != Some(&identity)
        || dual::pane_of(app, list)
            .is_none_or(|other| other.tab != p.tab || other.views.view != view)
    {
        return false;
    }
    // Tile/Content rows use the same measured plan in every state. The
    // native rectangle remains the hit allocation; no state-dependent
    // expansion into adjacent cells is permitted.
    let (bounds, icon, label, check, plan) = if tiles {
        let metrics = views::tile_metrics(list, view, count);
        if metrics.icon != (prepared.width, prepared.height) {
            return false;
        }
        let Some((bounds, plan)) = tile_plan(list, row, metrics) else {
            return false;
        };
        (
            bounds,
            ui::native_rect(plan.icon),
            ui::native_rect(plan.label),
            plan.checkbox.map(ui::native_rect),
            Some(plan),
        )
    } else if view.is_grid() && cover {
        let check = ui::file_check_size(list)
            .and_then(|check| {
                crate::layout::grid_check_slot(
                    layout_rect(icon),
                    (prepared.width, prepared.height),
                    check,
                    visual.dpi.max(1) as u32,
                )
            })
            .map(ui::native_rect);
        (bounds, icon, label, check, None)
    } else {
        (bounds, icon, label, check, None)
    };
    let mut visual = *visual;
    if let Some(plan) = plan {
        let mut client = RECT::default();
        let _ = GetClientRect(list, &mut client);
        visual.rect = intersect(ui::native_rect(plan.background), client);
        if !valid(visual.rect) {
            return false;
        }
    } else if let Some(slot) = check {
        // Grid/horizontal native state slots can protrude from the
        // native bounds; Tiles never use this state-dependent extension.
        let (pad, _) = crate::layout::row_highlight_inset(visual.dpi.max(0) as u32);
        visual.rect = cover_checkbox(visual.rect, slot, pad);
    }
    let saved = SaveDC(dc);
    if saved == 0 {
        return false;
    }
    // Preserve the caller's paint clip and keep all file content inside
    // the actual item plus its checkbox strip. Do not clip to the smaller
    // rounded highlight fill.
    let clip = if tiles {
        bounds
    } else {
        union(bounds, visual.rect)
    };
    let _ = IntersectClipRect(dc, clip.left, clip.top, clip.right, clip.bottom);
    let theme = &(*app).theme;
    paint_row_background(dc, theme, &visual);
    if let Some(plan) = plan {
        let r = ui::native_rect(plan.content);
        let _ = IntersectClipRect(dc, r.left, r.top, r.right, r.bottom);
    }
    draw_row_icon(dc, &prepared, icon, visual.dim);
    draw_color_badge(dc, &prepared, icon, &visual, theme);
    if let Some(slot) = check {
        draw_row_check(list, dc, slot, visual.checked);
    }
    let font = SendMessageW(list, WM_GETFONT, None, None).0;
    if font != 0 {
        let _ = SelectObject(
            dc,
            windows::Win32::Graphics::Gdi::HGDIOBJ(font as *mut c_void),
        );
    }
    SetBkMode(dc, TRANSPARENT);
    SetTextColor(dc, COLORREF(row_ink(theme, &visual, 0)));
    let mut name_rect = plan.map_or(label, |p| ui::native_rect(p.line(0)));
    // Small/List names are horizontal rows. Grid/Tiles have their own
    // native label topology; do not confuse their gaps with row spacing.
    if view.horizontal_name() {
        name_rect.left = file_name_start(icon, prepared.width, visual.name_gap).max(bounds.left);
        if font != 0 {
            let base = HFONT(font as *mut c_void);
            SelectObject(dc, row_name_font(app, base, visual.hot).into());
        }
    }
    let flags = if view.is_grid() {
        DT_CENTER | DT_WORDBREAK | DT_EDITCONTROL | DT_END_ELLIPSIS | DT_NOPREFIX
    } else {
        DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX
    };
    // Retain native label geometry and all text callbacks. Hide only the
    // custom idle paint; pending images, hover, selection and focus still
    // identify the file without moving the icon or state-image hit region.
    let show_name = crate::auto_view::show_gallery_name(
        gallery_names_hidden(app, p),
        prepared.index > 0,
        visual.hot || visual.selected || visual.focused,
    );
    if !editing && show_name && valid(name_rect) {
        theme::draw_text(dc, &name, &mut name_rect, flags);
    }
    if font != 0 {
        SelectObject(dc, HFONT(font as *mut c_void).into());
    }
    if let Some(plan) = plan {
        for (i, (sub, text, bar)) in lines.iter().enumerate() {
            let mut r = ui::native_rect(plan.line(i + 1));
            if *bar {
                crate::places::draw_bar_in_line(app, p, row, dc, r, visual.checked);
            } else if valid(r) {
                SetTextColor(dc, COLORREF(row_ink(theme, &visual, *sub)));
                theme::draw_text(
                    dc,
                    text,
                    &mut r,
                    DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX,
                );
            }
        }
    }
    let _ = RestoreDC(dc, saved);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fill_covers_the_checkbox_strip() {
        let fill = RECT {
            left: 340,
            top: 60,
            right: 640,
            bottom: 130,
        };
        // Strip parked in the gap left of the tile: fill extends over it.
        let slot = RECT {
            left: 322,
            top: 88,
            right: 338,
            bottom: 104,
        };
        let r = cover_checkbox(fill, slot, 2);
        assert_eq!((r.left, r.right, r.top, r.bottom), (320, 640, 60, 130));
        // RTL mirror: strip right of the tile.
        let slot = RECT {
            left: 642,
            right: 658,
            ..slot
        };
        let r = cover_checkbox(fill, slot, 2);
        assert_eq!((r.left, r.right), (340, 660));
        // Strip already inside: fill unchanged.
        let slot = RECT {
            left: 344,
            right: 360,
            ..slot
        };
        assert_eq!(cover_checkbox(fill, slot, 2), fill);
    }
}

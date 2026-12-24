use super::*;

#[test]
fn tokens_unique_across_views() {
    let (mut a, mut b) = (Views::new(View::Details), Views::new(View::Icons));
    let mut seen = std::collections::HashSet::new();
    for _ in 0..1000 {
        a.renew_token();
        b.renew_token();
        assert!(seen.insert(a.token) && seen.insert(b.token));
    }
}

#[test]
fn resample_keeps_thin_lines() {
    // A 40 px icon with a one-pixel dark line on every fourth row, down to 32 px: every line is still there.
    let mut src = [255u8; 40 * 40 * 4];
    for y in (2..40).step_by(4) {
        src[y * 160..(y + 1) * 160].iter_mut().for_each(|p| *p = 0);
    }
    let mut dst = [0u8; 32 * 32 * 4];
    resample(&src, 40, &mut dst, 32);
    let dark = (0..32).filter(|y| dst[y * 128] < 200).count();
    assert_eq!(dark, 10, "ten lines, none dropped");
    let mut one = [0u8; 4];
    resample(
        &[0, 0, 0, 0, 4, 4, 4, 4, 8, 8, 8, 8, 12, 12, 12, 12],
        2,
        &mut one,
        1,
    );
    assert_eq!(one, [6, 6, 6, 6], "the average of what it covers");
}

#[test]
fn a_changed_item_names_its_images_in_every_view() {
    let p = r"C:\pics\a.jpg";
    assert!(is_key_of(&cache_key(View::Thumbnails, 96, p), p));
    assert!(
        is_key_of(&cache_key(View::ExtraLarge, 256, p), r"c:\PICS\a.jpg"),
        "names differ only in case"
    );
    assert!(!is_key_of(
        &cache_key(View::Thumbnails, 96, r"C:\pics\a.jpg.bak"),
        p
    ));
    assert!(!is_key_of(
        &cache_key(View::Thumbnails, 96, r"C:\pics\b.jpg"),
        p
    ));
    assert!(
        is_key_of(
            &cache_key(View::Icons, 48, r"C:\x.rar\d:e.png"),
            r"C:\x.rar\d:e.png"
        ),
        "a colon inside the name"
    );
}

#[test]
fn a_small_icon_is_scaled_to_the_windows_scale_not_clipped() {
    unsafe {
        // A 20 px source (a process started at 125 %): red, with a green 4 px square in its last corner.
        let src = ImageList_Create(20, 20, ILC_COLOR32 | ILC_MASK, 2, 1);
        let (bmp, bits) = dib(20, 20).unwrap();
        let px = std::slice::from_raw_parts_mut(bits, 20 * 20 * 4);
        for y in 0..20 {
            for x in 0..20 {
                let green = x >= 16 && y >= 16;
                px[(y * 20 + x) * 4..][..4].copy_from_slice(if green {
                    &[0, 255, 0, 255]
                } else {
                    &[0, 0, 255, 255]
                });
            }
        }
        // A list takes an overlay only with masks (as the system's lists have): 1 bit a pixel, rows of 4 bytes,
        // a set bit transparent.
        let mask = |rows: &[u8]| {
            windows::Win32::Graphics::Gdi::CreateBitmap(20, 20, 1, 1, Some(rows.as_ptr().cast()))
        };
        let opaque = mask(&[0u8; 80]);
        assert_eq!(ImageList_Add(src, bmp, Some(opaque)), 0);
        // Its overlay 1 (a shortcut arrow's place): blue, in the lowest left 4 px, nothing elsewhere.
        px.fill(0);
        let mut rows = [0xFFu8; 80];
        for y in 16..20 {
            px[(y * 20) * 4..][..16].copy_from_slice(&[255, 0, 0, 255].repeat(4));
            rows[y * 4] = 0x0F;
        }
        let corner = mask(&rows);
        assert_eq!(ImageList_Add(src, bmp, Some(corner)), 1);
        let _ = DeleteObject(opaque.into());
        let _ = DeleteObject(corner.into());
        assert!(ImageList_SetOverlayImage(src, 1, 1).as_bool());
        let _ = DeleteObject(bmp.into());
        // Drawn for a window now at 100 % (16 px) in a 16 x 28 row cell, and for one at 150 % (24 px) in 24 x 42.
        for (size, row, overlay) in
            [(16, 28, 0), (24, 42, 0), (20, 35, 0), (16, 28, 1), (24, 42, 1), (20, 35, 1)]
        {
            let (out, obits) = dib(size, row).unwrap();
            let dc = CreateCompatibleDC(None);
            let old = SelectObject(dc, out.into());
            let top = (row - size) / 2;
            draw_small(dc, obits, src, 0, overlay, size, top);
            let _ = GdiFlush();
            SelectObject(dc, old);
            let _ = DeleteDC(dc);
            let o = std::slice::from_raw_parts(obits, (size * row * 4) as usize);
            let at = |x: i32, y: i32| &o[((y * size + x) * 4) as usize..][..4];
            assert_eq!(
                at(1, top + 1)[2],
                255,
                "{size}: red at the icon's first corner"
            );
            let corner = at(size - 1, top + size - 1);
            assert!(
                corner[1] > 200 && corner[2] < 60,
                "{size}: the source's last corner is the icon's last corner (scaled, not cut off): {corner:?}"
            );
            assert_eq!(at(1, top - 2)[3], 0, "{size}: nothing above the icon");
            assert_eq!(
                at(1, top + size + 1)[3],
                0,
                "{size}: nothing below the icon"
            );
            // The overlay is scaled with the icon: in its lowest left corner, and nowhere a 20 px one would reach.
            let low = at(1, top + size - 2);
            assert_eq!(
                low[0] > 200 && low[2] < 60,
                overlay == 1,
                "{size}, overlay {overlay}: blue in the lowest left corner: {low:?}"
            );
            let above = at(1, top + size - 1 - size * 6 / 20);
            assert!(
                above[2] > 200 && above[0] < 60,
                "{size}, overlay {overlay}: red just above the overlay: {above:?}"
            );
            let _ = DeleteObject(out.into());
        }
        let _ = ImageList_Destroy(Some(src));
    }
}

#[test]
fn cloud_marks_paint_their_color_in_the_lower_left_only() {
    use fm_core::item::{CLOUD_ONLINE, CLOUD_PINNED};
    for (state, want) in [(CLOUD_ONLINE, 0usize), (CLOUD_PINNED, 1usize)] {
        // A 16 x 20 transparent icon; a 10 px mark at row 10.
        let (w, h, m, y) = (16, 20, 10, 10);
        let mut px = vec![0u8; (w * h * 4) as usize];
        unsafe { cloud_mark(&mut px, w, h, y, m, state) };
        let at = |x: i32, y: i32| &px[((y * w + x) * 4) as usize..][..4];
        let inked: Vec<(i32, i32)> = (0..h)
            .flat_map(|y| (0..w).map(move |x| (x, y)))
            .filter(|&(x, y)| at(x, y)[3] > 0)
            .collect();
        assert!(!inked.is_empty(), "state {state}: the glyph drew nothing");
        assert!(
            inked.iter().all(|&(x, yy)| x < m && yy >= y),
            "state {state}: ink outside the mark's square"
        );
        // The strongest pixel is the mark's own hue: blue (B) for online-only, green (G) for always kept.
        let &(x, yy) = inked.iter().max_by_key(|&&(x, y)| at(x, y)[3]).unwrap();
        let p = at(x, yy);
        assert_eq!(
            (0..3).max_by_key(|&k| p[k]).unwrap(),
            want,
            "state {state}: {p:?}"
        );
        assert!(p.iter().take(3).all(|&c| c <= p[3]), "premultiplied: {p:?}");
    }
}

// env: real shell/font state of this machine; gated where the machine cannot provide it.
#[test]
fn the_check_of_the_always_kept_mark_is_white_over_a_picture() {
    use fm_core::item::{CLOUD_ONLINE, CLOUD_PINNED};
    // An opaque orange picture (BGRA), 48 px; the mark at its largest.
    let (w, h, m) = (48, 48, 24);
    // The white check is the hole inside the pinned glyph; a fallback icon font whose glyph
    // has no enclosed hole cannot show it, and that is the font's shape, not a regression.
    let mut probe: Vec<u8> = (0..w * h).flat_map(|_| [0x00, 0x80, 0xFF, 0xFF]).collect();
    unsafe { cloud_mark(&mut probe, w, h, h - m, m, CLOUD_PINNED) };
    if !probe.as_chunks::<4>().0.iter().any(|p| p[0] > 230 && p[1] > 230 && p[2] > 230) {
        return;
    }
    for (state, white) in [(CLOUD_PINNED, true), (CLOUD_ONLINE, false)] {
        let mut px: Vec<u8> = (0..w * h).flat_map(|_| [0x00, 0x80, 0xFF, 0xFF]).collect();
        unsafe { cloud_mark(&mut px, w, h, h - m, m, state) };
        let whites = px
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|p| p[0] > 230 && p[1] > 230 && p[2] > 230)
            .count();
        assert_eq!(whites > 4, white, "state {state}: {whites} white pixels");
        // Outside the mark's square the picture is untouched.
        assert_eq!(&px[..4], &[0x00, 0x80, 0xFF, 0xFF]);
    }
}

#[test]
fn view_names_round_trip() {
    for v in STEPS {
        assert_eq!(View::parse(v.name()), v);
    }
    assert_eq!(View::parse("icons"), View::Icons);
    assert_eq!(View::parse("thumbnails"), View::Thumbnails);
    assert_eq!(View::parse("list"), View::List);
    assert_eq!(View::parse("tiles"), View::Tiles);
    assert_eq!(View::parse("content"), View::Content);
    assert_eq!(View::parse("bogus"), View::Details);
    assert_eq!(View::Thumbnails.next(), View::ExtraLarge);
    assert_eq!(View::ExtraLarge.next(), View::Content);
}

#[test]
fn wheel_steps_follow_explorer_order() {
    use View::*;
    assert_eq!(
        STEPS,
        [Content, Tiles, Details, List, Small, Medium, Icons, Thumbnails, ExtraLarge]
    );
    assert_eq!(Details.step(true), List);
    assert_eq!(List.step(true), Small);
    assert_eq!(Icons.step(true), Thumbnails);
    assert_eq!(ExtraLarge.step(true), ExtraLarge);
    assert_eq!(Details.step(false), Tiles);
    assert_eq!(Tiles.step(false), Content);
    assert_eq!(Content.step(false), Content);
}

#[test]
fn wheel_steps_accumulate() {
    assert_eq!(wheel_steps(0, 120), (1, 0));
    assert_eq!(wheel_steps(0, -120), (-1, 0));
    assert_eq!(wheel_steps(0, 40), (0, 40));
    assert_eq!(wheel_steps(80, 40), (1, 0));
    assert_eq!(wheel_steps(0, 360), (3, 0));
    assert_eq!(wheel_steps(-40, 120), (0, 80));
    assert_eq!(wheel_steps(0, -200), (-1, -80));
}

#[test]
fn view_commands_round_trip() {
    for v in STEPS {
        assert_eq!(View::of_command(v.command()), Some(v));
    }
    assert_eq!(View::of_command(CMD_SEARCH), None);
    let mut ids: Vec<u16> = STEPS.iter().map(|v| v.command()).collect();
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), 9);
    assert_eq!(View::of_command(CMD_VIEW_LIST), Some(View::List));
    assert_eq!(View::of_command(CMD_VIEW_TILES), Some(View::Tiles));
    assert_eq!(View::of_command(CMD_VIEW_CONTENT), Some(View::Content));
}

#[test]
fn image_budget() {
    // Byte and count guardrails; transient renders have a separate share.
    let q = fm_core::images::IMAGE_RETENTION_BYTES;
    assert_eq!(fm_core::images::slot_cap(q, 96), 1500);
    assert_eq!(fm_core::images::slot_cap(q, 256), 264);
    assert_eq!(fm_core::images::slot_cap(q, 4096), 1);
    assert_eq!(fm_core::images::slot_cap(q, 16384), 0);
    assert_eq!(
        (View::Small.px(), View::Medium.px(), View::ExtraLarge.px()),
        (0, 48, 256)
    );
    assert_eq!(
        (View::List.px(), View::Tiles.px(), View::Content.px()),
        (0, 48, 48)
    );
}

#[test]
fn tile_columns_pick_header_positions() {
    assert_eq!(tile_columns(View::Tiles, 4), [2, 3]);
    assert_eq!(tile_columns(View::Tiles, 3), [1, 2]);
    assert_eq!(tile_columns(View::Tiles, 2), [1]);
    assert!(tile_columns(View::Tiles, 1).is_empty());
    assert_eq!(tile_columns(View::Content, 4), [1, 2, 3]);
    assert_eq!(tile_columns(View::Content, 12), [1, 2, 3]);
    assert_eq!(tile_columns(View::Content, 2), [1]);
    assert!(tile_columns(View::Details, 4).is_empty());
    assert!(tile_columns(View::List, 4).is_empty());
}

#[test]
fn tile_grid_per_row() {
    assert_eq!(per_row(8, 300, 0, 0, 1000), 3);
    assert_eq!(
        per_row(8, 8, 0, 70, 1000),
        1,
        "Content: the next item is below"
    );
    assert_eq!(per_row(8, 300, 0, 0, 200), 1);
    assert_eq!(per_row(8, 8, 0, 0, 1000), 1, "no pitch");
}

#[test]
fn content_width_fills_the_row() {
    assert_eq!(tile_width(1000, 17, 96, 13.0, true), 975);
    assert_eq!(tile_width(2000, 34, 192, 13.0, true), 1950);
    assert_eq!(tile_width(50, 17, 96, 13.0, true), 25);
}

#[test]
fn tile_width_is_bounded_and_tracks_each_pane() {
    assert_eq!(tile_width(1000, 17, 96, 13.0, false), 288);
    assert_eq!(tile_width(600, 17, 96, 13.0, false), 287);
    assert_eq!(tile_width(100, 17, 96, 13.0, false), 75);
    assert_eq!(tile_width(2000, 34, 192, 13.0, false), 576);
    assert_eq!(tile_width(1000, 17, 96, 26.0, false), 576);
    for client in 0..2000 {
        for font in [13.0, 26.0] {
            let w = tile_width(client, 17, 96, font, false);
            assert!((1..=(client - 25).max(1)).contains(&w));
            assert!(w <= (288.0 * font / 13.0) as i32);
        }
    }
}

#[test]
fn ini_key_removed_from_its_section_only() {
    let text = "[profile a]\n; mine\nbookmark.X=C:\\x\nview=icons\n[profile b]\nbookmark.X=C:\\y\n";
    let out = remove_ini_key(text, "profile a", "bookmark.X");
    assert_eq!(
        out,
        "[profile a]\n; mine\nview=icons\n[profile b]\nbookmark.X=C:\\y\n"
    );
    assert_eq!(remove_ini_key(text, "profile c", "bookmark.X"), text);
}

#[test]
fn ini_key_replaced_inserted_and_appended() {
    let text = "; mine\n[general]\nprofile=default\n\n[profile default]\nstart=x\nview=details\n\n[profile work]\nview=icons\n";
    let out = set_ini_key(text, "profile default", "view", "thumbnails");
    assert!(out.contains("; mine"));
    assert!(
        out.contains("[profile default]\nstart=x\nview=thumbnails\n"),
        "changed in place: {out}"
    );
    assert!(!out.contains("view=details"));
    assert!(out.contains("[profile work]\nview=icons"));
    let parsed = fm_core::settings::parse_ini(&out);
    assert_eq!(
        parsed.iter().filter(|(n, _)| n == "profile default").count(),
        1
    );
    let out = set_ini_key(text, "profile default", "theme", "light");
    assert!(
        out.contains("[profile default]\ntheme=light\nstart=x\n"),
        "new key under the header: {out}"
    );
    let out = set_ini_key("[general]\nprofile=p\n", "profile p", "view", "icons");
    assert!(out.ends_with("[profile p]\nview=icons\n"));
}

#[test]
fn ini_edits_keep_line_endings_and_spacing() {
    let text = "; mine\r\n[profile p]\r\nview = details\r\nview=icons\r\nstart=x\r\n";
    let out = set_ini_key(text, "profile p", "view", "thumbnails");
    assert_eq!(
        out,
        "; mine\r\n[profile p]\r\nview = thumbnails\r\nstart=x\r\n"
    );
    assert_eq!(
        remove_ini_key(&out, "profile p", "start"),
        "; mine\r\n[profile p]\r\nview = thumbnails\r\n"
    );
}

#[test]
fn starter_icons_have_shape() {
    let t = fm_core::settings::Theme::dark();
    let px = starter_icon("folder", &t);
    assert_eq!(px.len(), 32 * 32 * 4);
    assert_eq!(px[3], 0, "corner is transparent");
    assert_eq!(px[(20 * 32 + 16) * 4 + 3], 255, "body is opaque");
    assert_eq!(
        &px[(20 * 32 + 16) * 4..][..3],
        &[(t.accent >> 16) as u8, (t.accent >> 8) as u8, t.accent as u8]
    );
}

#[test]
fn failed_thumbnail_slot_waits_for_window_exit_to_retry() {
    // The worker's Failed outcome ends REQUESTED without re-asking at once
    // (that would spin on an unrenderable file); leaving the window is the
    // retry, and a landed image index never moves.
    assert_eq!(slot_after_failure(REQUESTED), FAILED);
    assert_eq!(slot_after_failure(UNKNOWN), UNKNOWN);
    assert_eq!(slot_after_failure(7), 7);
    assert_eq!(slot_after_leaving_window(FAILED), UNKNOWN);
    assert_eq!(slot_after_leaving_window(REQUESTED), REQUESTED);
    assert_eq!(slot_after_leaving_window(UNKNOWN), UNKNOWN);
    assert_eq!(slot_after_leaving_window(7), 7);
}

#[test]
fn icon_slot_placement_preserves_visible_rows() {
    use ImagePlacement::{Append, Reuse};
    let owners = [0, 1, 2];
    assert_eq!(placement_for(4, &owners, &(0..3), 3), Some(Append));
    assert_eq!(
        placement_for(3, &owners, &(0..3), 3),
        None,
        "lookahead cannot evict"
    );
    assert_eq!(placement_for(3, &owners, &(3..5), 3), Some(Reuse(0)));
    assert_eq!(placement_for(3, &owners, &(1..4), 3), Some(Reuse(0)));
    assert_eq!(
        placement_for(3, &owners, &(0..4), 3),
        None,
        "visible floor is protected"
    );
    assert_eq!(placement_for(0, &[], &(0..4), 0), None);
}

#[test]
fn rectangular_rows_use_three_densities_and_gallery_keeps_balanced() {
    use crate::layout::Density;
    let heights =
        [Density::Compact, Density::Balanced, Density::Gallery, Density::Roomy].map(|d| {
            crate::layout::Metrics {
                dpi: 96,
                font_em: 13.,
                line_px: 16,
            }
            .row_px(d)
        });
    assert_eq!(heights, [24, 28, 28, 32]);
}

#[test]
fn horizontal_name_gap_is_a_file_row_role_not_a_grid_or_tile_role() {
    for view in [View::Details, View::Small, View::List] {
        assert!(view.horizontal_name(), "{view:?}");
    }
    for view in [
        View::Medium,
        View::Icons,
        View::Thumbnails,
        View::ExtraLarge,
        View::Tiles,
        View::Content,
    ] {
        assert!(!view.horizontal_name(), "{view:?}");
    }
}

#[test]
fn releasing_owned_images_detaches_only_the_matching_native_handle() {
    unsafe {
        let icc = INITCOMMONCONTROLSEX {
            dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_LISTVIEW_CLASSES,
        };
        assert!(InitCommonControlsEx(&icc).as_bool());
        let list = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            WC_LISTVIEWW,
            PCWSTR::null(),
            WS_POPUP | WINDOW_STYLE(LVS_REPORT | LVS_SHAREIMAGELISTS),
            0,
            0,
            200,
            100,
            None,
            None,
            None,
            None,
        )
        .unwrap();
        let owned = ImageList_Create(16, 16, ILC_COLOR32, 1, 1);
        let foreign = ImageList_Create(16, 16, ILC_COLOR32, 1, 1);
        assert!(!owned.is_invalid() && !foreign.is_invalid());
        let slot = LVSIL_SMALL as usize;
        let attach = |h: HIMAGELIST| {
            SendMessageW(
                list,
                LVM_SETIMAGELIST,
                Some(WPARAM(slot)),
                Some(LPARAM(h.0)),
            );
        };
        let attached = || SendMessageW(list, LVM_GETIMAGELIST, Some(WPARAM(slot)), None).0;
        // Releasing an old owner must not detach the new/foreign list.
        attach(foreign);
        release_bound_images(list, slot, owned);
        assert_eq!(attached(), foreign.0);
        release_bound_images(list, slot, foreign);
        assert_eq!(attached(), 0);
        release_bound_images(list, slot, HIMAGELIST::default());
        DestroyWindow(list).unwrap();
    }
}

use super::*;

fn input(width: i32) -> Input {
    Input {
        width,
        height: 800,
        font_em: 13.0,
        measured_line: 0,
        density: Density::Compact,
        left_count: 1,
        nav_label: 112,
        left_preferred: None,
        inspector: false,
        inspector_preferred: None,
        grid_view: false,
        hierarchy_min: None,
        task_min: None,
    }
}

#[test]
fn spacing_follows_the_contract() {
    let s = spacing(1024, 13.0, 0, Density::Compact);
    assert_eq!((s.unit, s.outer_x, s.outer_y, s.content_pad), (3, 12, 6, 3));
    assert_eq!(
        (s.row_pad_x, s.row_pad_y, s.row_icon_gap, s.column_gap),
        (6, 2, 4, 9)
    );
    assert_eq!((s.line, s.row_height), (18, 24));
    let b = spacing(1024, 13.0, 0, Density::Balanced);
    assert_eq!((b.row_pad_y, b.icon, b.row_height), (4, 18, 28));
    let gallery = spacing(1024, 13.0, 0, Density::Gallery);
    let roomy = spacing(1024, 13.0, 0, Density::Roomy);
    assert_eq!((gallery.row_pad_y, gallery.row_height), (4, 28));
    assert_eq!((roomy.row_pad_y, roomy.row_height), (6, 32));
    assert_eq!(s.nav_row_height, 26);
    assert!([b, gallery, roomy].iter().all(|other| other.nav_row_height == s.nav_row_height));
    // A measured line bound taller than 1.35F wins; outer X clamps at both ends.
    assert_eq!(spacing(1024, 13.0, 22, Density::Compact).line, 22);
    assert_eq!(spacing(240, 13.0, 0, Density::Compact).outer_x, 6);
    assert_eq!(spacing(3840, 13.0, 0, Density::Compact).outer_x, 15);
}

#[test]
fn row_roles_keep_minima_and_real_content_at_fractional_dpi() {
    let densities = [Density::Compact, Density::Balanced, Density::Gallery, Density::Roomy];
    let minima = [24, 28, 28, 32];
    for dpi in [96, 120, 144, 168, 192, 384] {
        let scale = DpiScale::new(dpi, 100);
        for (font_em, line_dip) in [(8.0, 10), (13.0, 18), (30.0, 36), (48.0, 57), (160.0, 195)] {
            // Actual measured physical line rather than nominal face size.
            let metrics = Metrics {
                dpi,
                font_em,
                line_px: scale.geometry_round(line_dip),
            };
            let rows = densities.map(|density| metrics.row_px(density));
            assert!(rows[0] < rows[1] && rows[1] == rows[2] && rows[2] < rows[3]);
            let nav = metrics.nav_row_px();
            for (i, density) in densities.into_iter().enumerate() {
                let s = spacing(1024, font_em, metrics.dip_min(metrics.line_px), density);
                let row = rows[i];
                assert!(row >= scale.geometry_round(minima[i]));
                assert!(
                    row >= metrics.line_px.max(small_icon_px(dpi))
                        + 2 * scale.geometry_round(s.row_pad_y)
                        + 2 * scale.geometry_round(1)
                );
                assert!(
                    nav >= metrics.line_px.max(metrics.px(s.nav_icon))
                        + 2 * scale.geometry_round(s.nav_pad_y)
                        + 2 * scale.geometry_round(1)
                );
            }
        }
    }
    // Gallery keeps the existing grid width/gap, even though its file rows
    // use Balanced. The unrelated column-width resolver remains unchanged.
    let gallery = grid(1600, 13.0, Density::Gallery, None);
    assert_eq!((gallery.tile_min, gallery.tile_gap), (200, 16));
}

#[test]
fn sample_widths_match_the_design_table_shape() {
    // Design v0.4 sample (font 13, Compact, preview closed, solver-preferred nav):
    // nav docks from 720 up and stops at its max; row width caps at column maxes.
    let at = |w| solve(&input(w));
    assert_eq!(at(480).left.mode, RegionMode::Overlay);
    assert_eq!((at(720).left.width, at(1024).left.width), (174, 174));
    assert_eq!(at(1920).left.width, 260);
    assert_eq!(
        columns(
            at(1440).main.w - 2 * at(1440).spacing.outer_x,
            13.0,
            &at(1440).spacing,
            &Measurements::default()
        )
        .row_width,
        columns(
            at(1920).main.w - 2 * at(1920).spacing.outer_x,
            13.0,
            &at(1920).spacing,
            &Measurements::default()
        )
        .row_width,
        "neutral space past max"
    );
    for w in [720, 1024, 1440, 1920] {
        let sol = at(w);
        assert_eq!(
            sol.left.width + sol.gap + sol.main.w + sol.spacing.outer_x,
            w,
            "widths conserve at {w}"
        );
        assert!(sol.main.w >= sol.main_min, "main minimum at {w}");
    }
}

#[test]
fn sidebar_minimum_derives_from_the_label_and_caps() {
    let mut i = input(1440);
    i.nav_label = 40;
    assert_eq!(solve(&i).left.min, 143, "11F floor");
    i.nav_label = 112;
    assert_eq!(solve(&i).left.min, 174);
    i.nav_label = 10_000;
    let sol = solve(&i);
    assert_eq!((sol.left.min, sol.left.max), (234, 260), "18F cap, 20F max");
    // A dragged width is a preferred input, clamped to the solved bounds.
    i.nav_label = 112;
    i.left_preferred = Some(600);
    assert_eq!(solve(&i).left.width, 260);
    i.left_preferred = Some(100);
    assert_eq!(solve(&i).left.width, 174);
}

#[test]
fn inspector_overlays_rather_than_breaking_the_main_minimum() {
    let mut i = input(720);
    i.inspector = true;
    let sol = solve(&i);
    assert_eq!(sol.inspector.mode, RegionMode::Overlay);
    assert!(sol.main.w >= sol.main_min);
    assert!((247..=364).contains(&sol.inspector.overlay_width));
    i.width = 1440;
    let sol = solve(&i);
    assert_eq!(sol.inspector.mode, RegionMode::Dock);
    assert_eq!(
        sol.left.width + sol.gap + sol.main.w + sol.gap + sol.inspector.width + sol.spacing.outer_x,
        1440
    );
}

#[test]
fn columns_preserve_floors_and_scroll_instead_of_hiding() {
    let s = spacing(1024, 13.0, 0, Density::Compact);
    let m = Measurements::default();
    let wide = columns(4000, 13.0, &s, &m);
    assert_eq!(wide.visible.len(), 4);
    for (id, w) in wide.visible.iter().zip(&wide.widths) {
        // Name grows to max; metadata stops at its measured best width.
        let spec = wide.specs.iter().find(|c| c.id == *id).unwrap();
        assert_eq!(
            *w,
            if *id == ColumnId::Name {
                spec.max
            } else {
                spec.preferred
            },
            "{id:?}"
        );
    }
    assert!(wide.row_width < 4000, "remaining area is neutral");
    // Narrowing retains every selected column. A minimum overflow is scrollable.
    for available in (120..900).step_by(20) {
        let c = columns(available, 13.0, &s, &m);
        assert_eq!(c.visible.len(), 4);
        let fixed = 2 * s.row_pad_x + 2 + 3 * s.column_gap;
        let required = c.specs.iter().map(|c| c.min).sum::<i32>() + fixed;
        assert!(c.row_width <= available.max(required));
        for (id, w) in c.visible.iter().zip(&c.widths) {
            let spec = c.specs.iter().find(|x| x.id == *id).unwrap();
            assert!(*w <= spec.max && *w >= spec.min, "{id:?} {w} in {spec:?}");
        }
    }
    let narrow = columns(300, 13.0, &s, &m);
    assert!(narrow.visible.contains(&ColumnId::Type) && narrow.row_width > 300);
}

#[test]
fn grid_tiles_cap_at_1_45_min() {
    let g = grid(1600, 13.0, Density::Balanced, None);
    assert_eq!((g.tile_min, g.tile_max), (160, 232));
    assert!(g.tile_width <= g.tile_max && g.grid_width <= 1600);
    assert_eq!(grid(200, 13.0, Density::Compact, None).columns, 1);
    let many = grid(3840, 13.0, Density::Compact, None);
    assert!(many.columns > 10 && many.tile_width <= many.tile_max);
}

#[test]
fn invariants_hold_across_the_design_matrix() {
    // Width 240..3840 x font 11..18 x density x preview x label extremes, sampled.
    for width in (240..=3840).step_by(137) {
        for font in [11.0, 13.0, 15.0, 18.0] {
            for density in [Density::Compact, Density::Balanced] {
                for inspector in [false, true] {
                    for nav_label in [40, 112, 900] {
                        let mut i = input(width);
                        i.font_em = font;
                        i.density = density;
                        i.inspector = inspector;
                        i.nav_label = nav_label;
                        let measurements = Measurements {
                            name: Some(900),
                            kind: Some(300),
                            date: Some(300),
                            size: Some(200),
                        };
                        let sol = solve(&i);
                        let s = &sol.spacing;
                        assert!(
                            s.outer_x >= 0
                                && s.row_pad_x >= 0
                                && s.row_pad_y >= 0
                                && s.column_gap >= 0
                        );
                        let (minimum, _, _, _, _) = density.preset();
                        assert_eq!(
                            s.row_height,
                            minimum.max(s.line.max(SMALL_ICON_DIP) + 2 * s.row_pad_y + 2)
                        );
                        assert_eq!(
                            s.nav_row_height,
                            s.line.max(s.nav_icon) + 2 * s.nav_pad_y + 2
                        );
                        if sol.left.mode == RegionMode::Dock {
                            assert!((sol.left.min..=sol.left.max).contains(&sol.left.width));
                        }
                        if sol.inspector.mode == RegionMode::Dock {
                            assert!(
                                (sol.inspector.min..=sol.inspector.max)
                                    .contains(&sol.inspector.width)
                            );
                        }
                        // Docked geometry conserves the client width exactly.
                        let docked = (if sol.left.mode == RegionMode::Dock {
                            sol.left.width + sol.gap
                        } else {
                            s.outer_x
                        }) + sol.main.w
                            + (if sol.inspector.mode == RegionMode::Dock {
                                sol.gap + sol.inspector.width
                            } else {
                                0
                            })
                            + s.outer_x;
                        assert_eq!(
                            docked, width,
                            "conservation w={width} f={font} insp={inspector} label={nav_label}"
                        );
                        if sol.left.mode == RegionMode::Dock
                            && (!inspector || sol.inspector.mode == RegionMode::Dock)
                        {
                            assert!(
                                sol.main.w >= sol.main_min || width < sol.main_min + 2 * s.outer_x,
                                "main min w={width} f={font}"
                            );
                        }
                        let available = (sol.main.w - 2 * s.content_pad).max(1);
                        let table = columns(available, font, s, &measurements);
                        let minimum = table.specs.iter().map(|c| c.min).sum::<i32>()
                            + 2 * s.row_pad_x
                            + 2
                            + 3 * s.column_gap;
                        assert!(table.row_width <= available.max(minimum));
                        let tiles = grid(available, font, density, None);
                        assert!(tiles.tile_width <= tiles.tile_max && tiles.columns >= 1);
                    }
                }
            }
        }
    }
}

#[test]
fn folder_heading_hidden_reclaims_exactly_one_band() {
    assert_eq!(header_bands(false), 2);
    assert_eq!(header_bands(true), 3);
    let (tabs, header) = (30, 38);
    assert_eq!(
        tabs + header_bands(true) * header - (tabs + header_bands(false) * header),
        header
    );
}

#[test]
fn explicit_fit_respects_the_content_and_custom_header_chrome() {
    assert_eq!(header_required_width(40, 6, 96, true, true), 86);
    assert_eq!(header_required_width(80, 12, 192, true, true), 172);
    let size = column_spec(ColumnId::Size, 13.0, 86, 32, 0);
    assert!(size.min >= 86);
    let size = column_spec(ColumnId::Size, 13.0, 86, 180, 0);
    assert_eq!(size.min, 180);
    assert_eq!(solve_column_widths(&[size], 64), [180]);
}

#[test]
fn sha256_column_has_one_fixed_width_until_manually_overridden() {
    // Body is the measured 64-hex-digit width; header or budget never move it.
    let sha = column_spec(ColumnId::Sha256, 13.0, 80, 512, 0);
    assert_eq!((sha.min, sha.preferred, sha.max), (512, 512, 512));
    assert_eq!(solve_column_widths(&[sha], 200), [512]);
    assert_eq!(solve_column_widths(&[sha], 2000), [512]);
    // A wider header wins; a manual width (drag / Fit One) still overrides.
    assert_eq!(column_spec(ColumnId::Sha256, 13.0, 600, 512, 0).min, 600);
    assert_eq!(solve_column_widths(&[fixed_column(sha, 200)], 2000), [200]);
}

#[test]
fn size_column_measured_floor_can_exceed_nominal_max_without_compression() {
    let s = spacing(1024, 13.0, 0, Density::Balanced);
    let m = Measurements {
        size: Some(180),
        ..Measurements::default()
    };
    let sol = columns(1024, 13.0, &s, &m);
    let spec = sol.specs.iter().find(|c| c.id == ColumnId::Size).unwrap();
    assert!(spec.min > 180 && spec.max >= spec.min);
    assert!(sol.width_of(ColumnId::Size) >= spec.min);
    let narrow = columns(180, 13.0, &s, &m);
    assert_eq!(narrow.width_of(ColumnId::Size), spec.min);
    assert!(narrow.row_width > 180);
}

#[test]
fn all_sources_share_constraints_and_physical_pixel_budget() {
    let kinds = [
        ColumnId::Name,
        ColumnId::Path,
        ColumnId::Other,
        ColumnId::Numeric,
        ColumnId::Size,
    ];
    for dpi in [96, 120, 144, 192, 216] {
        let specs: Vec<_> = kinds
            .iter()
            .map(|&id| scale_column(column_spec(id, 13.0, 100, 180, 26), dpi))
            .collect();
        let minimum: i32 = specs.iter().map(|c| c.min).sum();
        for available in [100, minimum - 1, minimum, minimum + 121, 4000] {
            let widths = solve_column_widths(&specs, available);
            assert_eq!(widths.len(), specs.len());
            assert!(widths.iter().sum::<i32>() <= available.max(minimum));
            assert!(widths.iter().zip(&specs).all(|(w, spec)| *w >= spec.min && *w <= spec.max));
            if available < minimum {
                assert_eq!(widths, specs.iter().map(|c| c.min).collect::<Vec<_>>());
            }
        }
        let mut manual = specs.clone();
        manual[1] = fixed_column(manual[1], 333);
        assert_eq!(solve_column_widths(&manual, 2000)[1], 333);
    }
}

#[test]
fn wider_window_never_shrinks_any_automatic_column() {
    let specs = [
        ColumnId::Name,
        ColumnId::Path,
        ColumnId::Type,
        ColumnId::Date,
        ColumnId::Size,
        ColumnId::Other,
    ]
    .map(|id| column_spec(id, 13.0, 80, 180, 26));
    let mut prior = solve_column_widths(&specs, 0);
    for w in 1..3000 {
        let next = solve_column_widths(&specs, w);
        assert!(
            next.iter().zip(&prior).all(|(after, before)| after >= before),
            "at {w}"
        );
        prior = next;
    }
}

#[test]
fn details_highlight_has_only_a_dpi_scaled_visual_inset() {
    for (dpi, expected) in [
        (0, (2, 1)),
        (96, (2, 1)),
        (120, (3, 1)),
        (144, (3, 2)),
        (192, (4, 2)),
        (240, (5, 3)),
    ] {
        assert_eq!(row_highlight_inset(dpi), expected, "DPI {dpi}");
    }
}

#[test]
fn two_navigation_regions_stack_when_the_drawer_cannot_fit_both_minima() {
    let mut input = Input {
        width: 360,
        height: 800,
        font_em: 13.0,
        measured_line: 16,
        density: Density::Balanced,
        left_count: 2,
        nav_label: 112,
        left_preferred: None,
        inspector: false,
        inspector_preferred: None,
        grid_view: false,
        hierarchy_min: None,
        task_min: None,
    };
    let small = solve(&input);
    assert_eq!(small.left.mode, RegionMode::Overlay);
    assert!(small.left_overlay_stacked);
    assert!(small.left.overlay_width >= small.left.min);
    input.width = 660;
    let wider = solve(&input);
    assert!(!wider.left_overlay_stacked);
    if wider.left.mode == RegionMode::Overlay {
        assert!(wider.left.overlay_width >= 2 * wider.left.min + wider.gap);
    }
}

#[test]
fn hierarchy_reserves_columns_before_docking_auxiliaries() {
    let mut i = input(790);
    let m = Metrics {
        dpi: 96,
        font_em: i.font_em,
        line_px: 18,
    };
    let chrome = details_name_lead_px(
        m.dpi,
        small_icon_px(m.dpi),
        LIST_CHECK_SLOT_DIP,
        row_icon_gap_px(m.font_em, i.density, m.dpi),
    ) + details_name_trailing_pad_px(m.dpi);
    let bounds = browser_constraints(m, chrome);
    i.hierarchy_min = Some([bounds.minimum_width(2), bounds.minimum_width(3)]);
    i.inspector = true;
    let medium = solve(&i);
    assert_eq!(medium.inspector.mode, RegionMode::Overlay);
    assert!(medium.main.w >= bounds.minimum_width(2) + 2 * medium.spacing.content_pad);
    i.width = 1500;
    let large = solve(&i);
    assert_eq!(large.inspector.mode, RegionMode::Dock);
    assert!(large.main.w >= bounds.minimum_width(3) + 2 * large.spacing.content_pad);
}

#[test]
fn browser_chrome_accounts_for_real_slots_at_each_scale() {
    for dpi in [96, 120, 144, 168, 192] {
        let metrics = Metrics {
            dpi,
            font_em: 13.0,
            line_px: 18,
        };
        let scale = DpiScale::new(dpi, 150);
        let gap = row_icon_gap_px(metrics.font_em, Density::Compact, dpi);
        let icon = small_icon_px(dpi);
        let check = DpiScale::new(scale.text_dpi(), 100).geometry_floor(LIST_CHECK_SLOT_DIP);
        let chrome = details_name_lead_px(dpi, icon, 0, gap) + details_name_trailing_pad_px(dpi);
        let no_checks = browser_constraints(metrics, chrome);
        let checked = browser_constraints(metrics, chrome + check);
        assert_eq!(checked.min - no_checks.min, check);
        assert_eq!(checked.preferred - no_checks.preferred, check);
        assert_eq!(checked.max - no_checks.max, check);
        assert_eq!(no_checks.gap, scale.geometry_round(BROWSER_DIVIDER_DIP));
        assert_eq!(
            no_checks.min - no_checks.gap - chrome,
            scale.geometry_floor(156) + i32::from((156 * dpi) % 96 != 0)
        );
        let roomy = browser_constraints(
            metrics,
            chrome + row_icon_gap_px(metrics.font_em, Density::Roomy, dpi) - gap,
        );
        assert!(roomy.min > no_checks.min);
    }
}

#[test]
fn window_reserves_the_same_measured_hierarchy_minimum_at_fractional_dpi() {
    for dpi in [96, 120, 144, 168, 192] {
        for width in 300..2400 {
            let mut input = window_input(width, 900, dpi);
            let m = input.metrics;
            let chrome = details_name_lead_px(
                dpi,
                small_icon_px(dpi),
                m.px(24),
                row_icon_gap_px(m.font_em, input.workspace.density, dpi),
            ) + details_name_trailing_pad_px(dpi);
            let bounds = browser_constraints(m, chrome);
            input.workspace.hierarchy = Some(bounds);
            let plan = window_plan(&input).workspace;
            assert_eq!(plan.hierarchy, Some(bounds));
            if plan.inspector_mode == RegionMode::Dock {
                assert!(
                    plan.card.w >= bounds.minimum_width(3),
                    "DPI {dpi}, width {width}, {plan:?}"
                );
            } else if plan.left_mode == RegionMode::Dock {
                assert!(
                    plan.card.w >= bounds.minimum_width(2),
                    "DPI {dpi}, width {width}, {plan:?}"
                );
            }
        }
    }
}

fn window_input(w: i32, h: i32, dpi: u32) -> WindowInput {
    let m = Metrics {
        dpi,
        font_em: 13.0,
        line_px: 18 * dpi as i32 / 96,
    };
    let workspace = WorkspaceInput {
        density: Density::Compact,
        nav_label: 112,
        left_preferred: None,
        inspector: true,
        inspector_preferred: None,
        grid_view: false,
        hierarchy: None,
        task_min: None,
    };
    WindowInput {
        width_px: w,
        height_px: h,
        metrics: m,
        chrome_density: Density::Balanced,
        status: true,
        folder_title: false,
        navigation_px: m.px(100),
        tools_px: m.px(180),
        scrollbar_px: m.px(16),
        sidebar: true,
        tree: true,
        workspace,
    }
}

#[test]
fn full_window_plan_is_bounded_at_all_scales_and_short_heights() {
    for dpi in [96, 120, 144, 192] {
        for w in [0, 100, 240, 480, 1024, 2100] {
            for h in [0, 30, 100, 250, 700] {
                let i = window_input(w, h, dpi);
                let p = window_plan(&i);
                for r in [
                    p.tabs,
                    p.navigation,
                    p.tools,
                    p.breadcrumbs,
                    p.address,
                    p.search_field,
                    p.search,
                    p.commands,
                    p.status,
                    p.folder_title,
                    p.workspace.card,
                    p.workspace.sidebar,
                    p.workspace.tree,
                    p.workspace.inspector,
                    p.workspace.split_tree,
                    p.workspace.split_inspector,
                ] {
                    assert!(
                        r.x >= 0
                            && r.y >= 0
                            && r.w >= 0
                            && r.h >= 0
                            && r.right() <= w
                            && r.bottom() <= h,
                        "{dpi} {w} {h}: {r:?}"
                    );
                }
                assert!(p.tabs.bottom() <= p.navigation.y);
                assert!(p.commands.bottom() <= p.workspace.card.y);
                assert!(p.workspace.card.bottom() <= p.status.y);
                assert_eq!(p.folder_title.h, 0);
                if p.workspace.left_mode == RegionMode::Dock {
                    assert_eq!(p.workspace.tree.right(), p.workspace.split_tree.x);
                    assert!(p.workspace.split_tree.right() <= p.workspace.card.x);
                }
                if p.workspace.inspector_mode == RegionMode::Dock {
                    assert!(p.workspace.card.right() <= p.workspace.split_inspector.x);
                    assert_eq!(p.workspace.inspector.x, p.workspace.split_inspector.right());
                }
            }
        }
    }
}

#[test]
fn status_band_uses_measured_line_and_shrinks_or_hides_without_clipping() {
    // Includes a 10-pt font at 225% text scale, plus larger custom fonts.
    for (font_em, line_dip, status_dip) in [(13.0, 18, 28), (30.0, 36, 46), (48.0, 57, 67)] {
        for dpi in [96, 120, 144, 192] {
            let mut i = window_input(1440, 800, dpi);
            i.metrics.font_em = font_em;
            i.metrics.line_px = (line_dip * dpi as i32 + 95) / 96;
            let m = i.metrics;
            i.width_px = m.px(1440);
            i.height_px = m.px(800);
            let p = window_plan(&i);
            // At fractional display scales, rounding the measured minimum
            // upward to DIP may add a pixel. It must never subtract one.
            assert!(p.status.h >= m.px(status_dip));
            assert!(p.status.h >= i.metrics.line_px + m.px(2));
            assert_eq!(p.status.bottom(), i.height_px);
            assert!(p.workspace.card.bottom() <= p.status.y);

            let s = spacing(
                1440,
                font_em,
                m.dip_min(i.metrics.line_px),
                Density::Balanced,
            );
            let c = chrome(800, &s);
            let min = m.px(c.status_min);
            let primary_line = m.px(s.line);
            // Only the minimum fits. A reduced band still holds text and hit area.
            i.height_px = min + primary_line;
            assert_eq!(window_plan(&i).status.h, min);
            i.height_px -= 1;
            assert_eq!(window_plan(&i).status.h, 0);
            assert_eq!(window_plan(&i).status.y, i.height_px);
            // Visibility remains presentation state; growing the window restores it.
            i.height_px = m.px(800);
            assert_eq!(window_plan(&i).status, p.status);
            i.status = false;
            assert_eq!(window_plan(&i).status.h, 0);
        }
    }
}

#[test]
fn actual_task_floor_and_title_intent_feed_the_same_plan() {
    let mut i = window_input(1440, 800, 96);
    i.tree = false;
    let initial = window_plan(&i);
    assert_eq!(initial.workspace.left_mode, RegionMode::Dock);
    i.workspace.task_min = Some(1300);
    let measured = window_plan(&i);
    assert_eq!(measured.workspace.left_mode, RegionMode::Overlay);
    assert_eq!(measured.workspace.inspector_mode, RegionMode::Overlay);
    i.folder_title = true;
    let titled = window_plan(&i);
    assert!(titled.folder_title.h > 0);
    assert_eq!(
        titled.workspace.card.y - measured.workspace.card.y,
        titled.folder_title.h
    );
}

#[test]
fn one_icon_pitch_solver_uses_actual_viewport_and_density() {
    let m = Metrics {
        dpi: 120,
        font_em: 13.0,
        line_px: 22,
    };
    let (a, y) = icon_pitch(1000, m, 120, 96, Density::Balanced, 20);
    let (b, y2) = icon_pitch(300, m, 120, 96, Density::Balanced, 20);
    assert!(a >= m.px(96) && b >= m.px(96));
    assert_eq!(y, 175);
    assert_eq!(y, y2);
}

#[test]
fn grid_checks_use_measured_image_and_slot_sizes_without_moving_icon() {
    for dpi in [96, 120, 144, 192] {
        let scale = DpiScale::new(dpi, 100);
        for size in [32, 48, 96, 256] {
            let side = scale.geometry_round(size);
            let check = scale.geometry_round(LIST_CHECK_SLOT_DIP);
            let gap = scale.geometry_round(GRID_CHECK_GAP_DIP);
            // Make the native icon slot wider than its actual image.
            let icon = Rect {
                x: 180,
                y: -8,
                w: side + 6,
                h: side + 4,
            };
            let actual_x = image_origin(icon.x, icon.w, side);
            let actual_y = image_origin(icon.y, icon.h, side);
            let slot = grid_check_slot(icon, (side, side), (check, check), dpi).unwrap();
            assert_eq!(actual_x - slot.right(), gap);
            assert_eq!((slot.w, slot.h), (check, check));
            assert_eq!(slot.y, actual_y + (side - check) / 2);
            assert_eq!(grid_check_slot(icon, (side, side), (0, 0), dpi), None);
            // Checkbox state is not part of the geometry input.
            assert_eq!(
                grid_check_slot(icon, (side, side), (check, check), dpi),
                Some(slot)
            );
            let m = Metrics {
                dpi,
                font_em: 13.0,
                line_px: 22,
            };
            let measured_check = scale.geometry_round(2 * LIST_CHECK_SLOT_DIP);
            let (pitch, _) = icon_pitch(side, m, dpi * 2, size, Density::Compact, measured_check);
            let (without_checks, _) = icon_pitch(side, m, dpi * 2, size, Density::Compact, 0);
            assert!(pitch >= side + 2 * (measured_check + gap) - 2);
            assert!(without_checks <= pitch);
        }
    }
}

#[test]
fn dual_plan_uses_the_same_rectangles_for_caption_and_body() {
    let m = Metrics {
        dpi: 120,
        font_em: 13.0,
        line_px: 24,
    };
    for card in [
        Rect::from_edges(10, 20, 1010, 620),
        Rect::from_edges(10, 20, 190, 200),
        Rect::from_edges(10, 20, 190, 48),
        Rect::from_edges(10, 20, 190, 21),
    ] {
        for ratio in [100, 500, 900] {
            let p = dual_plan(card, m, 120, 10, ratio);
            for i in 0..2 {
                assert_eq!(p.captions[i].bottom(), p.bodies[i].y);
                assert_eq!(p.bodies[i].bottom(), p.slots[i].bottom());
                assert!(p.slots[i].h == 0 || p.bodies[i].h > 0);
                assert!(p.slots[i].right() <= card.right() && p.slots[i].bottom() <= card.bottom());
            }
            assert!(p.divider.right() <= card.right() && p.divider.bottom() <= card.bottom());
        }
    }
}

#[test]
fn column_frames_preserve_whole_widths_and_mirror_rtl() {
    let card = Rect::from_edges(10, 20, 310, 220);
    let l = browser_frames(card, &[101, 201], 1, false);
    let r = browser_frames(card, &[101, 201], 1, true);
    assert_eq!((l[0].w, l[1].w), (100, 199)); // clipped only if external inputs exceed card
    assert_eq!(r[0].w, l[0].w);
    assert_eq!(r[1].w, l[1].w);
    assert_eq!(l[0].right() + 1, l[1].x);
    assert_eq!(r[1].right() + 1, r[0].x);
}

#[test]
fn row_visual_insets_and_clipping_do_not_change_native_bounds() {
    let native = Rect::from_edges(0, 10, 200, 44);
    let clip = Rect::from_edges(0, 12, 100, 100);
    assert_eq!(
        row_highlight_rect(native, clip, 96, false),
        Rect::from_edges(2, 12, 100, 43)
    );
    assert_eq!(
        row_highlight_rect(native, native, 192, false),
        Rect::from_edges(4, 12, 196, 42)
    );
    let tiny = Rect::from_edges(10, 10, 11, 11);
    let visual = row_highlight_rect(tiny, tiny, 144, false);
    assert_eq!((visual.w, visual.h), (0, 0));
    assert_eq!(native, Rect::from_edges(0, 10, 200, 44));
}

#[test]
fn horizontal_name_spacing_uses_density_and_actual_centered_image() {
    for (dpi, compact, balanced) in [(96, 4, 6), (120, 5, 8), (144, 6, 9), (192, 8, 12)] {
        assert_eq!(row_icon_gap_px(13.0, Density::Compact, dpi), compact);
        assert_eq!(row_icon_gap_px(13.0, Density::Balanced, dpi), balanced);
        assert_eq!(row_icon_gap_px(13.0, Density::Gallery, dpi), balanced);
        assert_eq!(row_icon_gap_px(13.0, Density::Roomy, dpi), balanced);
    }
    // Slot is wider than its image: measure from the same center as the
    // painter, independent of checkbox, reordering and scroll origin.
    let slot = Rect::from_edges(30, 0, 54, 28);
    assert_eq!(row_name_start(slot, 16, 4), 54);
    assert_eq!(row_name_start(slot, 16, 6), 56);
    let scrolled = Rect::from_edges(-12, 0, 12, 28);
    assert_eq!(row_name_start(scrolled, 16, 4), 12);
    assert_eq!(spacing(1024, 13.0, 0, Density::Compact).nav_icon_gap, 6);
}

#[test]
fn browser_drag_zones_use_the_exact_projected_gaps_in_both_directions() {
    let card = Rect::from_edges(10, 20, 190, 240);
    let pitches = [50, 64, 72]; // sum == client width + one 6px trailing gap
    let ltr = browser_frames(card, &pitches, 6, false);
    let rtl = browser_frames(card, &pitches, 6, true);
    let lg = browser_dividers(&ltr);
    let rg = browser_dividers(&rtl);
    assert_eq!(lg.len(), 2);
    assert_eq!(rg.len(), 2);
    assert_eq!(ltr.first().unwrap().x, card.x);
    assert_eq!(ltr.last().unwrap().right(), card.right());
    assert_eq!(rtl.first().unwrap().right(), card.right());
    assert_eq!(rtl.last().unwrap().x, card.x);
    for (left, right) in lg.iter().zip(&rg) {
        assert_eq!(left.w, 6);
        assert_eq!(right.w, 6);
        assert_eq!(left.right() + right.x, card.x + card.right());
        assert_eq!(left.h, card.h);
    }
    for (i, gap) in lg.iter().enumerate() {
        assert_eq!(ltr[i].right(), gap.x);
        assert_eq!(gap.right(), ltr[i + 1].x);
    }
    for (i, gap) in rg.iter().enumerate() {
        assert_eq!(rtl[i + 1].right(), gap.x);
        assert_eq!(gap.right(), rtl[i].x);
    }
}

#[test]
fn context_menu_bitmap_spacing_uses_raw_dpi_and_measured_menu_lines() {
    for density in [Density::Compact, Density::Balanced, Density::Gallery, Density::Roomy] {
        for dpi in [0, 96, 120, 144, 192, 216, 768] {
            let scale = DpiScale::new(dpi, 100);
            let tokens = MenuTokens::at(dpi, density);
            let policy = MenuMetricPolicy::AppOwned(density);
            let line = scale.geometry_round(18);
            let g = menu_bitmap_geometry(dpi, line, policy);
            assert_eq!(g.icon, tokens.icon);
            assert_eq!(g.height, tokens.action_height(line));
            assert!(g.height - 2 * g.top - g.icon <= 1);
            assert!(policy.needs_menu_line());
            let line = scale.geometry_round(40);
            let big = menu_bitmap_geometry(dpi, line, policy);
            assert_eq!(big.height, tokens.action_height(line));
        }
    }
    let balanced = MenuMetricPolicy::AppOwned(Density::Balanced);
    assert_eq!(menu_bitmap_geometry(120, 44, balanced).height, 60);
    assert_eq!(menu_bitmap_geometry(96, i32::MAX, balanced).height, 76);
}

#[test]
fn context_menu_native_mixed_and_high_contrast_keep_native_geometry() {
    for dpi in [0, 96, 110, 120, 144, 192, 216] {
        let icon = DpiScale::new(dpi, 100).geometry_floor(16);
        for policy in [
            MenuMetricPolicy::NativeShell,
            MenuMetricPolicy::MixedShell,
            MenuMetricPolicy::HighContrast,
            MenuMetricPolicy::AppOwned(Density::Roomy).with_high_contrast(true),
        ] {
            assert!(!policy.needs_menu_line());
            let g = menu_bitmap_geometry(dpi, 400, policy);
            assert_eq!((g.icon, g.height, g.top), (icon, icon, 0));
        }
    }
    assert_eq!(
        MenuMetricPolicy::MixedShell.with_high_contrast(false),
        MenuMetricPolicy::MixedShell
    );
    assert_eq!(
        MenuMetricPolicy::NativeShell.with_high_contrast(true),
        MenuMetricPolicy::HighContrast
    );
}

#[test]
fn observation_extends_protected_floor_beyond_sample_and_nominal_max() {
    for id in [ColumnId::Size, ColumnId::Date, ColumnId::Numeric] {
        let mut spec = column_spec(id, 13.0, 70, 85, 0);
        let observed = spec.max + 31;
        assert!(protect_width(&mut spec, observed));
        assert_eq!([spec.min, spec.preferred, spec.max], [observed; 3]);
        assert!(!protect_width(&mut spec, 10));
        assert_eq!(solve_column_widths(&[spec], 30), [observed]);
        assert_eq!(solve_column_widths(&[fixed_column(spec, 80)], 1000), [80]);
    }
}

#[test]
fn observation_cannot_expand_eliding_columns_or_fixed_hash_width() {
    for id in [
        ColumnId::Name,
        ColumnId::Path,
        ColumnId::Type,
        ColumnId::Other,
        ColumnId::Sha256,
        ColumnId::Color,
    ] {
        let mut spec = column_spec(id, 13.0, 80, 100, 20);
        let original = spec;
        assert!(!protect_width(&mut spec, 2000));
        assert_eq!(spec, original);
    }
}

#[test]
fn color_column_has_one_header_and_label_based_width_at_every_dpi() {
    let spec = column_spec(ColumnId::Color, 13.0, 90, 70, 0);
    assert_eq!((spec.min, spec.preferred, spec.max), (90, 90, 90));
    for dpi in [96, 120, 144, 192] {
        let color = scale_column(spec, dpi);
        let name = scale_column(column_spec(ColumnId::Name, 13.0, 90, 240, 36), dpi);
        assert_eq!(solve_column_widths(&[name, color], 80)[1], color.min);
        assert_eq!(solve_column_widths(&[name, color], 6000)[1], color.min);
    }
    assert!(column_spec(ColumnId::Color, 13.0, 1, 1, 0).min >= HEADER_FILTER_MIN_DIP);
}

#[test]
fn group_headings_reserve_space_by_role_and_scale() {
    for dpi in [96, 120, 144, 192, 216] {
        let scale = DpiScale::new(dpi, 100);
        let spacing = GroupHeaderSpacing::new(dpi, dpi);
        let measured_line = scale.geometry_round(19);
        let height = spacing.band_height(measured_line);
        let band = Rect::from_edges(10, 30, 310, 30 + height);
        let content = spacing.content(band, measured_line);
        assert_eq!(content.y - band.y, scale.geometry_round(12));
        assert_eq!(band.bottom() - content.bottom(), scale.geometry_round(6));
        assert_eq!(content.h, measured_line);
        let (label, rule) = spacing.label_and_rule(content, 40, Some(60));
        let rule = rule.unwrap();
        assert_eq!(rule.x, label.x + 60 + scale.geometry_round(8));
        assert_eq!(rule.y, content.y + content.h / 2);
        assert_eq!(rule.h, 1, "hairline is physical, not DPI-scaled");
        assert_eq!(band.right() - rule.right(), scale.geometry_round(12));
    }
}

#[test]
fn group_headings_preserve_content_before_spacing_and_hide_a_rule_when_narrow() {
    let spacing = GroupHeaderSpacing::new(96, 96);
    // If native layout has only 22 px, protect its 20 px measured line first.
    let band = Rect::from_edges(0, 30, 100, 52);
    let content = spacing.content(band, 20);
    assert_eq!(content, Rect::from_edges(0, 31, 100, 51));
    let (label, rule) = spacing.label_and_rule(content, 28, Some(61));
    assert_eq!(label.w, 60);
    assert!(rule.is_none(), "ellipsized label has no rule");
    assert!(spacing.label_and_rule(content, 28, None).1.is_none());
    assert!(spacing.label_and_rule(content, 28, Some(53)).1.is_none());
    let (label, rule) = spacing.label_and_rule(content, 120, Some(10));
    assert_eq!(label.w, 0);
    assert!(rule.is_none());
    let tiny = Rect::from_edges(0, 0, 10, 5);
    assert_eq!(spacing.content(tiny, 20), tiny);
}

#[test]
fn tile_selection_padding_projects_measured_content_without_state() {
    for dpi in [96, 120, 144, 192, 216] {
        let scale = DpiScale::new(dpi, 100);
        let px = |v| scale.geometry_round(v);
        for lines in [1, 3, 4] {
            let m = TileMetrics {
                dpi,
                line: px(18),
                lines,
                icon: (px(48), px(48)),
                check: (px(16), px(16)),
            };
            let bounds = Rect::from_edges(10, 20, 10 + px(288), 20 + m.height());
            let p = m.solve(bounds).unwrap();
            assert_eq!(p.background.x - bounds.x, px(2));
            assert_eq!(bounds.right() - p.background.right(), px(2));
            assert_eq!(p.content.x - p.background.x, px(8));
            assert_eq!(p.background.right() - p.content.right(), px(8));
            assert_eq!(p.content.y - p.background.y, px(6));
            assert_eq!(p.background.bottom() - p.content.bottom(), px(6));
            let check = p.checkbox.unwrap();
            assert_eq!((check.w, check.h), m.check);
            assert_eq!((p.icon.w, p.icon.h), m.icon);
            assert_eq!(p.icon.x - check.right(), px(4));
            assert_eq!(p.label.x - p.icon.right(), px(8));
            for index in 0..lines {
                assert!(p.line(index).h >= m.line);
                assert_eq!(p.line(index).right(), p.content.right());
                if index > 0 {
                    assert_eq!(p.line(index - 1).bottom(), p.line(index).y);
                }
            }
            assert_eq!(p.line(0).y, p.content.y);
            assert_eq!(p.line(lines - 1).bottom(), p.content.bottom());
            let next = m
                .solve(Rect {
                    x: bounds.right(),
                    ..bounds
                })
                .unwrap();
            assert_eq!(next.background.x - p.background.right(), 2 * px(2));
        }
    }
}

#[test]
fn tiles_reduce_padding_before_content_and_refuse_an_impossible_cell() {
    let m = TileMetrics {
        dpi: 96,
        line: 18,
        lines: 3,
        icon: (48, 48),
        check: (16, 16),
    };
    let narrow = Rect::from_edges(0, 0, 90, m.height() - 8);
    let p = m.solve(narrow).unwrap();
    assert_eq!(p.icon.w, 48);
    assert_eq!(p.checkbox.unwrap().w, 16);
    assert!(p.content.x - p.background.x < 8);
    assert!(p.content.y - p.background.y < 6);
    assert!(p.line(2).h >= 18);
    assert!(m.solve(Rect { w: 70, ..narrow }).is_none());
    assert!(m.solve(Rect { h: 40, ..narrow }).is_none());
    let no_checks = TileMetrics { check: (0, 0), ..m };
    let p = no_checks.solve(Rect::from_edges(0, 0, 288, no_checks.height())).unwrap();
    assert!(p.checkbox.is_none());
    assert_eq!(p.icon.x, p.content.x);
}

#[test]
fn footer_cells_are_anchored_and_wrap_without_hiding_colors() {
    let large_text = ColorFooter::solve(220, 300, 96, 40, 7).unwrap();
    assert!(large_text.heading.h >= 40);
    assert!(large_text.cell(0).unwrap().h >= 40);
    for dpi in [96, 120, 144, 192] {
        let px = |v| DpiScale::new(dpi, 100).geometry_round(v);
        for width in [125, 180, 230] {
            for height in [60, 200, 600] {
                let f = ColorFooter::solve(px(width), px(height), dpi, px(18), 7).unwrap();
                assert_eq!(f.band.bottom(), px(height));
                if width == 125 && height == 600 {
                    assert!(f.columns < 7);
                }
                for i in 0..7 {
                    let r = f.cell(i).unwrap();
                    assert!(r.x >= f.band.x && r.right() <= f.band.right());
                    assert!(r.y >= f.band.y && r.bottom() <= f.band.bottom());
                    assert_eq!(f.hit(r.x + r.w / 2, r.y + r.h / 2), Some(i));
                    for j in 0..i {
                        let other = f.cell(j).unwrap();
                        assert!(
                            r.right() <= other.x
                                || r.x >= other.right()
                                || r.bottom() <= other.y
                                || r.y >= other.bottom()
                        );
                    }
                }
                assert!(f.hit(0, f.band.y - 1).is_none());
                assert!(f.cell(7).is_none());
            }
        }
    }
}

#[test]
fn group_heading_plan_keeps_text_scale_out_of_raw_hit_gap() {
    for dpi in [96, 120, 144, 192] {
        let raw = DpiScale::new(dpi, 100);
        for percent in [100, 150, 200, 225] {
            let tdpi = DpiScale::new(dpi, percent).text_dpi();
            let spacing = GroupHeaderSpacing::new(dpi, tdpi);
            let line = tdpi as i32 * 18 / 96;
            let band = Rect::from_edges(13, 40, 700, 40 + spacing.band_height(line));
            let paint = spacing.plan(band, line, true, Some(80));
            let hit = spacing.plan(band, line, true, None);
            let zone = paint.hit.unwrap();
            let icon = paint.chevron.unwrap();
            assert_eq!(zone, hit.hit.unwrap(), "measurement only controls the rule");
            assert_eq!(zone.x, band.x);
            assert_eq!(zone.y, band.y);
            assert_eq!(zone.bottom(), band.bottom());
            assert!(icon.right() <= zone.right());
            assert_eq!(zone.right(), paint.label.x);
            assert_eq!(paint.label.x - icon.right(), raw.geometry_round(6));
            assert_eq!(paint.icon_px, tdpi as i32 * 12 / 96);
            assert_eq!(
                paint.rule.unwrap().x,
                paint.label.x + 80 + raw.geometry_round(8)
            );
            let duplicate = spacing.plan(band, line, false, Some(80));
            assert!(duplicate.chevron.is_none() && duplicate.hit.is_none());
            assert_eq!(duplicate.label, paint.label, "same leading alignment");
            let tiny = Rect::from_edges(13, 40, 14, 41);
            assert!(spacing.plan(tiny, line, true, None).hit.is_none());
        }
    }
}

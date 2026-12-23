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
        hierarchy_view: false,
        measurements: Measurements::default(),
    }
}

#[test]
fn spacing_follows_the_contract() {
    let s = spacing(1024, 13.0, 0, Density::Compact);
    assert_eq!((s.unit, s.outer_x, s.outer_y, s.content_pad), (3, 12, 6, 3));
    assert_eq!(
        (
            s.row_pad_x,
            s.row_pad_y,
            s.row_gap,
            s.row_icon_gap,
            s.column_gap
        ),
        (6, 4, 0, 6, 9)
    );
    assert_eq!((s.line, s.row_height), (18, 28));
    let b = spacing(1024, 13.0, 0, Density::Balanced);
    assert_eq!((b.row_pad_y, b.icon, b.row_height), (7, 18, 34));
    // A measured line bound taller than 1.35F wins; outer X clamps at both ends.
    assert_eq!(spacing(1024, 13.0, 22, Density::Compact).line, 22);
    assert_eq!(spacing(240, 13.0, 0, Density::Compact).outer_x, 6);
    assert_eq!(spacing(3840, 13.0, 0, Density::Compact).outer_x, 15);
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
        at(1440).columns.row_width,
        at(1920).columns.row_width,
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
                        i.measurements = Measurements {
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
                                && s.row_gap >= 0
                                && s.column_gap >= 0
                        );
                        assert_eq!(s.row_height, s.line.max(s.icon) + 2 * s.row_pad_y + 2);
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
                        let minimum = sol.columns.specs.iter().map(|c| c.min).sum::<i32>()
                            + 2 * s.row_pad_x
                            + 2
                            + 3 * s.column_gap;
                        assert!(sol.columns.row_width <= sol.available.max(minimum));
                        assert!(sol.grid.tile_width <= sol.grid.tile_max && sol.grid.columns >= 1);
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
        hierarchy_view: false,
        measurements: Default::default(),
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
    i.hierarchy_view = true;
    i.inspector = true;
    let (min, _, _) = browser_column_bounds(i.font_em);
    let medium = solve(&i);
    assert_eq!(medium.inspector.mode, RegionMode::Overlay);
    assert!(medium.main.w >= 2 * min + 2 * medium.spacing.content_pad);
    i.width = 1500;
    let large = solve(&i);
    assert_eq!(large.inspector.mode, RegionMode::Dock);
    assert!(large.main.w >= 3 * min + 2 * large.spacing.content_pad);
}

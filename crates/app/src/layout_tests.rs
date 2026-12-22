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
fn columns_hide_in_priority_order_and_never_stretch_past_max() {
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
    // Narrowing hides Type, then Date, then Size; Name always remains.
    let mut seen = Vec::new();
    for available in (120..900).step_by(20) {
        let c = columns(available, 13.0, &s, &m);
        assert!(c.visible.contains(&ColumnId::Name));
        assert!(c.row_width <= available.max(1));
        for (id, w) in c.visible.iter().zip(&c.widths) {
            let spec = c.specs.iter().find(|x| x.id == *id).unwrap();
            assert!(
                *w <= spec.max && (*w >= spec.min || c.visible.len() == 1),
                "{id:?} {w} in {spec:?}"
            );
        }
        if seen.last() != Some(&c.visible.len()) {
            seen.push(c.visible.len());
        }
    }
    assert_eq!(seen, [1, 2, 3, 4], "columns return in reverse hiding order");
    let narrow = columns(300, 13.0, &s, &m);
    assert!(!narrow.visible.contains(&ColumnId::Type));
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
                        assert!(sol.columns.row_width <= sol.available.max(1));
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

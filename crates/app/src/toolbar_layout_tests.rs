use super::*;

/// Same 16 commands/4 separators as commandbar, plus the search-only entry.
/// Full text widths are adversarial measurements, independent of the locale.
fn slots(dpi: i32, pct: i32, search: bool, long_label: i32) -> Vec<Slot> {
    let px = |v| v * dpi / 96;
    let mut out = Vec::new();
    for (kind, group, dropdown, labelled) in [
        (Kind::Command(1), None, true, true),
        (Kind::Separator, None, false, false),
        (Kind::Command(2), None, false, false),
        (Kind::Command(3), None, false, false),
        (Kind::Command(4), None, false, false),
        (Kind::Command(5), None, false, false),
        (Kind::Command(6), None, false, false),
        (Kind::Command(7), None, false, false),
        (Kind::Separator, None, false, false),
        (Kind::Command(8), None, true, true),
        (Kind::Command(9), None, true, true),
        (Kind::Separator, None, false, false),
        (Kind::Command(10), None, false, true),
        (Kind::Command(11), Some(0), false, true),
        (Kind::Command(12), Some(0), false, true),
        (Kind::Command(13), Some(0), false, true),
        (Kind::Command(14), None, false, true),
        (Kind::Command(15), None, true, true),
        (Kind::Separator, None, false, false),
        (Kind::Command(16), None, false, false),
        (Kind::Spacer, None, false, false),
        (Kind::Command(17), None, false, true),
    ] {
        let glyph = if pct == 100 { 16 } else { 20 };
        let bare = match kind {
            Kind::Command(15) if !search => 0,
            Kind::Command(_) if dropdown => px(24 + glyph + 6 + if pct == 100 { 10 } else { 12 }),
            Kind::Command(_) => px(36),
            Kind::Separator => px(17),
            Kind::Spacer => 0,
        };
        let full = if labelled && bare > 0 {
            px(24
                + glyph
                + 8
                + long_label * pct / 100
                + if dropdown {
                    if pct == 100 { 16 } else { 18 }
                } else {
                    0
                })
        } else {
            bare
        };
        let compact = full - px(8).min((full - bare - 1).max(0));
        out.push(Slot {
            kind,
            group,
            bare,
            compact,
            full,
        });
    }
    out
}

#[test]
fn overflow_conserves_rectangles_and_priorities_for_window_matrix() {
    let evict = [6, 14, 10, 13, 12, 11, 17, 5, 7, 2, 15, 1, 8, 9, 3, 4];
    for dpi in [96, 120, 144, 192] {
        for pct in [100, 225] {
            for search in [false, true] {
                for label in [20, 70, 180] {
                    let slots = slots(dpi, pct, search, label);
                    let index =
                        |cmd| slots.iter().position(|s| s.kind == Kind::Command(cmd)).unwrap();
                    let mut previous_visible = Vec::new();
                    for logical in [1, 36, 200, 400, 640, 800, 1024, 1440, 4000] {
                        let width = logical * dpi / 96;
                        let p = solve(&slots, width, 8 * dpi / 96, Some((16, &evict)));
                        assert!(p.widths[index(16)] > 0, "More disappeared");
                        assert!(
                            p.lefts
                                .iter()
                                .zip(&p.widths)
                                .all(|(x, w)| *x >= 0 && *w >= 0 && x + w <= width)
                        );
                        assert!(
                            p.lefts
                                .iter()
                                .zip(&p.widths)
                                .zip(p.lefts.iter().skip(1))
                                .all(|((x, w), next)| x + w <= *next)
                        );
                        if !search {
                            assert_eq!(p.widths[index(15)], 0);
                        }
                        let visible: Vec<_> = slots
                            .iter()
                            .enumerate()
                            .filter_map(|(i, s)| match s.kind {
                                Kind::Command(cmd) if p.widths[i] > 0 => Some(cmd),
                                _ => None,
                            })
                            .collect();
                        assert!(
                            previous_visible.iter().all(|cmd| visible.contains(cmd)),
                            "widening hid an existing command"
                        );
                        previous_visible = visible;
                        if logical >= 640 {
                            for cmd in [1, 3, 4, 8, 9, 16] {
                                assert!(
                                    p.widths[index(cmd)] > 0,
                                    "high priority {cmd} overflowed at {logical}"
                                );
                            }
                            if search {
                                assert!(p.widths[index(15)] > 0);
                            }
                        }
                        if logical == 640 {
                            assert!(p.widths[index(6)] == 0, "share should overflow first");
                        }
                        if logical >= 1024 {
                            assert!(slots.iter().enumerate().all(|(i, s)| !matches!(
                                s.kind,
                                Kind::Command(_)
                            ) || s.full == 0
                                || p.widths[i] > 0));
                        }
                        let visible_kinds: Vec<_> = slots
                            .iter()
                            .enumerate()
                            .filter_map(|(i, s)| {
                                (p.widths[i] > 0 && s.kind != Kind::Spacer).then_some(s.kind)
                            })
                            .collect();
                        assert!(matches!(visible_kinds.first(), Some(Kind::Command(_))));
                        assert!(matches!(visible_kinds.last(), Some(Kind::Command(_))));
                        assert!(
                            !visible_kinds
                                .windows(2)
                                .any(|w| w == [Kind::Separator, Kind::Separator])
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn unknown_future_command_still_overflows_and_zero_width_has_no_targets() {
    let slots = slots(96, 100, true, 70);
    let p = solve(&slots, 36, 8, Some((16, &[])));
    assert_eq!(p.widths.iter().filter(|&&w| w > 0).count(), 1);
    assert_eq!(p.widths[19], 36);
    let empty = solve(&slots, 0, 8, Some((16, &[])));
    assert_eq!(empty.need, p.need);
    assert!(empty.widths.iter().all(|&w| w == 0));
}

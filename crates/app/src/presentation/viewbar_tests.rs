use super::*;
use crate::layout::Density;

#[test]
fn segment_reports_the_view_in_force() {
    // Details, a grid-family view, and a view outside the pair.
    assert_eq!(
        state(false, (true, false)),
        ViewBar {
            auto: false,
            details: true,
            grid: false
        }
    );
    assert_eq!(
        state(true, (false, true)),
        ViewBar {
            auto: true,
            details: false,
            grid: true
        }
    );
    assert_eq!(state(false, (false, false)), ViewBar::default());
}

#[test]
fn badge_only_while_auto() {
    assert_eq!(
        badge(true, "Auto", "Compact").as_deref(),
        Some("Auto \u{b7} Compact")
    );
    // A manual choice clears view_auto: no badge, not a "Manual" badge.
    assert_eq!(badge(false, "Auto", "Compact"), None);
}

#[test]
fn density_keys_cover_every_preset() {
    for (density, key) in [
        (Density::Compact, "fo.density_compact"),
        (Density::Balanced, "fo.density_balanced"),
        (Density::Gallery, "fo.density_gallery"),
        (Density::Roomy, "fo.density_roomy"),
    ] {
        assert_eq!(density_label_key(density), key);
    }
}

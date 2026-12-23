//! View toolbar / folder title row model (design v0.4 command bar + content
//! head): which entries read as checked, and the Auto badge. Pure: callers
//! inject the listing's `view_auto`, the view in force and localized labels;
//! draw code and the command bar consume this, they do not re-derive it.

/// Checked state of the view toolbar's stateful entries. Details, Grid,
/// and Columns share a segment, with no checked item when a native view
/// outside the segment (List, Small, Tiles, Content) is in force: it reports
/// the view, it does not force every view into one of two names. `auto` is
/// the listing's `view_auto`: the view is a composition proposal, not a
/// remembered override. A manual view choice clears it, so the badge and
/// the Auto entry go unchecked together.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ViewBar {
    pub auto: bool,
    pub details: bool,
    pub grid: bool,
    pub columns: bool,
}

/// `view` is the view in force as (is_details, is_grid_family); the caller
/// maps its view enum, this module owns the segment rule.
pub(crate) fn state(auto: bool, view: (bool, bool), columns: bool) -> ViewBar {
    // The native Details adapter behind Column Browser is implementation
    // detail; its persistent Auto/Details/Grid state must not appear active.
    ViewBar {
        auto: auto && !columns,
        details: view.0 && !columns,
        grid: view.1 && !view.0 && !columns,
        columns,
    }
}

/// The Auto badge beside the folder name: shown only while the view is an
/// auto proposal, naming the effective density it proposed. Manual state
/// shows no badge; the unchecked Auto entry is the manual signal.
pub(crate) fn badge(auto: bool, auto_label: &str, density_label: &str) -> Option<String> {
    auto.then(|| format!("{auto_label} \u{b7} {density_label}"))
}

/// The i18n key naming a density preset, for the badge. One mapping, shared
/// by every renderer that names a density outside the settings page.
pub(crate) fn density_label_key(density: crate::layout::Density) -> &'static str {
    use crate::layout::Density;
    match density {
        Density::Compact => "fo.density_compact",
        Density::Balanced => "fo.density_balanced",
        Density::Gallery => "fo.density_gallery",
        Density::Roomy => "fo.density_roomy",
    }
}

#[cfg(test)]
#[path = "viewbar_tests.rs"]
mod tests;

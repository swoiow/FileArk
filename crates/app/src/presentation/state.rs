//! Selection/hover/focus matrix (UI-POLICY, Settled geometry, state matrix v1).

/// Whether the focus ring shows: only for the unselected focused item, and
/// only when focus arrived by keyboard (mouse-origin focus shows no ring).
pub(crate) fn ring_visible(focused: bool, selected: bool, keyboard: bool, contrast: bool) -> bool {
    !contrast && focused && !selected && keyboard
}

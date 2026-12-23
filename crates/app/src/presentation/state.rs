//! Selection/hover/focus matrix (UI-POLICY, Settled geometry, state matrix v1).

/// Whether the focus ring shows: only for the unselected focused item, and
/// only when focus arrived by keyboard (mouse-origin focus shows no ring).
pub(crate) fn ring_visible(focused: bool, selected: bool, keyboard: bool, contrast: bool) -> bool {
    !contrast && focused && !selected && keyboard
}

/// Auxiliary layers are mutually exclusive only when floating (docked regions
/// are not drawers). Resize never opens a drawer or changes stored intent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Drawer {
    Navigation,
    Inspector,
}

pub(crate) fn toggle_drawer(open: Option<Drawer>, which: Drawer) -> Option<Drawer> {
    (open != Some(which)).then_some(which)
}

pub(crate) fn reconcile_drawer(
    open: Option<Drawer>,
    left_overlay: bool,
    right_overlay: bool,
) -> Option<Drawer> {
    open.filter(|side| match side {
        Drawer::Navigation => left_overlay,
        Drawer::Inspector => right_overlay,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drawer_transitions_do_not_open_on_resize_and_are_mutually_exclusive() {
        assert_eq!(reconcile_drawer(None, true, true), None);
        let left = toggle_drawer(None, Drawer::Navigation);
        assert_eq!(left, Some(Drawer::Navigation));
        let right = toggle_drawer(left, Drawer::Inspector);
        assert_eq!(right, Some(Drawer::Inspector));
        assert_eq!(toggle_drawer(right, Drawer::Inspector), None);
        assert_eq!(reconcile_drawer(right, true, false), None);
        assert_eq!(reconcile_drawer(left, true, false), left);
    }
    #[test]
    fn ring_marks_only_unselected_keyboard_focus_outside_contrast() {
        for mask in 0..16 {
            let (focused, selected, keyboard, contrast) =
                (mask & 1 != 0, mask & 2 != 0, mask & 4 != 0, mask & 8 != 0);
            assert_eq!(
                ring_visible(focused, selected, keyboard, contrast),
                focused && !selected && keyboard && !contrast,
                "{mask:04b}"
            );
        }
    }
}

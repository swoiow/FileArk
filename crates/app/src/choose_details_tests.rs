use super::*;

#[test]
fn name_cannot_be_unchecked() {
    let unchecked = 1 << 12;
    let checked = 2 << 12;
    assert!(
        blocks_uncheck(0, LVIF_STATE.0, unchecked),
        "Name to unchecked"
    );
    assert!(!blocks_uncheck(0, LVIF_STATE.0, checked), "Name to checked");
    assert!(
        !blocks_uncheck(3, LVIF_STATE.0, unchecked),
        "another column"
    );
    assert!(
        !blocks_uncheck(0, LVIF_TEXT.0, unchecked),
        "a change that is no state's"
    );
}

#[test]
fn layout_keeps_the_rows_apart_at_any_scale() {
    for dpi in [96, 144, 216] {
        let [hint, list, ok, cancel] = layout(CLIENT.0 * dpi / 96, CLIENT.1 * dpi / 96, dpi);
        assert!(list.1 >= hint.1 + hint.3, "the list is below the hint");
        assert!(
            ok.1 >= list.1 + list.3 && ok.1 == cancel.1,
            "the buttons are below the list"
        );
        assert!(ok.0 + ok.2 <= cancel.0, "OK left of Cancel");
    }
    // A short window: the list keeps a few rows, the window scrolls nothing (the buttons may overlap it then).
    let [_, list, ..] = layout(420, 100, 96);
    assert!(list.3 >= 48);
}

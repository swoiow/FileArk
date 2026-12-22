use super::*;

#[test]
fn layout_keeps_the_rows_apart_at_any_scale() {
    for dpi in [96, 144, 216, 432] {
        let l = layout(dpi);
        let bottom = |r: Rc4| r.1 + r.3;
        assert!(
            l.about.1 >= bottom(l.title) && l.options[0].1 >= bottom(l.about),
            "{dpi}"
        );
        assert!(
            l.options.windows(2).all(|w| w[1].1 >= bottom(w[0])),
            "{dpi}"
        );
        assert!(
            l.ok.1 >= bottom(l.options[3]) && l.ok.0 + l.ok.2 <= l.cancel.0,
            "{dpi}"
        );
        assert!(
            bottom(l.ok) <= CLIENT.1 * dpi / 96 && l.cancel.0 + l.cancel.2 <= CLIENT.0 * dpi / 96,
            "{dpi}"
        );
    }
}

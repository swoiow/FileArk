use super::*;

fn dual(list: isize, other: usize) -> Dual {
    Dual {
        on: true,
        other,
        list: HWND(list as *mut c_void),
        views: views::Views::new(views::View::Details),
        view: PaneView::default(),
        focused: Side::First,
        ratio: 500,
        split: RECT::default(),
        rects: [RECT::default(); 2],
        captions: [RECT::default(); 2],
        pending: None,
        lent: false,
        deferred: Vec::new(),
        compare: None,
        differences_only: false,
        compare_left: false,
        report: None,
    }
}

#[test]
fn focus_swap_is_an_involution() {
    let (mut active, mut list, mut views, mut view) = (
        1usize,
        HWND(2 as *mut c_void),
        views::Views::new(views::View::Icons),
        PaneView {
            skeleton: true,
            ..Default::default()
        },
    );
    views.renew_token();
    let mut d = dual(3, 4);
    d.views.renew_token();
    let tokens = (views.token(), d.views.token());
    exchange(&mut active, &mut list, &mut views, &mut view, &mut d);
    assert_eq!(
        (
            active,
            list.0 as isize,
            d.other,
            d.list.0 as isize,
            d.focused
        ),
        (4, 3, 1, 2, Side::Second)
    );
    assert_eq!((views.token(), d.views.token()), (tokens.1, tokens.0));
    assert!(!view.skeleton && d.view.skeleton);
    exchange(&mut active, &mut list, &mut views, &mut view, &mut d);
    assert_eq!(
        (
            active,
            list.0 as isize,
            d.other,
            d.list.0 as isize,
            d.focused
        ),
        (1, 2, 4, 3, Side::First)
    );
    assert_eq!((views.token(), d.views.token()), tokens);
    assert!(view.skeleton && !d.view.skeleton);
    assert_eq!(
        (views.view, d.views.view),
        (views::View::Icons, views::View::Details)
    );
}

#[test]
fn divider_follows_the_pointer_and_keeps_each_pane_its_least_width() {
    // A span of 1008 px with an 8 px gap: 1000 px to share.
    assert_eq!(ratio_at(0, 1008, 8, 160, 504), 500);
    assert_eq!(
        ratio_at(0, 1008, 8, 160, 304),
        700,
        "the first pane 300 px wide"
    );
    assert_eq!(
        ratio_at(0, 1008, 8, 160, 10),
        840,
        "the first pane keeps 160 px"
    );
    assert_eq!(
        ratio_at(0, 1008, 8, 160, 1000),
        160,
        "and so does the second"
    );
    assert_eq!(
        ratio_at(100, 1108, 8, 160, 604),
        500,
        "from the span's start"
    );
    // Too small for two least widths: halves, within 100..=900.
    assert_eq!(ratio_at(0, 208, 8, 160, 0), 500);
}

#[test]
fn gate_defers_when_nested() {
    // A press in the other list from the message loop swaps now; inside a pump it waits.
    assert_eq!(
        gate(1, None, Some(Side::Second), Side::First, false),
        Gate::Swap
    );
    assert_eq!(
        gate(2, None, Some(Side::Second), Side::First, false),
        Gate::Defer
    );
    assert_eq!(
        gate(3, None, Some(Side::First), Side::First, false),
        Gate::Run
    );
    // The keyboard in neither list (the address bar, a bar): the focused pane.
    assert_eq!(gate(2, None, None, Side::Second, false), Gate::Run);
}

#[test]
fn gate_refuses_pane_command_while_pending() {
    assert_eq!(
        gate(
            2,
            Some(Side::Second),
            Some(Side::Second),
            Side::First,
            false
        ),
        Gate::Refuse
    );
    assert_eq!(
        gate(2, Some(Side::Second), None, Side::First, false),
        Gate::Refuse
    );
    // A window-level command (the palette, dual pane on or off) still runs.
    assert_eq!(
        gate(2, Some(Side::Second), Some(Side::Second), Side::First, true),
        Gate::Run
    );
}

#[test]
fn split_first_keeps_the_minimum_on_both_axes() {
    // Roomy span: the ratio rules, clamped to the minimum each side.
    assert_eq!(crate::layout::split_first(1008, 8, 160, 500), 500);
    assert_eq!(crate::layout::split_first(1008, 8, 160, 900), 160);
    assert_eq!(crate::layout::split_first(1008, 8, 160, 100), 840);
    // A span too small for two minima (the stacked/vertical case) splits
    // evenly: neither pane is compressed to zero at any ratio.
    for ratio in [100, 500, 900] {
        let first = crate::layout::split_first(208, 8, 160, ratio);
        assert_eq!(first, 100);
        assert!(first > 0 && 208 - 8 - first > 0);
    }
    assert_eq!(
        crate::layout::split_first(8, 8, 160, 900),
        0,
        "no room at all"
    );
}

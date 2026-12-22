use super::*;

fn r(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
    RECT {
        left,
        top,
        right,
        bottom,
    }
}

#[test]
fn a_window_is_moved_and_shrunk_into_the_work_area() {
    let work = r(0, 0, 1920, 1040);
    assert_eq!(
        inside(r(100, 100, 600, 500), work),
        r(100, 100, 600, 500),
        "one that fits stays"
    );
    // Folder options at Text size 225% on 1920x1080 (batch 3A, bug 1): 1368 x 1416 at (106, -205).
    assert_eq!(
        inside(r(106, -205, 1474, 1211), work),
        r(106, 0, 1474, 1040)
    );
    assert_eq!(
        inside(r(1800, 900, 2300, 1300), work),
        r(1420, 640, 1920, 1040),
        "moved back in, size kept"
    );
    assert_eq!(
        inside(r(-50, -50, 3000, 3000), work),
        work,
        "larger both ways: the whole work area"
    );
    // A monitor left of the primary one has negative coordinates.
    assert_eq!(
        inside(r(-2000, 50, -1500, 450), r(-1920, 0, 0, 1040)),
        r(-1920, 50, -1420, 450)
    );
}

#[test]
fn a_window_too_tall_gets_the_width_of_its_scroll_bar() {
    let room = (1920, 1040);
    assert_eq!(
        with_bars((1368, 1416), room, (17, 17)),
        (1385, 1416),
        "too tall: wider by the vertical bar"
    );
    assert_eq!(
        with_bars((1368, 900), room, (17, 17)),
        (1368, 900),
        "fits: unchanged"
    );
    assert_eq!(
        with_bars((2000, 900), room, (17, 17)),
        (2000, 917),
        "too wide: taller by the horizontal bar"
    );
    assert_eq!(
        with_bars((1910, 1416), room, (17, 17)),
        (1927, 1433),
        "the vertical bar makes it too wide: both"
    );
}

#[test]
fn revealing_scrolls_no_further_than_needed() {
    assert_eq!(shift(10, 40, 100), 0, "in view");
    assert_eq!(shift(-30, 0, 100), -30, "above: back to its start");
    assert_eq!(shift(90, 130, 100), 30, "below: until its end shows");
    assert_eq!(
        shift(50, 250, 100),
        50,
        "longer than the page: its start at the top"
    );
    assert_eq!(shift(-50, 150, 100), 0, "fills the page: stays");
    assert_eq!(shift(-150, 100, 100), 0, "its end at the page's end: stays");
}

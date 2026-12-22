use super::*;

#[test]
fn points_survive_the_lparam() {
    for pt in [POINT { x: 0, y: 0 }, POINT { x: -1920, y: 1080 }, POINT { x: 2559, y: -400 }] {
        let back = unpack(pack(pt));
        assert_eq!((back.x, back.y), (pt.x, pt.y));
    }
}

#[test]
fn a_request_older_than_two_seconds_is_dropped() {
    assert!(!stale(1000, 1000));
    assert!(!stale(1000, 3000));
    assert!(stale(1000, 3001));
    // Across the tick count's wrap.
    assert!(!stale(u32::MAX - 500, 1000));
    assert!(stale(u32::MAX - 500, 1600));
    // A message time a tick ahead of the clock read after it.
    assert!(!stale(1016, 1000));
}

#[test]
fn menu_keys() {
    assert!(is_win_e(VK_E.0, true, false, false, false));
    for (vk, win, shift, ctrl, alt) in [
        (VK_E.0, false, false, false, false),
        (VK_E.0, true, true, false, false),
        (VK_E.0, true, false, true, false),
        (VK_E.0, true, false, false, true),
        (VK_F10.0, true, false, false, false),
    ] {
        assert!(
            !is_win_e(vk, win, shift, ctrl, alt),
            "{vk} {win} {shift} {ctrl} {alt}"
        );
    }
    assert!(is_menu_key(VK_APPS.0, false, false, false));
    assert!(is_menu_key(VK_F10.0, true, false, false));
    assert!(!is_menu_key(VK_F10.0, false, false, false));
    assert!(!is_menu_key(VK_F10.0, true, true, false));
    assert!(!is_menu_key(VK_APPS.0, false, false, true));
}

#[test]
fn virtual_screen_to_absolute() {
    // Every pixel comes back exact through Windows' mapping (n * size / 65536, rounded down) and stays in range.
    for (origin, size) in [
        (POINT { x: -1920, y: -400 }, (4480, 1440)),
        (POINT { x: 0, y: 0 }, (1920, 1080)),
        (POINT { x: 0, y: 0 }, (3, 3)),
    ] {
        for i in 0..size.0.max(size.1) {
            let pt = POINT {
                x: origin.x + i.min(size.0 - 1),
                y: origin.y + i.min(size.1 - 1),
            };
            let (x, y) = to_absolute(pt, origin, size);
            assert!((0..=65535).contains(&x) && (0..=65535).contains(&y));
            let back = |n: i32, o: i32, s: i32| (n as i64 * s as i64 / 65536) as i32 + o;
            assert_eq!(
                (back(x, origin.x, size.0), back(y, origin.y, size.1)),
                (pt.x, pt.y)
            );
        }
    }
}

#[test]
fn verbs_that_return_the_keyboard() {
    for v in ["copy", "COPY", "cut", "Cut", "link"] {
        assert!(keeps_desktop_keyboard(v), "{v}");
    }
    for v in ["delete", "open", "properties", "paste", ""] {
        assert!(!keeps_desktop_keyboard(v), "{v}");
    }
}

fn run(events: &[Event]) -> (Drag, Vec<Act>) {
    let mut s = Drag::Idle;
    let acts = events
        .iter()
        .map(|&e| {
            let (next, act) = step(s, e);
            s = next;
            act
        })
        .collect();
    (s, acts)
}

#[test]
fn a_click_gets_our_menu_and_a_drag_is_replayed() {
    use Act::*;
    use Event::*;
    assert_eq!(
        run(&[PressOnList, Release]),
        (Drag::Idle, vec![Swallow, Menu])
    );
    // Replayed once however many moves posted it; the replay's press and moves pass, and so does the release.
    let drag = [
        PressOnList,
        MoveBeyond,
        MoveBeyond,
        Replay,
        Replay,
        TaggedMove,
        TaggedPress,
        TaggedMove,
        Release,
    ];
    assert_eq!(
        run(&drag),
        (
            Drag::Idle,
            vec![Swallow, PostReplay, PostReplay, SendReplay, Pass, Pass, Pass, Pass, Pass]
        )
    );
    // Released before the posted replay ran: the release got the menu, the replay sends nothing.
    assert_eq!(
        run(&[PressOnList, MoveBeyond, Release, Replay]),
        (Drag::Idle, vec![Swallow, PostReplay, Menu, Pass])
    );
    assert_eq!(run(&[PressOnList, PressElsewhere, Release]).0, Drag::Idle);
    assert_eq!(
        run(&[PressOnList, Forget, Replay]),
        (Drag::Idle, vec![Swallow, Pass, Pass])
    );
}

#[test]
fn a_release_that_overtakes_the_replay_takes_the_replay_back() {
    use Act::*;
    use Event::*;
    // The user's release was queued while the hook thread was sending: it reaches the hook first, so the tagged
    // press and the moves around it are taken and no button is left down.
    let events = [PressOnList, MoveBeyond, Replay, Release, TaggedMove, TaggedPress, TaggedMove];
    assert_eq!(
        run(&events),
        (
            Drag::Idle,
            vec![Swallow, PostReplay, SendReplay, Pass, Swallow, Swallow, Swallow]
        )
    );
    // After that, other tagged input and the next click are back to normal.
    let (s, _) = run(&events);
    assert_eq!(step(s, TaggedMove), (Drag::Idle, Pass));
    assert_eq!(step(s, PressOnList), (Drag::Pressed, Swallow));
}

#[test]
fn drag_box() {
    let (press, drag) = (POINT { x: 100, y: 100 }, (4, 4));
    assert!(!beyond_drag(POINT { x: 104, y: 96 }, press, drag));
    assert!(beyond_drag(POINT { x: 105, y: 100 }, press, drag));
    assert!(beyond_drag(POINT { x: 100, y: 95 }, press, drag));
}

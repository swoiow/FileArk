use super::*;

fn v(s: &[&str]) -> Vec<String> {
    s.iter().map(|s| s.to_string()).collect()
}

fn list(n: usize, page: usize) -> List {
    let mut l = List::default();
    l.set((0..n).map(|i| format!("r{i}")).collect(), page);
    l
}

#[test]
fn matching_keeps_order_and_ignores_case() {
    let all = v(&["zeta", "Alpha", "alpine", "beta"]);
    assert_eq!(
        matching(&all, ""),
        all,
        "an empty box offers everything, in the given order"
    );
    assert_eq!(matching(&all, "AL"), v(&["Alpha", "alpine"]));
    assert_eq!(
        matching(&all, "alpha"),
        v(&["Alpha"]),
        "the typed text itself stays, as in the system's list"
    );
    assert_eq!(matching(&all, "q"), Vec::<String>::new());
    assert_eq!(
        matching(&v(&["\u{c4}1", "\u{e4}2"]), "\u{e4}"),
        v(&["\u{c4}1", "\u{e4}2"])
    );
}

#[test]
fn a_closed_list_opens_only_on_down_in_an_empty_box() {
    let mut l = list(3, 10);
    assert_eq!(l.key(Key::Down, false, true), Action::Open);
    assert_eq!(l.key(Key::Down, false, false), Action::Pass);
    for k in [Key::Up, Key::Enter, Key::Tab, Key::Escape, Key::PageDown] {
        assert_eq!(
            l.key(k, false, true),
            Action::Pass,
            "{k:?} is the box's while the list is closed"
        );
    }
}

#[test]
fn arrows_and_pages_move_and_stop_at_the_ends() {
    let mut l = list(10, 4);
    assert_eq!(l.key(Key::Down, true, false), Action::Moved);
    assert_eq!(l.selected(), Some(0));
    l.key(Key::Up, true, false);
    assert_eq!(l.selected(), Some(0), "stops at the first row");
    l.key(Key::PageDown, true, false);
    assert_eq!(
        (l.selected(), l.visible()),
        (Some(4), 1..5),
        "the highlight stays in view"
    );
    l.key(Key::PageDown, true, false);
    l.key(Key::PageDown, true, false);
    assert_eq!((l.selected(), l.visible()), (Some(9), 6..10));
    l.key(Key::PageUp, true, false);
    assert_eq!((l.selected(), l.visible()), (Some(5), 5..9));
    let mut l = list(10, 4);
    l.key(Key::Up, true, false);
    assert_eq!(
        l.selected(),
        Some(9),
        "Up from nothing starts at the last row"
    );
    let mut empty = list(0, 4);
    assert_eq!(empty.key(Key::Down, true, false), Action::Moved);
    assert_eq!(empty.selected(), None);
}

#[test]
fn enter_tab_and_escape() {
    let mut l = list(3, 10);
    assert_eq!(
        l.key(Key::Enter, true, false),
        Action::Take(None),
        "Enter with nothing highlighted goes on as typed"
    );
    assert_eq!(
        l.key(Key::Tab, true, false),
        Action::Pass,
        "Tab with nothing highlighted moves on"
    );
    assert_eq!(l.key(Key::Escape, true, false), Action::Close);
    l.key(Key::Down, true, false);
    l.key(Key::Down, true, false);
    assert_eq!(
        l.key(Key::Enter, true, false),
        Action::Take(Some("r1".into()))
    );
    assert_eq!(l.key(Key::Tab, true, false), Action::Complete("r1".into()));
}

#[test]
fn rows_that_fill_in_late_keep_the_highlight() {
    let mut l = List::default();
    l.set(v(&["a1", "a2"]), 4);
    l.key(Key::Down, true, false);
    l.key(Key::Down, true, false);
    l.refill(v(&["a0", "a1", "a2", "a3"]), 4);
    assert_eq!(
        l.key(Key::Enter, true, false),
        Action::Take(Some("a2".into())),
        "the row picked stays picked"
    );
    l.refill(v(&["b1"]), 4);
    assert_eq!(
        l.selected(),
        None,
        "gone from the rows: nothing highlighted"
    );
}

#[test]
fn the_wheel_scrolls_within_the_rows() {
    let mut l = list(10, 4);
    l.scroll(3);
    assert_eq!(l.visible(), 3..7);
    l.scroll(30);
    assert_eq!(l.visible(), 6..10);
    l.scroll(-99);
    assert_eq!(l.visible(), 0..4);
    let mut short = list(2, 4);
    short.scroll(5);
    assert_eq!(short.visible(), 0..2);
    l.select(8);
    assert_eq!(
        l.visible(),
        5..9,
        "a row the pointer reaches comes into view"
    );
}

#[test]
fn a_local_place_from_the_history_is_offered_as_its_path() {
    let row = |t: &str| history_row(t.into(), Origin::Typed);
    assert_eq!(
        row("file:///C:/Users/x%20y/Doc%C3%BAs"),
        Row {
            text: r"C:\Users\x y\Docús".into(),
            origin: Origin::Path
        }
    );
    assert_eq!(
        row("file:///D:/a%2"),
        Row {
            text: r"D:\a%2".into(),
            origin: Origin::Path
        },
        "a % that escapes nothing stays"
    );
    assert_eq!(
        row("https://example.com/a"),
        Row {
            text: "https://example.com/a".into(),
            origin: Origin::Typed
        }
    );
    assert_eq!(
        row("file://server/share/a"),
        Row {
            text: "file://server/share/a".into(),
            origin: Origin::Typed
        }
    );
    assert_eq!(
        matching(&[row("file:///C:/Users")], "C:").len(),
        1,
        "typing the drive finds it"
    );
}

#[test]
fn the_address_offers_the_historys_local_places_under_their_paths() {
    // On this machine's own history: every `file:///C:` place it holds comes back as a `C:\` row.
    let (got, places) = std::thread::spawn(|| {
        let _com = crate::com::ComInit::sta();
        let places = shell_list(&CLSID_ACLHistory, &HSTRING::new())
            .iter()
            .filter(|s| s.to_lowercase().starts_with("file:///c:"))
            .count();
        (address("C:"), places)
    })
    .join()
    .unwrap();
    let paths = got
        .iter()
        .filter(|r| r.origin == Origin::Path && r.text.to_lowercase().starts_with(r"c:\"))
        .count();
    assert!(
        paths >= places.min(MAX_ADDRESS - 50),
        "{paths} rows for {places} places: {got:?}"
    );
}

#[test]
fn the_address_offers_what_was_typed_in_explorers_address_bar() {
    // On this machine's own list; a machine without one proves nothing and passes.
    let Some(first) = crate::packaged::reg_string(TYPED_PATHS, "url1") else {
        return;
    };
    let got = std::thread::spawn(move || {
        let _com = crate::com::ComInit::sta();
        (address(&first), first)
    })
    .join()
    .unwrap();
    assert!(
        got.0.iter().any(|r| r.text.eq_ignore_ascii_case(&got.1)),
        "{:?} is not among {:?}",
        got.1,
        got.0
    );
}

#[test]
fn of_rows_that_differ_only_in_case_the_folders_own_name_stays() {
    let row = |text: &str, origin| Row {
        text: text.into(),
        origin,
    };
    let got = merge(vec![
        row(r"C:\b", Origin::Typed),
        row(r"c:\A", Origin::Typed),
        row(r"C:\a", Origin::Path),
        row(r"C:\B", Origin::Path),
    ]);
    assert_eq!(
        got,
        [row(r"C:\a", Origin::Path), row(r"C:\B", Origin::Path)]
    );
}

#[test]
fn the_folder_of_a_typed_address() {
    assert_eq!(folder_part(r"C:\Win"), r"C:\");
    assert_eq!(folder_part(r"C:\Windows\"), r"C:\Windows\");
    assert_eq!(folder_part(r"\\server\share\do"), r"\\server\share\");
    assert_eq!(folder_part("C:/x/y"), "C:/x/");
    assert_eq!(folder_part("Doc"), "");
}

#[test]
fn the_address_lists_the_typed_folder_on_a_worker() {
    let dir = std::env::temp_dir().join(format!("rexplorer-suggest-{}", std::process::id()));
    for d in ["inner", "index", "other"] {
        std::fs::create_dir_all(dir.join(d)).unwrap();
    }
    std::fs::write(dir.join("info.txt"), "x").unwrap();
    let base = dir.to_string_lossy().into_owned();
    let typed = format!(r"{base}\IN");
    // As the app calls it: on a thread of its own.
    let got = std::thread::spawn(move || {
        let _com = crate::com::ComInit::sta();
        address(&typed)
    })
    .join()
    .unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    let names: Vec<_> = got
        .iter()
        .map(|s| s.text.rsplit('\\').next().unwrap_or_default().to_string())
        .collect();
    assert_eq!(names, ["index", "info.txt", "inner"], "{got:?}");
    assert!(
        got.iter()
            .all(|s| s.text.to_lowercase().starts_with(&base.to_lowercase())
                && s.origin == Origin::Path),
        "{got:?}"
    );
    assert!(address("  ").is_empty());
}

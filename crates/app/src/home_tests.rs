use super::*;

#[test]
fn shown_rows_follow_the_cloud_switch_and_the_hidden_list() {
    let none = HashSet::new();
    let (local, unc, cloud) = (r"C:\Users\x\a.txt", r"\\srv\share\b.txt", "C7827.mp4");
    for show_cloud in [true, false] {
        assert!(
            shown(local, false, show_cloud, &none),
            "a local file always shows"
        );
        assert!(
            shown(unc, false, show_cloud, &none),
            "so does a network file"
        );
        assert_eq!(
            shown(cloud, false, show_cloud, &none),
            show_cloud,
            "a cloud recent file follows the switch"
        );
        assert_eq!(
            shown(r"C:\Users\x\s.docx", true, show_cloud, &none),
            show_cloud,
            "so does a file shared with the user"
        );
    }
    let hidden: HashSet<String> = ["c7827.mp4".to_string(), r"c:\users\x\a.txt".to_string()].into();
    assert!(
        !shown(cloud, false, true, &hidden),
        "a hidden row never shows"
    );
    assert!(
        !shown(r"C:\USERS\X\A.TXT", false, true, &hidden),
        "matched ignoring case"
    );
    assert!(shown(unc, false, true, &hidden));
}

#[test]
fn hidden_list_round_trips_ignoring_case() {
    let dir = std::env::temp_dir().join(format!("filebox-home-hidden-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("home_hidden.txt");
    let _ = std::fs::remove_file(&path);
    let mut r = Recent::load_capped(path.clone(), HIDDEN_CAP);
    assert!(hidden_keys(&mut r).is_empty(), "no file: nothing hidden");
    edit_hidden(&mut r, &["C7827.mp4".into(), r"C:\a\B.txt".into()], true);
    // Another window's view of the file.
    let mut other = Recent::load_capped(path.clone(), HIDDEN_CAP);
    assert_eq!(
        hidden_keys(&mut other),
        HashSet::from(["c7827.mp4".to_string(), r"c:\a\b.txt".to_string()])
    );
    edit_hidden(&mut other, &["c7827.MP4".into()], false);
    assert_eq!(
        hidden_keys(&mut r),
        HashSet::from([r"c:\a\b.txt".to_string()]),
        "shown again ignoring case, seen by the first"
    );
    edit_hidden(&mut r, &[r"c:\A\b.txt".into()], true);
    assert_eq!(
        std::fs::read_to_string(&path).unwrap().lines().count(),
        1,
        "hiding again does not repeat it"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn tile_key_at_screen_tiles_only() {
    let _c = ComInit::sta();
    let abs = ShellFolder::parse(std::env::temp_dir().to_str().unwrap()).unwrap().pidl;
    let entry = |index: usize, key: &str, recent: bool, pinned: bool| Entry {
        index,
        key: key.into(),
        name: String::new(),
        subtitle: String::new(),
        cells: Vec::new(),
        sort_keys: Vec::new(),
        abs: abs.clone(),
        pinned,
        recent,
        shared: false,
    };
    unsafe {
        let parent = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("STATIC"),
            PCWSTR::null(),
            WS_OVERLAPPEDWINDOW,
            0,
            0,
            1000,
            700,
            None,
            None,
            None,
            None,
        )
        .unwrap();
        let h = create(parent, 9).unwrap();
        let _ = MoveWindow(h, 0, 0, 956, 600, false);
        set_content(
            h,
            Content {
                columns: vec!["Name".into()],
                tiles: vec![entry(0, "C:/t", false, true)],
                rows: vec![entry(1, "C:/r.txt", true, false)],
            },
        );
        let l = current_layout(h, state(h).unwrap());
        let screen = |r: RECT| {
            let mut p = windows::Win32::Foundation::POINT {
                x: r.left + 10,
                y: r.top + 10,
            };
            let _ = ClientToScreen(h, &mut p);
            p
        };
        let p = screen(l.tiles[0]);
        assert_eq!(tile_key_at_screen(h, p.x, p.y), Some("C:/t".to_string()));
        let p = screen(l.rows[0]);
        assert_eq!(tile_key_at_screen(h, p.x, p.y), None);
        let _ = DestroyWindow(parent);
    }
}

#[test]
fn the_drag_image_grant_is_one_request_of_one_window() {
    let (a, b) = (
        HWND(std::ptr::without_provenance_mut(0x10)),
        HWND(std::ptr::without_provenance_mut(0x20)),
    );
    assert!(!take_drag_image_grant(a), "no drag");
    let g = grant_drag_image(a);
    assert!(!take_drag_image_grant(b), "another window's request");
    assert!(take_drag_image_grant(a));
    assert!(!take_drag_image_grant(a), "used up");
    drop(g);
    drop(grant_drag_image(a));
    assert!(!take_drag_image_grant(a), "the drag is over");
}

#[test]
fn missing_grouping_is_not_shared() {
    assert!(is_shared(Some("5")));
    assert!(!is_shared(None), "no value on this Windows build");
    assert!(!is_shared(Some("")) && !is_shared(Some("1")) && !is_shared(Some("05")));
}

#[test]
fn sort_picks_and_orders_rows() {
    // Name ascending first, Date modified and Size descending first; a click on the same column flips, the menu keeps.
    assert_eq!(
        (
            next_sort(None, 0, true),
            next_sort(None, 1, true),
            next_sort(None, 3, false)
        ),
        ((0, false), (1, true), (3, true))
    );
    assert_eq!(
        (
            next_sort(Some((1, true)), 1, true),
            next_sort(Some((1, true)), 1, false)
        ),
        ((1, false), (1, true))
    );
    assert_eq!(
        next_sort(Some((1, false)), 2, true),
        (2, false),
        "another column starts in its own direction"
    );
    assert_eq!(next_sort(None, 9, true), (9, false));
    // Per row: the name, then the sort keys of Date modified, Type and Size.
    let rows = [
        ["b10.txt", "2026/01/02:10:00:00.000", "", "900"],
        ["B2.txt", "2025/12/31:23:00:00.000", "", "10000"],
        ["a.txt", "", "", "5"],
    ];
    let sorted = |sort| {
        let mut shown = vec![0, 1, 2];
        order(&mut shown, sort, |r, c| {
            rows[r].get(c).copied().unwrap_or("")
        });
        shown
    };
    assert_eq!(sorted(None), [0, 1, 2], "the shell's order");
    assert_eq!(
        sorted(Some((0, false))),
        [2, 1, 0],
        "names in natural order, case-insensitive"
    );
    assert_eq!(
        sorted(Some((1, true))),
        [0, 1, 2],
        "newest first; no date last"
    );
    assert_eq!(sorted(Some((3, true))), [1, 0, 2], "sizes as numbers");
    assert_eq!(
        sorted(Some((7, false))),
        [0, 1, 2],
        "a column past the keys keeps the order"
    );
    assert_eq!(
        (
            column_at(&[0, 450, 633], 10),
            column_at(&[0, 450, 633], 500),
            column_at(&[0, 450, 633], 9999),
            column_at(&[5], 0)
        ),
        (Some(0), Some(1), Some(2), None)
    );
}

#[test]
fn key_select_rules() {
    let (mut sel, mut anchor) = ([false; 5], None);
    let on = |s: &[bool; 5]| (0..5).filter(|&i| s[i]).collect::<Vec<_>>();
    key_select(&mut sel, &mut anchor, 2, false, false);
    assert_eq!((on(&sel), anchor), (vec![2], Some(2)));
    key_select(&mut sel, &mut anchor, 4, false, true);
    assert_eq!((on(&sel), anchor), (vec![2, 3, 4], Some(2)));
    key_select(&mut sel, &mut anchor, 0, false, true);
    assert_eq!(on(&sel), vec![0, 1, 2]);
    key_select(&mut sel, &mut anchor, 3, true, false);
    assert_eq!(on(&sel), vec![0, 1, 2], "Ctrl alone only moves the outline");
    key_select(&mut sel, &mut anchor, 4, true, true);
    assert_eq!(on(&sel), vec![0, 1, 2, 3, 4]);
    // An anchor left from longer content (the recent list shrank) extends from the target instead.
    let mut anchor = Some(9);
    key_select(&mut sel, &mut anchor, 1, false, true);
    assert_eq!(on(&sel), vec![1]);
}

#[test]
fn subtitles_relative_to_the_profile() {
    let p = r"C:\Users\v";
    assert_eq!(
        parent_label(r"C:\Users\v\Escritorio\project\dist", p),
        r"Escritorio\project"
    );
    assert_eq!(parent_label(r"C:\Users\v\Downloads", p), "Stored locally");
    assert_eq!(
        parent_label(r"C:\Users\v\Downloads\a.txt", r"C:\Users\v\"),
        "Downloads"
    );
    assert_eq!(
        parent_label(r"C:\Users\vx\a.txt", p),
        r"C:\Users\vx",
        "a name prefix is no parent"
    );
    assert_eq!(parent_label(r"D:\x\y.txt", p), r"D:\x");
    assert_eq!(
        parent_label("::{645FF040-5081-101B-9F08-00AA002F954E}", p),
        ""
    );
    assert_eq!(parent_label("a.mp4", p), "");
    assert_eq!(
        parent_label(r"C:\Users\vé\ñ\a.txt", r"C:\Users\v"),
        r"C:\Users\vé\ñ"
    );
}

/// `layout` at 100 % text with a 17 px line.
fn layout5(width: i32, tiles: usize, rows: usize, pill_ws: &[i32], dpi: u32) -> Layout {
    layout(width, tiles, rows, pill_ws, dpi, 100, 17 * dpi as i32 / 96)
}

#[test]
fn large_text_keeps_tiles_and_whitespace_small() {
    // The audit's Home at 225 % (120 DPI, a 49 px line): 12 px padding, tiles 300 * 1.25 target, two lines tall.
    let l = layout(800, 4, 0, &[], 120, 225, 49);
    assert_eq!((l.tiles[0].left, l.title.bottom - l.title.top), (15, 73));
    assert_eq!(l.per_row, 2);
    assert_eq!(l.tiles[0].bottom - l.tiles[0].top, 20 + 98 + 5);
    // A tile's lines stay inside it, the pin slot after them.
    let [name, sub, pin] = tile_parts(l.tiles[0], 120, 49, true);
    assert!(
        name.top >= l.tiles[0].top
            && sub.bottom <= l.tiles[0].bottom
            && name.right < pin.left
            && pin.right < l.tiles[0].right
    );
}

#[test]
fn layout_wraps_tiles_and_stacks_sections() {
    // 2 * 20 padding: 916 px hold three 240 px targets, stretched to 300 each with gaps of 8.
    let l = layout5(956, 4, 2, &[80, 90, 70], 96);
    assert_eq!(
        (l.tiles[0].left, l.tiles[2].left, l.tiles[3].left),
        (20, 636, 20)
    );
    assert_eq!(l.tiles[3].top, l.tiles[0].bottom + 8);
    assert_eq!(l.pills[0].top, l.tiles[3].bottom + 20);
    assert_eq!(
        (
            l.pills[0].right - l.pills[0].left,
            l.pills[1].left,
            l.pills[2].left
        ),
        (80, 108, 206),
        "side by side, 8 apart"
    );
    assert_eq!(l.rows[0].top, l.header.bottom);
    assert_eq!(l.rows[1].bottom - l.rows[1].top, 48);
    assert_eq!(l.height, l.rows[1].bottom + 20);
    // Too narrow for one: still one per row.
    let l = layout5(200, 2, 0, &[80], 96);
    assert_eq!(
        (l.tiles[1].left, l.tiles[1].top),
        (12, l.tiles[0].bottom + 8)
    );
    assert_eq!(
        (l.tiles[0].left, l.tiles[0].right),
        (12, 188),
        "and no wider than the pane, inside its (narrow) padding"
    );
    assert_eq!(
        l.empty.bottom - l.empty.top,
        48,
        "the empty line takes a row"
    );
    assert_eq!(
        layout5(1912, 4, 2, &[80], 192).tiles[0].right
            - layout5(1912, 4, 2, &[80], 192).tiles[0].left,
        600
    );
}

#[test]
fn tiles_flow_as_wide_as_fits() {
    let per = |w, dpi| layout5(w, 9, 0, &[], dpi).per_row;
    assert_eq!([per(300, 96), per(700, 96), per(1400, 96)], [1, 2, 5]);
    assert_eq!([per(300, 144), per(700, 144), per(1400, 144)], [1, 1, 3]);
    // Every cell inside the content, none overlapping, a row's tiles on one line, and the height covers the last.
    for (w, dpi) in [(300, 96), (700, 96), (1400, 96), (700, 144), (1400, 144)] {
        let l = layout5(w, 9, 3, &[80], dpi);
        for (i, r) in l.tiles.iter().enumerate() {
            assert!(r.left >= 12 * dpi as i32 / 96 && r.bottom <= l.height);
            assert_eq!((r.top == l.tiles[0].top), i < l.per_row);
            assert_eq!(r.left == l.tiles[0].left, i % l.per_row == 0);
            assert!(l.tiles[..i].iter().all(|o| o.right <= r.left
                || o.left >= r.right
                || o.bottom <= r.top
                || o.top >= r.bottom));
        }
        assert!(l.pills[0].top >= l.tiles[8].bottom);
    }
}

#[test]
fn keys_step_across_tiles_then_rows() {
    assert_eq!(step(5, 5, 1, None, VK_DOWN), Some(0));
    assert_eq!(step(5, 5, 1, Some(0), VK_DOWN), Some(1));
    assert_eq!(step(5, 5, 1, Some(4), VK_DOWN), Some(4));
    assert_eq!(step(5, 5, 1, Some(0), VK_UP), Some(0));
    assert_eq!(step(5, 5, 1, Some(3), VK_LEFT), Some(2));
    assert_eq!(step(5, 5, 1, Some(2), VK_END), Some(4));
    assert_eq!(step(5, 5, 1, Some(2), VK_HOME), Some(0));
    assert_eq!(step(0, 0, 1, None, VK_DOWN), None);
    // No tiles at all (nothing pinned, frequent folders hidden): the first row stays put.
    assert_eq!(
        (
            step(3, 0, 3, Some(0), VK_UP),
            step(3, 0, 3, Some(0), VK_PRIOR)
        ),
        (Some(0), Some(0))
    );
    // 7 tiles in rows of 3 (0 1 2 / 3 4 5 / 6), then 2 table rows (7, 8).
    let k = |f, key| step(9, 7, 3, Some(f), key);
    assert_eq!(
        (k(1, VK_DOWN), k(4, VK_DOWN), k(5, VK_DOWN)),
        (Some(4), Some(6), Some(6)),
        "a short last row: its last tile"
    );
    assert_eq!(
        (
            k(0, VK_DOWN),
            k(4, VK_UP),
            k(1, VK_UP),
            k(2, VK_RIGHT),
            k(3, VK_LEFT)
        ),
        (Some(3), Some(1), Some(1), Some(3), Some(2))
    );
    assert_eq!(
        (
            k(6, VK_DOWN),
            k(7, VK_UP),
            k(7, VK_DOWN),
            k(8, VK_UP),
            k(8, VK_DOWN)
        ),
        (Some(7), Some(6), Some(8), Some(7), Some(8))
    );
    // The first table row goes up to the first tile of the last row of tiles.
    assert_eq!(step(9, 6, 3, Some(6), VK_UP), Some(3));
    assert_eq!(column_lefts(0, 1000, 4), [0, 450, 633, 816]);
}

static LAST: std::sync::Mutex<Vec<(u32, usize)>> = std::sync::Mutex::new(Vec::new());

unsafe extern "system" fn parent_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_NOTIFY {
        let nm = &*(lparam.0 as *const NmHome);
        LAST.lock().unwrap().push((nm.hdr.code, nm.index));
        return LRESULT(0);
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

// env: real shell/font state of this machine; gated where the machine cannot provide it.
#[test]
fn real_home_content_and_the_window() {
    let _com = ComInit::sta();
    // The real Home folder: its pinned folders become tiles (on any machine: Quick Access pins some).
    // Some Windows installs have no Home namespace; the app omits it there, and so does this test.
    let Ok(home) = ShellFolder::parse("shell:::{F874310E-B6B7-47DC-BC84-B9E6B38F5903}") else {
        return;
    };
    let items = home.enumerate().unwrap();
    // ShellItem::property_bool reads System.Home.IsPinned, a VT_BOOL, on every folder of Home.
    assert!(
        items
            .iter()
            .filter(|i| i.is_folder())
            .all(|i| i.property_bool(&IS_PINNED).is_some())
    );
    let mut c = build(&home, &items);
    assert!(!c.tiles.is_empty(), "Home has pinned folders");
    assert_eq!(
        c.columns.len(),
        6,
        "Name, Date modified, Type, Size, Activity, Status"
    );
    assert!(c.rows.iter().all(|r| r.cells.len() == 5 && r.sort_keys.len() == 5));
    for (i, e) in c.tiles.iter_mut().chain(c.rows.iter_mut()).enumerate() {
        e.index = 100 + i;
    }
    let nt = c.tiles.len();
    // The Recent pill shows the recent rows.
    let recent: Vec<usize> = c.rows.iter().filter(|r| r.recent).map(|r| r.index).collect();
    let favorites = c.rows.iter().filter(|r| r.pinned).count();
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap().into();
        let wc = WNDCLASSW {
            lpfnWndProc: Some(parent_proc),
            hInstance: hinst,
            lpszClassName: w!("FileboxHomeTestParent"),
            ..Default::default()
        };
        RegisterClassW(&wc);
        let parent = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("FileboxHomeTestParent"),
            PCWSTR::null(),
            WS_OVERLAPPEDWINDOW,
            0,
            0,
            1000,
            700,
            None,
            None,
            Some(hinst),
            None,
        )
        .unwrap();
        let h = create(parent, 9).unwrap();
        let _ = MoveWindow(h, 0, 0, 956, 600, false);
        set_theme(h, &Theme::dark());
        let reload = c.clone();
        set_content(h, c);
        assert_eq!(
            SendMessageW(h, HM_COUNTS, None, None).0 as usize,
            (nt << 16) | recent.len()
        );
        set_selection(h, &[100], Some(100));
        assert_eq!(selection(h), (vec![100], Some(100)));
        // A click on the second tile selects it and tells the parent; a double-click activates it.
        let l = current_layout(h, state(h).unwrap());
        let r = l.tiles.get(1).copied().unwrap_or(l.tiles[0]);
        let at = LPARAM((((r.top + 10) as isize) << 16) | (r.left + 10) as isize);
        LAST.lock().unwrap().clear();
        SendMessageW(h, WM_LBUTTONDOWN, Some(WPARAM(1)), Some(at));
        SendMessageW(h, WM_LBUTTONDBLCLK, Some(WPARAM(1)), Some(at));
        let want = if nt > 1 { 101 } else { 100 };
        assert_eq!(selection(h).0, vec![want]);
        assert_eq!(
            *LAST.lock().unwrap(),
            vec![(HN_SELCHANGE, 0), (HN_ACTIVATE, want)]
        );
        // Keys: End goes to the last entry, Ctrl+A is not pressed here so other keys go to the parent.
        SendMessageW(h, WM_KEYDOWN, Some(WPARAM(VK_END.0 as usize)), None);
        assert_eq!(
            selection(h).1,
            Some(recent.last().copied().unwrap_or(100 + nt - 1))
        );
        // Space selects the focused entry alone.
        let focus = state(h).unwrap().focus.unwrap();
        SendMessageW(h, WM_KEYDOWN, Some(WPARAM(VK_SPACE.0 as usize)), None);
        assert_eq!(
            state(h)
                .unwrap()
                .selected
                .iter()
                .enumerate()
                .filter(|(_, on)| **on)
                .map(|(e, _)| e)
                .collect::<Vec<_>>(),
            vec![focus]
        );
        // A letter jumps to the next entry whose name starts with it, from the entry after the focus.
        let names: Vec<String> = (0..state(h).unwrap().count())
            .map(|e| state(h).unwrap().entry(e).unwrap().name.clone())
            .collect();
        if let Some(letter) = names[0].chars().next().filter(|c| c.is_alphanumeric()) {
            let want = crate::list::find_prefix(
                names.len(),
                focus + 1,
                true,
                &letter.to_lowercase().to_string(),
                |e| names[e].clone(),
            );
            SendMessageW(
                h,
                WM_CHAR,
                Some(WPARAM(letter.to_lowercase().next().unwrap() as usize)),
                None,
            );
            assert_eq!(state(h).unwrap().focus, want);
        }
        SendMessageW(h, WM_KEYDOWN, Some(WPARAM(VK_END.0 as usize)), None);
        LAST.lock().unwrap().clear();
        SendMessageW(h, WM_KEYDOWN, Some(WPARAM(0x2E)), None);
        assert_eq!(*LAST.lock().unwrap(), vec![(HN_KEYDOWN, 0x2E)]);
        // Rename: an edit over the name; Escape cancels without a notification.
        assert!(begin_rename(h, 100));
        assert!(!state(h).unwrap().edit.is_invalid());
        LAST.lock().unwrap().clear();
        SendMessageW(h, HM_END_EDIT, Some(WPARAM(0)), None);
        assert!(state(h).unwrap().edit.is_invalid());
        assert!(LAST.lock().unwrap().is_empty());
        assert!(!begin_rename(h, 7), "no such item");
        // A click on the Favorites pill shows the favorite files.
        let s = state(h).unwrap();
        let p = current_layout(h, s).pills[1];
        let at = LPARAM((((p.top - s.scroll + 5) as isize) << 16) | (p.left + 5) as isize);
        LAST.lock().unwrap().clear();
        SendMessageW(h, WM_LBUTTONDOWN, Some(WPARAM(1)), Some(at));
        assert_eq!(filter(h), Filter::Favorites);
        assert_eq!(LAST.lock().unwrap().first(), Some(&(HN_FILTER, 1)));
        assert_eq!(
            SendMessageW(h, HM_COUNTS, None, None).0 as usize & 0xFFFF,
            favorites
        );
        // The test hook selects an entry by its name.
        let name = HSTRING::from(state(h).unwrap().content.tiles[0].name.as_str());
        let _ = SetWindowTextW(h, PCWSTR(name.as_ptr()));
        assert_eq!(SendMessageW(h, HM_SELECT_NAMED, None, None).0, 0);
        assert_eq!(selection(h).0, vec![100]);
        // A press on an entry, then the pointer moving past the drag size with the button down, starts a drag.
        let drag_with = |dx: i32, keys: usize, right: bool| {
            let l = current_layout(h, state(h).unwrap());
            let r = l.tiles[0];
            let (x, y) = (r.left + 10, r.top + 10);
            let (down, up) = if right {
                (WM_RBUTTONDOWN, WM_RBUTTONUP)
            } else {
                (WM_LBUTTONDOWN, WM_LBUTTONUP)
            };
            SendMessageW(
                h,
                down,
                Some(WPARAM(if right { 2 } else { 1 })),
                Some(LPARAM(((y as isize) << 16) | x as isize)),
            );
            LAST.lock().unwrap().clear();
            SendMessageW(
                h,
                WM_MOUSEMOVE,
                Some(WPARAM(keys)),
                Some(LPARAM(((y as isize) << 16) | (x + dx) as isize)),
            );
            SendMessageW(h, up, None, None);
            LAST.lock().unwrap().contains(&(HN_DRAG, 0))
        };
        let drag = |dx: i32, keys: usize| drag_with(dx, keys, false);
        assert!(drag(40, 1), "far with the button down");
        assert!(!drag(1, 1), "within the drag size");
        assert!(!drag(40, 0), "button up");
        // The right button drags too (the shell then shows its Copy / Move menu); a right click stays a click.
        assert!(drag_with(40, 2, true), "far with the right button down");
        assert!(!drag_with(1, 2, true), "right button within the drag size");
        // A reload between the press and the move drops the press: the entry under it may be another item now.
        let r = current_layout(h, state(h).unwrap()).tiles[0];
        let (x, y) = (r.left + 10, r.top + 10);
        SendMessageW(
            h,
            WM_LBUTTONDOWN,
            Some(WPARAM(1)),
            Some(LPARAM(((y as isize) << 16) | x as isize)),
        );
        set_content(h, reload);
        LAST.lock().unwrap().clear();
        SendMessageW(
            h,
            WM_MOUSEMOVE,
            Some(WPARAM(1)),
            Some(LPARAM(((y as isize) << 16) | (x + 40) as isize)),
        );
        assert!(!LAST.lock().unwrap().contains(&(HN_DRAG, 0)));
        assert!(state(h).unwrap().again.is_none() && state(h).unwrap().rename_at.is_none());
        DestroyWindow(parent).unwrap();
    }
}

thread_local! {
    static ACC_NOTES: std::cell::RefCell<Vec<(u32, usize)>> = const { std::cell::RefCell::new(Vec::new()) };
}

unsafe extern "system" fn acc_parent(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_NOTIFY {
        let nm = &*(lparam.0 as *const NmHome);
        ACC_NOTES.with(|n| n.borrow_mut().push((nm.hdr.code, nm.index)));
        return LRESULT(0);
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

#[test]
fn acc_index_and_part_are_inverse() {
    for nt in [0, 1, 3] {
        for e in 0..6 {
            assert_eq!(part(nt, 6, acc_index(nt, e)), Some(Part::Entry(e)));
        }
        for p in 0..3 {
            assert_eq!(part(nt, 6, nt + p), Some(Part::Pill(p)));
        }
        assert_eq!(part(nt, 6, 9), None);
    }
}

#[test]
fn up_and_down_cross_the_pills() {
    // 7 tiles in rows of 3 (0 1 2 / 3 4 5 / 6), then 2 rows (7, 8).
    assert!(to_pills(9, 7, 3, Some(6), VK_DOWN), "the last row of tiles");
    assert!(!to_pills(9, 7, 3, Some(3), VK_DOWN));
    assert!(to_pills(9, 7, 3, Some(7), VK_UP), "the first row");
    assert!(
        !to_pills(9, 7, 3, Some(8), VK_UP)
            && !to_pills(9, 7, 3, None, VK_UP)
            && !to_pills(9, 7, 3, Some(6), VK_LEFT)
    );
    assert!(
        to_pills(7, 7, 3, Some(6), VK_DOWN),
        "no rows: the pills still take the focus"
    );
    assert!(
        !to_pills(2, 0, 3, Some(0), VK_DOWN),
        "no tiles: Down stays in the rows"
    );
    assert_eq!(
        (from_pills(9, 7, 3, VK_UP), from_pills(9, 7, 3, VK_DOWN)),
        (Some(6), Some(7))
    );
    assert_eq!(
        (
            from_pills(9, 6, 3, VK_UP),
            from_pills(6, 6, 3, VK_DOWN),
            from_pills(2, 0, 3, VK_UP)
        ),
        (Some(3), None, None)
    );
}

#[test]
fn pills_by_keyboard_and_the_drag_image() {
    let _com = ComInit::sta();
    let abs = ShellFolder::parse(std::env::temp_dir().to_str().unwrap()).unwrap().pidl;
    let entry = |index: usize, recent: bool| Entry {
        index,
        key: format!("C:/{index}"),
        name: format!("e{index}"),
        subtitle: String::new(),
        cells: Vec::new(),
        sort_keys: Vec::new(),
        abs: abs.clone(),
        pinned: !recent,
        recent,
        shared: false,
    };
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap().into();
        let wc = WNDCLASSW {
            lpfnWndProc: Some(acc_parent),
            hInstance: hinst,
            lpszClassName: w!("FileboxHomePillParent"),
            ..Default::default()
        };
        RegisterClassW(&wc);
        let parent = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("FileboxHomePillParent"),
            PCWSTR::null(),
            WS_OVERLAPPEDWINDOW,
            0,
            0,
            1000,
            700,
            None,
            None,
            Some(hinst),
            None,
        )
        .unwrap();
        let h = create(parent, 9).unwrap();
        let _ = MoveWindow(h, 0, 0, 956, 600, false);
        set_content(
            h,
            Content {
                columns: vec!["Name".into()],
                tiles: vec![entry(100, false)],
                rows: vec![entry(101, true), entry(102, false)],
            },
        );
        let key = |k: VIRTUAL_KEY| SendMessageW(h, WM_KEYDOWN, Some(WPARAM(k.0 as usize)), None);
        SendMessageW(h, WM_SETFOCUS, None, None);
        assert_eq!(
            (state(h).unwrap().focus, state(h).unwrap().pill),
            (Some(0), None),
            "the focus shows on the first entry"
        );
        key(VK_DOWN);
        assert_eq!(
            state(h).unwrap().pill,
            Some(0),
            "Down from the tiles: the active pill"
        );
        key(VK_RIGHT);
        ACC_NOTES.with(|n| n.borrow_mut().clear());
        key(VK_SPACE);
        assert_eq!(filter(h), Filter::Favorites);
        assert_eq!(
            ACC_NOTES.with(|n| n.borrow().first().copied()),
            Some((HN_FILTER, 1))
        );
        assert_eq!(
            state(h).unwrap().pill,
            Some(1),
            "Space keeps the keyboard on the pill"
        );
        assert!(on_pill(h));
        ACC_NOTES.with(|n| n.borrow_mut().clear());
        key(VK_DELETE);
        assert!(
            ACC_NOTES.with(|n| n.borrow().is_empty()),
            "Delete on a pill leaves the selection alone"
        );
        key(VK_DOWN);
        assert_eq!(
            (state(h).unwrap().pill, selection(h).0),
            (None, vec![102]),
            "Down: the first row, selected"
        );
        key(VK_UP);
        assert_eq!(state(h).unwrap().pill, Some(1));
        key(VK_UP);
        assert_eq!(selection(h).0, vec![100], "Up from the pills: the tiles");
        // The drag image is a copy of the dragged entry's icon.
        let (icon, _) = crate::views::dib(40, 40).unwrap();
        state(h).unwrap().icons[0] = Some(icon);
        let mut di = windows::Win32::UI::Shell::SHDRAGIMAGE::default();
        let ask = |di: &mut windows::Win32::UI::Shell::SHDRAGIMAGE| {
            SendMessageW(
                h,
                drag_image_message(),
                None,
                Some(LPARAM(di as *mut _ as isize)),
            )
            .0
        };
        assert_eq!(ask(&mut di), 0, "no drag started from Home: not answered");
        assert!(di.hbmpDragImage.is_invalid());
        let grant = grant_drag_image(h);
        assert_eq!(ask(&mut di), 1);
        assert_eq!(
            (di.sizeDragImage.cx, di.sizeDragImage.cy, di.ptOffset.x),
            (40, 40, 20)
        );
        assert!(
            !di.hbmpDragImage.is_invalid() && di.hbmpDragImage != icon,
            "a copy: the helper deletes it"
        );
        let _ = DeleteObject(di.hbmpDragImage.into());
        assert_eq!(ask(&mut di), 0, "one answer per drag");
        drop(grant);
        set_selection(h, &[], None);
        let _grant = grant_drag_image(h);
        assert_eq!(ask(&mut di), 0, "nothing selected");
        DestroyWindow(parent).unwrap();
    }
}

#[test]
fn a_reload_under_the_keyboard_keeps_the_focus() {
    use windows::Win32::UI::Input::KeyboardAndMouse::SetFocus;
    let _com = ComInit::sta();
    let abs = ShellFolder::parse(std::env::temp_dir().to_str().unwrap()).unwrap().pidl;
    let entry = |index: usize| Entry {
        index,
        key: format!("C:/{index}"),
        name: format!("e{index}"),
        subtitle: String::new(),
        cells: Vec::new(),
        sort_keys: Vec::new(),
        abs: abs.clone(),
        pinned: true,
        recent: false,
        shared: false,
    };
    unsafe {
        let style = WS_OVERLAPPEDWINDOW;
        let parent = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("STATIC"),
            PCWSTR::null(),
            style,
            0,
            0,
            1000,
            700,
            None,
            None,
            None,
            None,
        );
        let parent = parent.unwrap();
        let h = create(parent, 9).unwrap();
        let _ = MoveWindow(h, 0, 0, 956, 600, false);
        let tiles = || vec![entry(100), entry(101), entry(102)];
        let content = || Content {
            columns: vec!["Name".into()],
            tiles: tiles(),
            rows: Vec::new(),
        };
        set_content(h, content());
        let _ = SetFocus(Some(h));
        assert_eq!(GetFocus(), h);
        // #116: a tab's catch-up reloads Home under the keyboard; the hidden list it mirrors has no focused row.
        set_content(h, content());
        set_selection(h, &[], None);
        SendMessageW(h, WM_KEYDOWN, Some(WPARAM(VK_RIGHT.0 as usize)), None);
        assert_eq!(
            selection(h).0,
            vec![101],
            "the first Right moves on from the first tile"
        );
        let _ = DestroyWindow(parent);
    }
}

#[test]
fn accessible_tiles_pills_and_rows() {
    use windows::Win32::UI::Accessibility::IAccessible;

    use crate::acc_test::*;
    let _com = ComInit::sta();
    let abs = ShellFolder::parse(std::env::temp_dir().to_str().unwrap()).unwrap().pidl;
    let entry = |index: usize, name: &str, subtitle: &str, recent: bool| Entry {
        index,
        key: format!("C:/{name}"),
        name: name.into(),
        subtitle: subtitle.into(),
        cells: if recent { vec!["x".into()] } else { Vec::new() },
        sort_keys: Vec::new(),
        abs: abs.clone(),
        pinned: false,
        recent,
        shared: false,
    };
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap().into();
        let wc = WNDCLASSW {
            lpfnWndProc: Some(acc_parent),
            hInstance: hinst,
            lpszClassName: w!("FileboxHomeAccParent"),
            ..Default::default()
        };
        RegisterClassW(&wc);
        let parent = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("FileboxHomeAccParent"),
            PCWSTR::null(),
            WS_OVERLAPPEDWINDOW,
            0,
            0,
            1000,
            700,
            None,
            None,
            Some(hinst),
            None,
        )
        .unwrap();
        let h = create(parent, 9).unwrap();
        let _ = MoveWindow(h, 0, 0, 956, 600, false);
        set_content(
            h,
            Content {
                columns: vec!["Name".into(), "Date modified".into()],
                tiles: vec![entry(100, "T0", "", false), entry(101, "T1", "Docs", false)],
                rows: vec![entry(102, "r0.txt", "", true), entry(103, "r1.txt", "", true)],
            },
        );
        let acc = object(h);
        let k = kids(&acc);
        // A tile's second line is in its name, where a screen reader reads it by default.
        let names = ["T0", "T1, Docs", "Recent", "Favorites", "Shared", "r0.txt", "r1.txt"];
        assert_eq!(k.iter().map(|k| k.name.as_str()).collect::<Vec<_>>(), names);
        // Tiles, pills and recent rows are three sets ("2 of 2", "1 of 3", ...); the scroll bar is not ours.
        let u = uia_kids(h);
        assert_eq!(
            u.iter()
                .filter(|k| names.contains(&k.0.as_str()))
                .map(|k| (k.0.as_str(), k.1, k.2))
                .collect::<Vec<_>>(),
            [
                ("T0", 1, 2),
                ("T1, Docs", 2, 2),
                ("Recent", 1, 3),
                ("Favorites", 2, 3),
                ("Shared", 3, 3),
                ("r0.txt", 1, 2),
                ("r1.txt", 2, 2)
            ]
        );
        assert_eq!(
            k.iter().map(|k| k.role).collect::<Vec<_>>(),
            [
                ROLE_SYSTEM_LISTITEM,
                ROLE_SYSTEM_LISTITEM,
                ROLE_SYSTEM_PAGETAB,
                ROLE_SYSTEM_PAGETAB,
                ROLE_SYSTEM_PAGETAB,
                ROLE_SYSTEM_LISTITEM,
                ROLE_SYSTEM_LISTITEM
            ]
        );
        assert_ne!(k[2].state & STATE_SYSTEM_SELECTED, 0);
        assert_eq!(k[3].state & STATE_SYSTEM_SELECTED, 0);
        assert_eq!(
            k[1].description, "",
            "not again as the description: NVDA would read the second line twice"
        );
        assert_eq!(k[5].description, "x");
        let want = screen(h, entry_rect(&current_layout(h, state(h).unwrap()), 2, 0));
        assert_eq!(
            (
                k[0].rect.left,
                k[0].rect.top,
                k[0].rect.right,
                k[0].rect.bottom
            ),
            (want.left, want.top, want.right, want.bottom)
        );
        let r0 = root(&acc);
        assert_eq!((r0.name.as_str(), r0.role), ("Home", ROLE_SYSTEM_LIST));
        assert_ne!(
            r0.state & windows::Win32::UI::Controls::STATE_SYSTEM_FOCUSABLE.0,
            0
        );
        let hk = hook();
        set_selection(h, &[101], Some(101));
        let sel = |acc: &IAccessible| {
            kids(acc)
                .iter()
                .map(|k| k.state & STATE_SYSTEM_SELECTED != 0)
                .collect::<Vec<_>>()
        };
        assert_eq!(&sel(&acc)[..2], [false, true]);
        assert!(hk.take().contains(&(EVENT_OBJECT_SELECTION, h, 2)));
        SendMessageW(h, WM_KEYDOWN, Some(WPARAM(VK_LEFT.0 as usize)), None);
        assert!(hk.take().contains(&(EVENT_OBJECT_SELECTION, h, 1)));
        // A row's id counts the tiles and the three pills before it.
        set_selection(h, &[102], Some(102));
        assert!(hk.take().contains(&(EVENT_OBJECT_SELECTION, h, 6)));
        assert_eq!(&sel(&acc)[5..], [true, false]);
        drop(hk);
        ACC_NOTES.with(|n| n.borrow_mut().clear());
        invoke(&acc, 2).unwrap();
        assert_eq!(ACC_NOTES.with(|n| n.borrow().clone()), [(HN_ACTIVATE, 101)]);
        ACC_NOTES.with(|n| n.borrow_mut().clear());
        let hk = hook();
        invoke(&acc, 4).unwrap();
        assert_eq!(
            ACC_NOTES.with(|n| n.borrow().clone()),
            [(HN_FILTER, 1), (HN_SELCHANGE, 0)]
        );
        assert_eq!(filter(h), Filter::Favorites);
        assert_eq!(kids(&acc).len(), 5);
        assert!(hk.take().contains(&(EVENT_OBJECT_REORDER, h, 0)));
        drop(hk);
        DestroyWindow(parent).unwrap();
        assert_eq!(
            acc.accChildCount().unwrap_err().code(),
            windows::Win32::Foundation::CO_E_OBJNOTCONNECTED
        );
    }
}

#[test]
fn home_icon_key_uses_raw_monitor_pixels_not_text_dpi() {
    assert_eq!(home_icon_sizes(96), (40, 20));
    assert_eq!(home_icon_sizes(120), (50, 25));
    assert_eq!(home_icon_sizes(144), (60, 30));
    // 96 DPI at 125% text and 120 DPI at 100% text have equal text DPI,
    // but the bitmap request is different and cannot reuse an old-size icon.
    assert_ne!(home_icon_sizes(96), home_icon_sizes(120));
}

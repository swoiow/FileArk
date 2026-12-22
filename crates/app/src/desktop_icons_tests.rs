use super::*;

#[test]
#[ignore = "opens a window: run through scripts\\headless.ps1"]
fn send_to_zip_is_selected_and_renamed() {
    let dir = std::env::temp_dir().join(format!("rexplorer-desk-zip-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.txt"), "x").unwrap();
    let armed = std::time::SystemTime::now();
    std::fs::write(dir.join("a.zip"), b"PK").unwrap();
    let (sel, edit, zip) = unsafe {
        let _com = ComInit::ole();
        let _ = InitCommonControlsEx(&INITCOMMONCONTROLSEX {
            dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_LISTVIEW_CLASSES,
        });
        let style = WS_POPUP | WS_VISIBLE | WINDOW_STYLE(LVS_ICON | LVS_EDITLABELS);
        let list = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            WC_LISTVIEWW,
            PCWSTR::null(),
            style,
            0,
            0,
            400,
            300,
            None,
            None,
            None,
            None,
        )
        .unwrap();
        let items = ShellFolder::parse(&dir.display().to_string()).unwrap().enumerate().unwrap();
        for (i, it) in items.iter().enumerate() {
            let mut text: Vec<u16> =
                it.parsing_name().encode_utf16().chain(std::iter::once(0)).collect();
            let lv = LVITEMW {
                mask: LVIF_TEXT,
                iItem: i as i32,
                pszText: windows::core::PWSTR(text.as_mut_ptr()),
                ..Default::default()
            };
            SendMessageW(
                list,
                LVM_INSERTITEMW,
                None,
                Some(LPARAM(&lv as *const _ as isize)),
            );
        }
        // The user's selection before the menu: the text file.
        let zip = items.iter().position(|it| it.parsing_name().ends_with("a.zip"));
        crate::list::set_item_state(list, 1 - zip.unwrap(), LVIS_SELECTED, LVIS_SELECTED);
        STATE.with(|s| {
            *s.borrow_mut() = Some(Desk {
                list,
                items,
                keys: Vec::new(),
                cells: Vec::new(),
                _watches: Vec::new(),
                last_saved: String::new(),
            })
        });
        ZIP.set(Some(armed));
        select_sent_zip(list);
        let out = (selected(list), editing(list), zip);
        let _ = DestroyWindow(list);
        out
    };
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(
        (sel, edit),
        (vec![zip.unwrap()], true),
        "the zip alone selected, its name being edited"
    );
}

fn rect(l: i32, t: i32, r: i32, b: i32) -> RECT {
    RECT {
        left: l,
        top: t,
        right: r,
        bottom: b,
    }
}

fn keys(n: usize) -> Vec<String> {
    (0..n).map(|i| ((b'a' + i as u8) as char).to_string()).collect()
}

#[test]
fn safety_no_hooks_parenting_or_input() {
    let src = include_str!("desktop_icons.rs");
    for bad in [
        concat!("SetPar", "ent("),
        concat!("SetWindows", "HookEx"),
        concat!("Send", "Input"),
        concat!("keybd", "_event"),
        concat!("mouse", "_event"),
        concat!("SPI_", "SET"),
        concat!("RegSet", "Value"),
        concat!("RegCreate", "Key"),
    ] {
        assert!(!src.contains(bad), "{bad}");
    }
    // Nor joins Explorer's input queue, subclasses or restyles a window it does not own, turns topmost or takes the foreground.
    for bad in [
        concat!("AttachThread", "Input"),
        concat!("SetWindow", "Long"),
        concat!("HWND_", "TOPMOST"),
        concat!("SetForeground", "Window"),
    ] {
        assert!(!src.contains(bad), "{bad}");
    }
}

#[test]
fn view_rect_stays_off_full_screen() {
    let (work, mon) = (rect(0, 0, 1920, 1040), rect(0, 0, 1920, 1080));
    assert_eq!(view_rect(work, mon), work);
    // Auto-hide taskbar: the work area is the whole monitor.
    assert_eq!(view_rect(mon, mon), rect(0, 0, 1920, 1079));
}

#[test]
fn insert_after_never_goes_topmost_or_over_apps() {
    let h = |n: usize| HWND(n as *mut c_void);
    let ours = h(9);
    assert_eq!(insert_after(Some((h(1), false)), ours, false), Some(h(1)));
    assert_eq!(insert_after(Some((h(1), false)), ours, true), Some(h(1)));
    assert_eq!(insert_after(Some((ours, false)), ours, true), None);
    // A topmost window right above the host, or no host: a shown view stays put, a new one goes to the bottom.
    assert_eq!(insert_after(Some((h(1), true)), ours, true), None);
    assert_eq!(
        insert_after(Some((h(1), true)), ours, false),
        Some(HWND_BOTTOM)
    );
    assert_eq!(insert_after(None, ours, true), None);
    assert_eq!(insert_after(None, ours, false), Some(HWND_BOTTOM));
}

#[test]
fn grid_dims_fit_and_floor() {
    assert_eq!(grid_dims(rect(0, 0, 1920, 1040), (75, 100)), (25, 10));
    assert_eq!(grid_dims(rect(0, 0, 10, 10), (75, 100)), (1, 1));
}

#[test]
fn snap_and_cell_origin_agree() {
    let (area, sp, dims) = (rect(10, 20, 410, 320), (100, 100), (4, 3));
    for c in 0..4 {
        for r in 0..3 {
            assert_eq!(snap(cell_origin((c, r), area, sp), area, sp, dims), (c, r));
        }
    }
    let mid = 10 + 150;
    assert_eq!(snap(POINT { x: mid - 1, y: 20 }, area, sp, dims).0, 1);
    assert_eq!(snap(POINT { x: mid, y: 20 }, area, sp, dims).0, 2);
    assert_eq!(snap(POINT { x: -500, y: -500 }, area, sp, dims), (0, 0));
    assert_eq!(snap(POINT { x: 99999, y: 99999 }, area, sp, dims), (3, 2));
}

#[test]
fn arrange_fills_columns_first() {
    assert_eq!(
        arrange(&keys(5), &HashMap::new(), (3, 2)),
        [(0, 0), (0, 1), (1, 0), (1, 1), (2, 0)]
    );
}

#[test]
fn arrange_keeps_saved_and_fills_gaps() {
    let saved = HashMap::from([("b".to_string(), (2, 1))]);
    assert_eq!(arrange(&keys(3), &saved, (3, 2)), [(0, 0), (2, 1), (0, 1)]);
}

#[test]
fn arrange_replaces_out_of_bounds_and_duplicates() {
    let out = HashMap::from([("a".to_string(), (9, 9))]);
    assert_eq!(arrange(&keys(1), &out, (3, 2)), [(0, 0)]);
    let dup = HashMap::from([("a".to_string(), (1, 1)), ("b".to_string(), (1, 1))]);
    assert_eq!(arrange(&keys(2), &dup, (3, 2)), [(1, 1), (0, 0)]);
}

#[test]
fn arrange_overflows_to_the_right() {
    assert_eq!(arrange(&keys(7), &HashMap::new(), (3, 2))[6], (3, 0));
}

#[test]
fn move_cells_shifts_and_avoids_taken() {
    let cells = [(0, 0), (0, 1), (1, 0)];
    assert_eq!(
        move_cells(&cells, &[0, 1], (1, 0), (3, 2)),
        [(0, 0), (1, 1), (1, 0)]
    );
}

#[test]
fn move_cells_clamps_at_edges() {
    assert_eq!(move_cells(&[(2, 1)], &[0], (5, 5), (3, 2)), [(2, 1)]);
    assert_eq!(move_cells(&[(2, 1)], &[0], (-9, -9), (3, 2)), [(0, 0)]);
}

#[test]
fn positions_round_trip() {
    let items: Vec<(String, Pos)> = [
        r"c:\users\x\desktop\a b.txt",
        r"c:\users\public\desktop\ñ.lnk",
        "::{645ff040-5081-101b-9f08-00aa002f954e}",
        r"\\server\share\f",
    ]
    .iter()
    .enumerate()
    .map(|(i, k)| (k.to_string(), (i as u32, 2 * i as u32)))
    .collect();
    assert_eq!(
        parse_positions(&format_positions(&items)),
        items.iter().cloned().collect()
    );
    assert_eq!(parse_positions("0\t1\tC:\\A\n").get(r"c:\a"), Some(&(0, 1)));
}

#[test]
fn parse_positions_skips_garbage() {
    for bad in [
        "x",
        "1\t2",
        "-1\t2\tc:\\a",
        "1\t2\t",
        "99999\t1\ta",
        "1\t2\ta\u{7}",
        "# c\t1\tz",
    ] {
        assert!(parse_positions(bad).is_empty(), "{bad:?}");
    }
    assert_eq!(parse_positions("1\t2\tC:\\A\r").get(r"c:\a"), Some(&(1, 2)));
    assert_eq!(
        parse_positions("1\t2\ta\n3\t4\ta\n").get("a"),
        Some(&(1, 2))
    );
    assert!(parse_positions(&"1\t2\ta\n".repeat(200_000)).is_empty());
}

#[test]
fn shows_on_desktop_rules() {
    let d = [r"c:\users\x\desktop".to_string(), r"c:\users\public\desktop".to_string()];
    let bin = "::{645FF040-5081-101B-9F08-00AA002F954E}";
    assert!(shows_on_desktop(bin, false, false, None, &d));
    assert!(!shows_on_desktop(bin, false, false, Some(1), &d));
    assert!(shows_on_desktop(bin, false, false, Some(0), &d));
    let pc = "::{20D04FE0-3AEA-1069-A2D8-08002B30309D}";
    assert!(!shows_on_desktop(pc, false, false, None, &d));
    assert!(shows_on_desktop(pc, false, false, Some(0), &d));
    assert!(!shows_on_desktop(pc, false, false, Some(1), &d));
    for other in [
        "::{59031a47-3f72-44a7-89c5-5595fe6b30ee}",
        "::{F02C1A0D-BE21-4350-88B0-7367FC96EF3C}",
        "::{5399E694-6CE5-4D6C-8FCE-1D8870FDCBA0}",
    ] {
        assert!(
            !shows_on_desktop(other, false, false, None, &d)
                && shows_on_desktop(other, false, false, Some(0), &d),
            "{other}"
        );
    }
    assert!(!shows_on_desktop(
        "::{031E4825-7B94-4dc3-B131-E946B44C8DD5}",
        false,
        false,
        Some(0),
        &d
    ));
    assert!(shows_on_desktop(
        &pc.to_lowercase(),
        false,
        false,
        Some(0),
        &d
    ));
    assert!(!shows_on_desktop(
        r"C:\Users\x\Desktop\h.txt",
        true,
        false,
        None,
        &d
    ));
    assert!(shows_on_desktop(
        r"C:\Users\x\Desktop\h.txt",
        true,
        true,
        None,
        &d
    ));
    assert!(!shows_on_desktop(
        r"C:\Users\x\Desktop\DESKTOP.INI",
        false,
        true,
        None,
        &d
    ));
    assert!(shows_on_desktop(
        r"C:\Users\x\Desktop\a.txt",
        false,
        false,
        None,
        &d
    ));
    assert!(shows_on_desktop(
        r"C:\Users\Public\Desktop\a.lnk",
        false,
        false,
        None,
        &d
    ));
    for other in [
        r"C:\Users\x\Downloads",
        r"C:\Users\x\Desktop",
        r"C:\Users\x",
        r"C:\Users\x\CrossDevice\phone",
        r"C:\Users\x\Desktop\sub\a.txt",
    ] {
        assert!(!shows_on_desktop(other, false, true, None, &d), "{other}");
    }
}

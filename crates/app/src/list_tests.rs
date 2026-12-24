use super::*;

#[test]
fn long_names_keep_the_extension_and_the_last_four_characters() {
    let fits = |s: &str| s.chars().count() <= 12;
    assert_eq!(
        fit_filename("project-2345.txt", fits).as_deref(),
        Some("pro\u{2026}2345.txt")
    );
    assert_eq!(fit_filename(".profile", fits), None);
    assert_eq!(fit_filename("short.txt", fits), None);
    assert_eq!(
        fit_filename("abcd-1234.extension", fits).as_deref(),
        Some("\u{2026}4.extension")
    );
    assert!(fit_filename("مجلد-12345678.pdf", fits).is_some_and(|s| s.ends_with("5678.pdf")));
}

#[test]
fn folder_paths_keep_their_end() {
    let fits = |n: usize| move |s: &str| s.chars().count() <= n;
    let p = r"C:\Users\me\Project\Atlas";
    assert_eq!(fit_path(p, fits(80)), p, "fits whole");
    assert_eq!(
        fit_path(p, fits(19)),
        "\u{2026}\\me\\Project\\Atlas",
        "the most whole folders first"
    );
    assert_eq!(
        fit_path(p, fits(21)),
        "C:\\\u{2026}\\me\\Project\\Atlas",
        "then the root, when it fits too"
    );
    assert_eq!(fit_path(p, fits(16)), "\u{2026}\\Project\\Atlas");
    assert_eq!(fit_path(p, fits(8)), "\u{2026}\\Atlas");
    assert_eq!(fit_path(p, fits(4)), "\u{2026}las", "the last folder's end");
    // Two copies in different folders stay apart.
    assert_ne!(
        fit_path(r"C:\Users\me\Project\Atlas", fits(10)),
        fit_path(r"C:\Users\me\Project\Exports", fits(10))
    );
    // Arabic names keep whole characters.
    assert_eq!(fit_path("C:\\مجلد\\ملفات", fits(7)), "\u{2026}\\ملفات");
    assert_eq!(fit_path("", fits(0)), "");
}

#[test]
fn folding_a_group_moves_the_focus_to_the_next_open_one() {
    let groups: Vec<(String, usize)> = [("A", 0), ("B", 3), ("C", 5), ("D", 9)]
        .iter()
        .map(|&(l, r)| (l.to_string(), r))
        .collect();
    let folded =
        |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<std::collections::HashSet<String>>();
    assert_eq!(
        [
            group_span(&groups, 12, 0),
            group_span(&groups, 12, 3),
            group_span(&groups, 12, 4)
        ],
        [0..3, 9..12, 0..0]
    );
    assert_eq!(next_open_row(&groups, &folded(&["A"]), 0), Some(3));
    assert_eq!(
        next_open_row(&groups, &folded(&["A", "B"]), 0),
        Some(5),
        "a folded group is skipped"
    );
    assert_eq!(
        next_open_row(&groups, &folded(&["A", "B", "C", "D"]), 0),
        None
    );
    assert_eq!(
        next_open_row(&groups, &folded(&[]), 3),
        None,
        "none after the last"
    );
    // A reload while the group's menu was open put a new group first: the menu's pick finds its group by label.
    let reloaded = [("New".to_string(), 0), ("A".to_string(), 1), ("B".to_string(), 4)];
    assert_eq!(group_named(&reloaded, "A"), Some(1));
    assert_eq!(group_named(&reloaded, "Gone"), None);
}

#[test]
fn open_file_location_is_for_one_file_that_is_not_a_shortcut() {
    assert!(
        offers_location(1, r"C:\docs\a.txt", false, false),
        "a search result"
    );
    assert!(
        offers_location(1, r"C:\docs\sub", true, false),
        "a folder found by a search"
    );
    assert!(
        offers_location(1, r"\\srv\share\a.txt", false, true),
        "a recent file"
    );
    assert!(
        !offers_location(2, r"C:\docs\a.txt", false, false),
        "several items"
    );
    assert!(
        !offers_location(1, r"C:\docs\a.LNK", false, false),
        "the shell has its own entry for a shortcut"
    );
    assert!(
        !offers_location(1, r"C:\docs\sub", true, true),
        "a folder of Home opens as it is"
    );
    assert!(!offers_location(1, "C:\\", false, false), "no parent");
    assert!(
        !offers_location(1, "::{645FF040-5081-101B-9F08-00AA002F954E}", false, true),
        "not a file system item"
    );
    let rar = std::env::temp_dir().join(format!("filebox-location-{}.rar", std::process::id()));
    std::fs::write(&rar, b"x").unwrap();
    let inside = format!("{}\\inner\\a.txt", rar.display());
    assert!(
        !offers_location(1, &inside, false, false),
        "a member of an archive found by a search"
    );
    assert!(
        offers_location(1, &rar.display().to_string(), false, false),
        "the archive itself"
    );
    let _ = std::fs::remove_file(&rar);
}

#[test]
fn restore_all_takes_every_item_of_the_bin_with_those_a_filter_holds_back() {
    let _com = ComInit::mta();
    let dir = std::env::temp_dir().join(format!("filebox-restore-all-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for n in ["a.txt", "b.md", "c.md"] {
        std::fs::write(dir.join(n), b"x").unwrap();
    }
    let items = ShellFolder::parse(&dir.display().to_string()).unwrap().enumerate().unwrap();
    let (shown, held) = items.split_at(1);
    assert_eq!(
        restore_all_items(RECYCLE_BIN, shown, held).len(),
        3,
        "a filter on: the held items too"
    );
    assert_eq!(
        restore_all_items(&RECYCLE_BIN.to_lowercase(), &[], held).len(),
        2,
        "every row filtered out: still offered"
    );
    assert!(
        restore_all_items(RECYCLE_BIN, &[], &[]).is_empty(),
        "an empty bin"
    );
    assert!(
        restore_all_items("C:/Users/u/Documents", shown, held).is_empty(),
        "another folder"
    );
    assert!(restore_all_items("::{20D04FE0-3AEA-1069-A2D8-08002B30309D}", shown, held).is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_tip_finds_type_size_and_date_by_property_in_a_zip_too() {
    let _com = ComInit::sta();
    let dir = std::env::temp_dir().join(format!("filebox-tip-columns-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // An empty .zip: the end-of-central-directory record alone.
    let zip = dir.join("e.zip");
    std::fs::write(&zip, [b"PK\x05\x06".as_slice(), &[0u8; 18]].concat()).unwrap();
    let fs = tip_columns(&ShellFolder::parse(&dir.display().to_string()).unwrap());
    let zipped = tip_columns(&ShellFolder::parse(&zip.display().to_string()).unwrap());
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(
        fs,
        [Some(2), Some(1), Some(3)],
        "a file system folder: Type, Size, Date modified"
    );
    // Windows 11's ZIP folder: 1 Type, 2 Compressed size, 3 Password protected, 5 Size, 7 Date modified (measured).
    assert!(
        zipped.iter().all(Option::is_some) && zipped[1] != Some(2) && zipped[2] != Some(3),
        "{zipped:?}"
    );
}

#[test]
fn a_long_filter_value_is_cut_in_the_middle_of_its_menu_entry() {
    assert_eq!(value_entry("Text Document"), "Text Document");
    assert_eq!(value_entry("R&D"), "R&&D");
    let long = format!("{}{}", "a".repeat(150), "z".repeat(149));
    let e = value_entry(&long);
    assert_eq!(e.chars().count(), 60, "{e}");
    assert!(e.starts_with("aaa") && e.ends_with("zzz") && e.contains('\u{2026}'));
    assert_eq!(
        value_entry(&"é".repeat(60)),
        "é".repeat(60),
        "60 characters fit, whatever their bytes"
    );
}

#[test]
fn a_folder_in_the_recycle_bin_offers_no_tab_or_window() {
    let v = |n: &[&str]| Some(n.iter().map(|s| s.to_string()).collect::<Vec<_>>());
    assert_eq!(openable_folders(v(&[r"C:\a", r"C:\b"])).len(), 2);
    assert!(openable_folders(v(&[r"C:\$Recycle.Bin\S-1-5-21-1-2-3-1001\$RAB12CD"])).is_empty());
    assert!(
        openable_folders(v(&[r"C:\a", r"D:\$RECYCLE.BIN\S-1-5-21-1-2-3-1001\$R1"])).is_empty(),
        "one bin item in the selection"
    );
    assert!(openable_folders(v(&[""])).is_empty() && openable_folders(None).is_empty());
}

#[test]
fn a_folders_menu_offers_a_tab_and_for_one_folder_a_window() {
    assert_eq!(
        folder_entries(0),
        (false, false),
        "a file, or a mix, or nothing"
    );
    assert_eq!(folder_entries(1), (true, true));
    assert_eq!(folder_entries(2), (true, false));
    assert_eq!(folder_entries(40), (true, false));
    assert_eq!(MAX_TABS, 15, "Explorer's limit");
}

#[test]
fn a_tip_has_the_name_only_when_cut_off_then_one_titled_line_per_value() {
    let fields = [
        ("Type".to_string(), "Text Document".to_string()),
        ("Size".to_string(), String::new()),
        ("Date modified".to_string(), "1/2/2026".to_string()),
    ];
    assert_eq!(
        tip_text(None, &fields),
        "Type: Text Document\nDate modified: 1/2/2026"
    );
    assert_eq!(
        tip_text(Some("a long name.txt"), &fields),
        "a long name.txt\nType: Text Document\nDate modified: 1/2/2026"
    );
    assert_eq!(tip_text(None, &[]), "", "an invalid row has no tip");
}

#[test]
fn a_rename_commit_follows_the_item_not_the_row() {
    let rows = |names: &'static [&'static str]| move |i: usize| names.get(i).map(|s| s.to_string());
    assert_eq!(
        edit_row(
            r"C:\b\x.txt",
            1,
            3,
            rows(&[r"C:\b\a", r"C:\b\x.txt", r"C:\b\z"])
        ),
        Some(1)
    );
    assert_eq!(
        edit_row(
            r"C:\b\x.txt",
            1,
            3,
            rows(&[r"C:\b\new", r"C:\b\a", r"C:\b\x.txt"])
        ),
        Some(2),
        "moved"
    );
    // The window went Back to another folder: its row 1 is someone else's file.
    assert_eq!(
        edit_row(
            r"C:\b\x.txt",
            1,
            3,
            rows(&[r"C:\a\1", r"C:\a\2", r"C:\a\3"])
        ),
        None
    );
    assert_eq!(edit_row(r"C:\b\x.txt", 5, 0, rows(&[])), None);
    assert_eq!(
        edit_row("", 1, 3, rows(&[r"C:\b\a", "", r"C:\b\z"])),
        None,
        "an empty name matches nothing"
    );
}

#[test]
fn typed_stem_drops_only_the_items_own_extension() {
    assert_eq!(typed_stem("new.txt", ".txt"), "new");
    assert_eq!(typed_stem("new.TXT", ".txt"), "new", "case aside");
    assert_eq!(
        typed_stem("v1.2", ".txt"),
        "v1.2",
        "another dot is part of the stem"
    );
    assert_eq!(
        typed_stem("new.jpg", ".txt"),
        "new.jpg",
        "not the item's extension"
    );
    assert_eq!(
        typed_stem("new.txt", ""),
        "new.txt",
        "a folder, or a hidden extension"
    );
    assert_eq!(typed_stem(".txt", ".txt"), ".txt", "never an empty stem");
    assert_eq!(typed_stem("é", ".txt"), "é");
}

#[test]
fn after_a_delete_the_next_row_takes_the_selection() {
    assert_eq!(
        row_after_delete(2, 5),
        Some(2),
        "the row that moved up into the deleted one's place"
    );
    assert_eq!(
        row_after_delete(4, 4),
        Some(3),
        "the last row was deleted: the new last row"
    );
    assert_eq!(row_after_delete(9, 3), Some(2));
    assert_eq!(row_after_delete(0, 0), None, "nothing left");
}

#[test]
fn new_shortcuts_lists_only_lnk_files_made_since() {
    let dir = std::env::temp_dir().join(format!("filebox-newlnk-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("Old.lnk"), b"x").unwrap();
    std::fs::write(dir.join("a.txt"), b"x").unwrap();
    let d = dir.to_string_lossy().into_owned();
    let before = shortcut_names(&d);
    assert_eq!(before.len(), 1);
    std::fs::write(dir.join("a.txt - Shortcut.lnk"), b"x").unwrap();
    std::fs::write(dir.join("b.txt"), b"x").unwrap();
    assert_eq!(
        new_shortcuts(&d, &before),
        [dir.join("a.txt - Shortcut.lnk").to_string_lossy().into_owned()]
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_drop_that_did_nothing_records_nothing() {
    use windows::Win32::System::Ole::{DROPEFFECT_COPY, DROPEFFECT_MOVE, DROPEFFECT_NONE};
    let dir = std::env::temp_dir().join(format!("filebox-dropentry-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("dst")).unwrap();
    std::fs::write(dir.join("a.txt"), b"x").unwrap();
    let plan = || {
        undo::plan_transfer(
            &[dir.join("a.txt").to_string_lossy().into_owned()],
            &dir.join("dst").to_string_lossy(),
        )
    };
    assert_eq!(plan().len(), 1);
    assert_eq!(
        drop_entry(DROPEFFECT_NONE, plan(), Vec::new),
        Op::Transfer(Vec::new())
    );
    for e in [DROPEFFECT_COPY, DROPEFFECT_MOVE] {
        assert_eq!(
            drop_entry(e, plan(), Vec::new),
            Op::Transfer(plan()),
            "{e:?}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn only_archive_extractions_in_temp_skip_undo() {
    let t = r"c:\users\u\appdata\local\temp\";
    assert!(extracted_for_transfer(
        r"c:\users\u\appdata\local\temp\temp1_photos.zip\a.jpg",
        t
    ));
    assert!(extracted_for_transfer(
        r"c:\users\u\appdata\local\temp\temp12_x.zip\d\b.txt",
        t
    ));
    assert!(extracted_for_transfer(
        r"c:\users\u\appdata\local\temp\filebox-archive\a.txt",
        t
    ));
    assert!(extracted_for_transfer(
        r"c:\users\u\appdata\local\temp\filebox-show-42\a.txt",
        t
    ));
    assert!(extracted_for_transfer(
        r"c:\users\u\appdata\local\temp\filebox-sftp-42-0123456789abcdef\sftp-copy-0\a.txt",
        t
    ));
    assert!(
        !extracted_for_transfer(r"c:\users\u\appdata\local\temp\work\a.txt", t),
        "an ordinary folder in %TEMP%"
    );
    assert!(!extracted_for_transfer(
        r"c:\users\u\appdata\local\temp\template_x\a.txt",
        t
    ));
    assert!(!extracted_for_transfer(
        r"c:\users\u\appdata\local\temp\temp_\a.txt",
        t
    ));
    assert!(
        !extracted_for_transfer(r"d:\data\temp1_a.zip\a.txt", t),
        "outside %TEMP%"
    );
    assert!(!extracted_for_transfer(
        r"c:\users\u\appdata\local\tempx\temp1_a.zip\a.txt",
        r"c:\users\u\appdata\local\temp"
    ));
}

#[test]
fn the_filter_zone_is_the_last_20_px_of_a_column_of_48_or_more() {
    assert_eq!(filter_zone(100, 300, 96), Some((280, 300)));
    assert_eq!(
        filter_zone(100, 148, 96),
        Some((128, 148)),
        "48 px is wide enough"
    );
    assert_eq!(filter_zone(100, 147, 96), None, "47 is not");
    // At 150 % the zone and the least width scale.
    assert_eq!(filter_zone(0, 200, 144), Some((170, 200)));
    assert_eq!(filter_zone(0, 71, 144), None);
    // A mirrored header counts its x from the right: its item rectangles are plain left-to-right ranges of that
    // axis, and the zone is at the end of the range all the same.
    assert_eq!(filter_zone(0, 120, 96), Some((100, 120)));
}

#[test]
fn a_chevron_click_zone_spans_the_header_height() {
    let r = RECT {
        left: 0,
        top: 40,
        right: 725,
        bottom: 66,
    };
    let spacing = crate::layout::GroupHeaderSpacing::new(96, 96);
    let plan = group_plan(spacing, r, 18);
    let z = plan.hit.unwrap();
    let chevron = plan.chevron.unwrap();
    assert_eq!((z.y, z.bottom(), z.x), (40, 66, 0));
    assert!(z.right() > chevron.right() && chevron.x > 0);
    assert_eq!(plan.label.x, z.right());
    let scaled = group_plan(crate::layout::GroupHeaderSpacing::new(96, 192), r, 36);
    assert_eq!(scaled.hit.unwrap().right(), scaled.label.x);
    assert!(scaled.hit.unwrap().right() > 2 * chevron.right() - 2);
}

#[test]
fn a_filter_value_toggles_in_the_labels() {
    let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    assert_eq!(toggled_label(&[], "A"), ["A"]);
    assert_eq!(toggled_label(&s(&["A"]), "B"), ["A", "B"]);
    assert_eq!(toggled_label(&s(&["A", "B"]), "A"), ["B"]);
    assert!(
        toggled_label(&s(&["A"]), "A").is_empty(),
        "the last one off: no filter"
    );
}

#[test]
fn header_hot_slot() {
    use windows::Win32::UI::Controls::{HHT_NOWHERE, HHT_ONDIVIDER, HHT_ONHEADER};
    assert_eq!(hot_slot(HHT_ONHEADER.0, 0), 1);
    assert_eq!(hot_slot(HHT_ONDIVIDER.0, 2), 3);
    assert_eq!(hot_slot(HHT_NOWHERE.0, -1), 0, "right of the last column");
    assert_eq!(hot_slot(HHT_ONHEADER.0, -1), 0);
}

unsafe extern "system" fn rename_parent(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_NOTIFY && (*(lparam.0 as *const NMHDR)).code == LVN_BEGINLABELEDITW {
        select_stem_later((*(lparam.0 as *const NMHDR)).hwndFrom, 6);
        return LRESULT(0);
    }
    // A virtual list, as the real one: the row's text comes from here.
    if msg == WM_NOTIFY && (*(lparam.0 as *const NMHDR)).code == LVN_GETDISPINFOW {
        let di = &mut *(lparam.0 as *mut NMLVDISPINFOW);
        if di.item.mask.contains(LVIF_TEXT) {
            copy_text("report.txt", di.item.pszText, di.item.cchTextMax);
        }
        return LRESULT(0);
    }
    // What on_notify would take for a right click on the list itself.
    if msg == WM_NOTIFY
        && (*(lparam.0 as *const NMHDR)).code == NM_RCLICK
        && GetParent((*(lparam.0 as *const NMHDR)).hwndFrom) == Ok(hwnd)
    {
        LIST_RCLICKS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

/// A hidden parent with a virtual report-view ListView (one column, one row) in it.
unsafe fn test_list(class: PCWSTR) -> (HWND, HWND) {
    let hinst = GetModuleHandleW(None).unwrap().into();
    let wc = WNDCLASSW {
        lpfnWndProc: Some(rename_parent),
        hInstance: hinst,
        lpszClassName: class,
        ..Default::default()
    };
    RegisterClassW(&wc);
    let parent = CreateWindowExW(
        WINDOW_EX_STYLE(0),
        class,
        PCWSTR::null(),
        WS_OVERLAPPEDWINDOW,
        0,
        0,
        400,
        300,
        None,
        None,
        Some(hinst),
        None,
    )
    .unwrap();
    let style = WS_CHILD | WS_VISIBLE | WINDOW_STYLE(LVS_REPORT | LVS_EDITLABELS | LVS_OWNERDATA);
    let list = CreateWindowExW(
        WINDOW_EX_STYLE(0),
        WC_LISTVIEWW,
        PCWSTR::null(),
        style,
        0,
        0,
        400,
        300,
        Some(parent),
        None,
        Some(hinst),
        None,
    )
    .unwrap();
    let col = LVCOLUMNW {
        mask: LVCF_WIDTH,
        cx: 200,
        ..Default::default()
    };
    SendMessageW(
        list,
        LVM_INSERTCOLUMNW,
        Some(WPARAM(0)),
        Some(LPARAM(&col as *const _ as isize)),
    );
    SendMessageW(list, LVM_SETITEMCOUNT, Some(WPARAM(1)), None);
    (parent, list)
}

static HEADER_MENUS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static LIST_RCLICKS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

unsafe extern "system" fn count_header_menus(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _: usize,
    _: usize,
) -> LRESULT {
    if msg == WM_CONTEXTMENU && wparam.0 == SendMessageW(hwnd, LVM_GETHEADER, None, None).0 as usize
    {
        HEADER_MENUS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        return LRESULT(0);
    }
    DefSubclassProc(hwnd, msg, wparam, lparam)
}

/// The column chooser hangs on this: a right click on the header reaches the list once, as WM_CONTEXTMENU.
#[test]
fn header_right_click_reaches_the_list_as_a_context_menu() {
    unsafe {
        let (parent, list) = test_list(w!("FileboxHeaderMenuTestParent"));
        let _ = SetWindowSubclass(list, Some(count_header_menus), 1, 0);
        let header = HWND(SendMessageW(list, LVM_GETHEADER, None, None).0 as *mut c_void);
        let at = LPARAM((10 << 16) | 20);
        SendMessageW(header, WM_RBUTTONDOWN, Some(WPARAM(0x2)), Some(at));
        SendMessageW(header, WM_RBUTTONUP, Some(WPARAM(0)), Some(at));
        let mut msg = MSG::default();
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        assert_eq!(HEADER_MENUS.load(std::sync::atomic::Ordering::Relaxed), 1);
        assert_eq!(
            LIST_RCLICKS.load(std::sync::atomic::Ordering::Relaxed),
            0,
            "no item menu as well"
        );
        let _ = DestroyWindow(parent);
    }
}

/// The posted selection lands after the ListView's own select-all, so "report.txt" edits as "report", in every
/// view (the icon views edit in a multi-line Edit of their own).
#[test]
fn rename_selects_the_stem_not_the_extension() {
    unsafe {
        let (parent, list) = test_list(w!("FileboxRenameTestParent"));
        for view in [LV_VIEW_DETAILS, LV_VIEW_ICON, LV_VIEW_SMALLICON, LV_VIEW_LIST, LV_VIEW_TILE] {
            SendMessageW(list, LVM_SETVIEW, Some(WPARAM(view as usize)), None);
            // A foreground change anywhere on the desktop (another test process, the user) takes the focus, and
            // the list then closes its edit: that run says nothing about the selection, so it is run again.
            let sel = (0..5).find_map(|_| {
                let _ = SetFocus(Some(list));
                let edit = HWND(
                    SendMessageW(list, LVM_EDITLABELW, Some(WPARAM(0)), None).0 as *mut c_void,
                );
                assert!(
                    !edit.is_invalid(),
                    "view {view}: the list opened its label edit"
                );
                let mut msg = MSG::default();
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                if !IsWindow(Some(edit)).as_bool() {
                    return None;
                }
                let (mut a, mut b) = (0u32, 0u32);
                SendMessageW(
                    edit,
                    EM_GETSEL,
                    Some(WPARAM(&mut a as *mut u32 as usize)),
                    Some(LPARAM(&mut b as *mut u32 as isize)),
                );
                SendMessageW(list, LVM_CANCELEDITLABEL, None, None);
                Some((a, b))
            });
            assert_eq!(sel, Some((0, 6)), "view {view}");
        }
        let _ = DestroyWindow(parent);
    }
}

#[test]
fn tile_columns_written_into_the_item() {
    let mut cols = [99u32; 20];
    let mut fmts = [99i32; 20];
    let mut item = LVITEMW {
        mask: LVIF_COLUMNS | LVIF_COLFMT,
        puColumns: cols.as_mut_ptr(),
        piColFmt: fmts.as_mut_ptr() as *mut _,
        ..Default::default()
    };
    put_tile_columns(&mut item, &[1, 2, 3]);
    assert_eq!(
        (item.cColumns, cols[..4].to_vec(), fmts[..4].to_vec()),
        (3, vec![1, 2, 3, 99], vec![0, 0, 0, 99])
    );
    fmts = [99; 20];
    let mut only = LVITEMW {
        mask: LVIF_COLUMNS,
        puColumns: cols.as_mut_ptr(),
        piColFmt: fmts.as_mut_ptr() as *mut _,
        ..Default::default()
    };
    put_tile_columns(&mut only, &[1]);
    assert_eq!(
        (only.cColumns, fmts[0]),
        (1, 99),
        "formats untouched without LVIF_COLFMT"
    );
    let mut none = LVITEMW {
        mask: LVIF_COLUMNS | LVIF_COLFMT,
        cColumns: 5,
        ..Default::default()
    };
    put_tile_columns(&mut none, &[1, 2]);
    assert_eq!(none.cColumns, 0);
}

static TILE_COLUMN_ASKS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// A virtual list's parent that answers like fill_dispinfo: the texts, and one extra tile line on request.
unsafe extern "system" fn tile_parent(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_NOTIFY && (*(lparam.0 as *const NMHDR)).code == LVN_GETDISPINFOW {
        let item = &mut (*(lparam.0 as *mut NMLVDISPINFOW)).item;
        if item.mask.contains(LVIF_TEXT) {
            copy_text(
                if item.iSubItem == 0 {
                    "report.txt"
                } else {
                    "Text document"
                },
                item.pszText,
                item.cchTextMax,
            );
        }
        if item.mask.contains(LVIF_COLUMNS) && item.iSubItem == 0 {
            TILE_COLUMN_ASKS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            put_tile_columns(item, &[1]);
        }
        return LRESULT(0);
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

/// Activates a Common Controls 6 context for this thread (the test exe has no manifest: comctl32 5.82). libtest
/// runs each test on its own thread, so a context left active by a failed assert ends with that thread.
unsafe fn activate_v6() -> (windows::Win32::Foundation::HANDLE, usize) {
    use windows::Win32::System::ApplicationInstallationAndServicing::{
        ACTCTXW,
        ActivateActCtx,
        CreateActCtxW,
    };
    let path = std::env::temp_dir().join(format!(
        "filebox-cc6-test-{}-{:?}.manifest",
        std::process::id(),
        std::thread::current().id()
    ));
    std::fs::write(
        &path,
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0"><dependency><dependentAssembly><assemblyIdentity type="win32" name="Microsoft.Windows.Common-Controls" version="6.0.0.0" processorArchitecture="*" publicKeyToken="6595b64144ccf1df" language="*"/></dependentAssembly></dependency></assembly>"#,
    )
    .unwrap();
    let wide: Vec<u16> = path.to_string_lossy().encode_utf16().chain([0]).collect();
    let ctx = ACTCTXW {
        cbSize: size_of::<ACTCTXW>() as u32,
        lpSource: PCWSTR(wide.as_ptr()),
        ..Default::default()
    };
    let h = CreateActCtxW(&ctx);
    let _ = std::fs::remove_file(&path); // read once, at creation
    let h = h.expect("activation context");
    let mut cookie = 0usize;
    ActivateActCtx(Some(h), &mut cookie).unwrap();
    let _ = windows::Win32::System::LibraryLoader::LoadLibraryW(w!("comctl32.dll"));
    (h, cookie)
}

/// Proves a virtual (owner-data) tile is asked for its extra lines, which Tiles and Content rely on.
#[test]
fn owner_data_tile_view_asks_for_columns() {
    use windows::Win32::Graphics::Gdi::{
        CreateCompatibleBitmap,
        CreateCompatibleDC,
        DeleteDC,
        GetDC,
        ReleaseDC,
        SelectObject,
    };
    use windows::Win32::System::ApplicationInstallationAndServicing::{
        DeactivateActCtx,
        ReleaseActCtx,
    };
    unsafe {
        let (ctx, cookie) = activate_v6();
        let hinst = GetModuleHandleW(None).unwrap().into();
        let class = w!("FileboxTileTestParent");
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(tile_parent),
            hInstance: hinst,
            lpszClassName: class,
            ..Default::default()
        });
        let parent = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class,
            PCWSTR::null(),
            WS_OVERLAPPEDWINDOW,
            0,
            0,
            400,
            300,
            None,
            None,
            Some(hinst),
            None,
        )
        .unwrap();
        let style = WS_CHILD | WS_VISIBLE | WINDOW_STYLE(LVS_REPORT | LVS_OWNERDATA);
        let list = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            WC_LISTVIEWW,
            PCWSTR::null(),
            style,
            0,
            0,
            400,
            300,
            Some(parent),
            None,
            Some(hinst),
            None,
        )
        .unwrap();
        for i in 0..2 {
            let col = LVCOLUMNW {
                mask: LVCF_WIDTH,
                cx: 200,
                iSubItem: i,
                ..Default::default()
            };
            SendMessageW(
                list,
                LVM_INSERTCOLUMNW,
                Some(WPARAM(i as usize)),
                Some(LPARAM(&col as *const _ as isize)),
            );
        }
        SendMessageW(list, LVM_SETITEMCOUNT, Some(WPARAM(3)), None);
        assert_eq!(
            SendMessageW(list, 0x2008, None, None).0,
            6,
            "CCM_GETVERSION: comctl32 6"
        );
        let info = LVTILEVIEWINFO {
            cbSize: size_of::<LVTILEVIEWINFO>() as u32,
            dwMask: LVTVIM_COLUMNS,
            dwFlags: LVTVIF_AUTOSIZE,
            cLines: 1,
            ..Default::default()
        };
        SendMessageW(
            list,
            LVM_SETTILEVIEWINFO,
            None,
            Some(LPARAM(&info as *const _ as isize)),
        );
        SendMessageW(list, LVM_SETVIEW, Some(WPARAM(LV_VIEW_TILE as usize)), None);
        assert_eq!(
            SendMessageW(list, LVM_GETVIEW, None, None).0 as u32,
            LV_VIEW_TILE
        );
        let screen = GetDC(None);
        let dc = CreateCompatibleDC(Some(screen));
        let bmp = CreateCompatibleBitmap(screen, 400, 300);
        let old = SelectObject(dc, bmp.into());
        SendMessageW(
            list,
            WM_PRINTCLIENT,
            Some(WPARAM(dc.0 as usize)),
            Some(LPARAM((PRF_CLIENT | PRF_ERASEBKGND) as isize)),
        );
        SelectObject(dc, old);
        let _ = DeleteObject(bmp.into());
        let _ = DeleteDC(dc);
        ReleaseDC(None, screen);
        assert!(
            TILE_COLUMN_ASKS.load(std::sync::atomic::Ordering::Relaxed) > 0,
            "the tile asked for its extra lines"
        );
        let _ = DestroyWindow(parent);
        let _ = DeactivateActCtx(0, cookie);
        ReleaseActCtx(ctx);
    }
}

#[test]
fn stem_subclass_rewrites_the_first_select_all() {
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap().into();
        let parent = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("STATIC"),
            PCWSTR::null(),
            WS_OVERLAPPEDWINDOW,
            0,
            0,
            200,
            100,
            None,
            None,
            Some(hinst),
            None,
        )
        .unwrap();
        let edit = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            WC_EDITW,
            w!("report.txt"),
            WS_CHILD,
            0,
            0,
            100,
            20,
            Some(parent),
            None,
            Some(hinst),
            None,
        )
        .unwrap();
        let _ = SetWindowSubclass(edit, Some(stem_subclass), STEM_ID, 6);
        let sel = || {
            let (mut a, mut b) = (0u32, 0u32);
            SendMessageW(
                edit,
                EM_GETSEL,
                Some(WPARAM(&mut a as *mut u32 as usize)),
                Some(LPARAM(&mut b as *mut u32 as isize)),
            );
            (a, b)
        };
        SendMessageW(edit, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1)));
        assert_eq!(sel(), (0, 6));
        SendMessageW(edit, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1)));
        assert_eq!(sel(), (0, 10), "the hook is gone after the first");
        let _ = DestroyWindow(parent);
    }
}

#[test]
fn sort_carry_keeps_selection_by_key() {
    unsafe {
        let (parent, list) = test_list(w!("FileboxCarryTestParent"));
        SendMessageW(list, LVM_SETITEMCOUNT, Some(WPARAM(3)), None);
        set_item_state(list, 0, LVIS_SELECTED, LVIS_SELECTED);
        set_item_state(list, 2, LVIS_FOCUSED, LVIS_FOCUSED);
        let carry = snapshot(list, 3, |i| Some(10 + i));
        restore(list, &carry, [12, 11, 10].into_iter());
        let state = |i: usize, m: LIST_VIEW_ITEM_STATE_FLAGS| {
            SendMessageW(
                list,
                LVM_GETITEMSTATE,
                Some(WPARAM(i)),
                Some(LPARAM(m.0 as isize)),
            )
            .0 != 0
        };
        assert!(
            state(2, LVIS_SELECTED) && !state(0, LVIS_SELECTED),
            "row 0 moved to row 2 and stays selected"
        );
        assert!(
            state(0, LVIS_FOCUSED),
            "row 2 moved to row 0 and keeps the focus"
        );
        let _ = DestroyWindow(parent);
    }
}

#[test]
fn type_to_select_searches_forward_then_wraps() {
    let names = ["sub", "Alpha", "beta", "c"];
    let name = |i: usize| names[i].to_string();
    assert_eq!(find_prefix(4, 2, true, "a", name), Some(1));
    assert_eq!(find_prefix(4, 2, false, "a", name), None);
    assert_eq!(find_prefix(4, 0, false, "BE", name), Some(2));
    assert_eq!(find_prefix(4, 4, true, "s", name), Some(0));
    assert_eq!(find_prefix(0, 0, true, "s", name), None);
}

#[test]
fn type_ahead_rules() {
    let s = |t: (String, String)| (t.0, t.1);
    assert_eq!(s(type_ahead("", 0, 5000, 'a')), ("a".into(), "a".into()));
    assert_eq!(
        s(type_ahead("a", 5000, 5300, 'b')),
        ("ab".into(), "ab".into())
    );
    assert_eq!(
        s(type_ahead("a", 5000, 5300, 'a')),
        ("aa".into(), "a".into())
    );
    assert_eq!(
        s(type_ahead("ab", 5000, 6200, 'c')),
        ("c".into(), "c".into())
    );
    assert_eq!(
        s(type_ahead("a", u32::MAX - 100, 200, 'b')),
        ("ab".into(), "ab".into())
    );
    assert_eq!(
        s(type_ahead("ab", 5000, 5100, ' ')),
        ("ab".into(), String::new())
    );
    assert_eq!(
        s(type_ahead("ab", 5000, 5100, '\u{8}')),
        ("ab".into(), String::new())
    );
}

#[test]
fn run_as_is_offered_on_programs_only() {
    for yes in ["setup.exe", "A.EXE", "x.bat", "y.Cmd", "z.msi", "c.msc", "old.com"] {
        assert!(runs_elevated(yes), "{yes}");
    }
    for no in ["a.txt", "exe", "a.exe.txt", "a.lnk", "folder", "a.ps1", ""] {
        assert!(!runs_elevated(no), "{no}");
    }
}

#[test]
fn quoted_paths_joins_lines() {
    assert_eq!(
        quoted_paths(&["C:\\a b.txt".to_string(), "\\\\srv\\s\\x".to_string()]),
        "\"C:\\a b.txt\"\r\n\"\\\\srv\\s\\x\""
    );
    assert_eq!(quoted_paths(&[]), "");
    assert_eq!(quoted_paths(&["C:\\one".to_string()]), "\"C:\\one\"");
}

#[test]
fn copy_as_path_refuses_names_that_break_out_of_the_quotes() {
    // A folder inside a .rar can be named anything: pasted into a terminal, a quote or a line break runs a command.
    assert!(pastable("C:\\a b\\c.txt"));
    assert!(!pastable("C:\\x.rar\\y\" & calc & \""));
    assert!(!pastable("C:\\x.rar\\y\ncalc"));
    assert!(!pastable("C:\\x.rar\\y\rcalc"));
}

#[test]
fn list_hover_belongs_to_the_pointer_not_the_active_pane() {
    let a = next_row_hot(None, 10, Some(3));
    assert_eq!(a, Some((10, 3)));
    let b = next_row_hot(a, 20, Some(7));
    assert_eq!(b, Some((20, 7)));
    assert_eq!(next_row_hot(b, 10, None), b); // delayed leave of old pane
    assert_eq!(next_row_hot(b, 20, None), None);
    assert_eq!(next_row_hot(a, 10, Some(4)), Some((10, 4)));
}

#[test]
fn custom_row_paint_never_requests_a_second_native_layer() {
    assert_eq!(owner_draw_result(true), CDRF_SKIPDEFAULT);
    assert_eq!(owner_draw_result(false), CDRF_DODEFAULT);
}

unsafe extern "system" fn grid_check_parent(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_NOTIFY && (*(lparam.0 as *const NMHDR)).code == LVN_GETDISPINFOW {
        let di = &mut *(lparam.0 as *mut NMLVDISPINFOW);
        if di.item.mask.contains(LVIF_TEXT) {
            copy_text("Local Disk (C:)", di.item.pszText, di.item.cchTextMax);
        }
        if di.item.mask.contains(LVIF_IMAGE) {
            di.item.iImage = 0;
        }
        if di.item.mask.contains(LVIF_STATE) && di.item.stateMask.0 & LVIS_STATEIMAGEMASK.0 != 0 {
            let selected = SendMessageW(
                di.hdr.hwndFrom,
                LVM_GETITEMSTATE,
                Some(WPARAM(di.item.iItem as usize)),
                Some(LPARAM(LVIS_SELECTED.0 as isize)),
            )
            .0 != 0;
            di.item.state = LIST_VIEW_ITEM_STATE_FLAGS(
                (di.item.state.0 & !LVIS_STATEIMAGEMASK.0) | file_state_mask(selected),
            );
        }
        return LRESULT(0);
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

/// Actual Common Controls 6 owner-data geometry, not a mock fixed width.
/// Both selection states are projected by the same image_origin calculation
/// as draw_row_icon; the state images stay attached for the whole transition.
#[test]
fn native_grid_icon_center_survives_checked_and_unchecked() {
    use windows::Win32::System::ApplicationInstallationAndServicing::{
        DeactivateActCtx,
        ReleaseActCtx,
    };
    unsafe {
        let (ctx, cookie) = activate_v6();
        let hinst = GetModuleHandleW(None).unwrap().into();
        let class = w!("FileboxGridCheckTest");
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(grid_check_parent),
            hInstance: hinst,
            lpszClassName: class,
            ..Default::default()
        });
        let parent = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class,
            PCWSTR::null(),
            WS_OVERLAPPEDWINDOW,
            0,
            0,
            600,
            480,
            None,
            None,
            Some(hinst),
            None,
        )
        .unwrap();
        let list = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            WC_LISTVIEWW,
            PCWSTR::null(),
            WS_CHILD | WS_VISIBLE | WINDOW_STYLE(LVS_ICON | LVS_OWNERDATA | LVS_SHAREIMAGELISTS),
            0,
            0,
            600,
            480,
            Some(parent),
            None,
            Some(hinst),
            None,
        )
        .unwrap();
        assert_eq!(file_state_mask(false), 1 << 12);
        assert_eq!(file_state_mask(true), 2 << 12);
        SendMessageW(
            list,
            LVM_SETCALLBACKMASK,
            Some(WPARAM(LVIS_STATEIMAGEMASK.0 as usize)),
            None,
        );
        let geometry = |list: HWND, width: i32, height: i32, checks: (i32, i32), dpi: u32| {
            let mut r = RECT {
                left: LVIR_ICON as i32,
                ..Default::default()
            };
            assert_ne!(
                SendMessageW(
                    list,
                    LVM_GETITEMRECT,
                    Some(WPARAM(0)),
                    Some(LPARAM(&mut r as *mut _ as isize))
                )
                .0,
                0,
            );
            (
                crate::layout::image_origin(r.left, r.right - r.left, width) + width / 2,
                crate::layout::image_origin(r.top, r.bottom - r.top, height) + height / 2,
                crate::layout::grid_check_slot(
                    crate::layout::Rect::from_edges(r.left, r.top, r.right, r.bottom),
                    (width, height),
                    checks,
                    dpi,
                )
                .unwrap(),
            )
        };
        for (dpi, dip) in [(96, 48), (96, 96), (144, 48), (144, 96), (192, 48), (192, 96)] {
            let expected = dip * dpi / 96;
            let normal = ImageList_Create(expected, expected, ILC_COLOR32, 1, 1);
            assert!(!normal.is_invalid());
            assert!(ImageList_SetImageCount(normal, 1).as_bool());
            let checks = ui::check_images(&Theme::light(), dpi, true);
            assert!(!checks.is_invalid());
            SendMessageW(
                list,
                LVM_SETIMAGELIST,
                Some(WPARAM(LVSIL_NORMAL as usize)),
                Some(LPARAM(normal.0)),
            );
            SendMessageW(
                list,
                LVM_SETIMAGELIST,
                Some(WPARAM(LVSIL_STATE as usize)),
                Some(LPARAM(checks.0)),
            );
            let (mut w, mut h) = (0, 0);
            assert!(ImageList_GetIconSize(normal, Some(&mut w), Some(&mut h)).as_bool());
            let (mut check_w, mut check_h) = (0, 0);
            assert!(
                ImageList_GetIconSize(checks, Some(&mut check_w), Some(&mut check_h)).as_bool()
            );
            assert_eq!(
                (check_w, check_h),
                (
                    crate::layout::LIST_CHECK_SLOT_DIP * dpi / 96,
                    crate::layout::LIST_CHECK_SLOT_DIP * dpi / 96
                )
            );
            let (cx, cy) = crate::layout::icon_pitch(
                600,
                crate::layout::Metrics {
                    dpi: dpi as u32,
                    font_em: 13.0,
                    line_px: 18 * dpi / 96,
                },
                dpi as u32,
                dip,
                crate::layout::Density::Compact,
                check_w,
            );
            SendMessageW(
                list,
                LVM_SETICONSPACING,
                Some(WPARAM(0)),
                Some(LPARAM(((cy as isize) << 16) | cx as isize)),
            );
            SendMessageW(list, LVM_SETITEMCOUNT, Some(WPARAM(1)), None);
            let off = LIST_VIEW_ITEM_STATE_FLAGS(0);
            let selected = || {
                SendMessageW(
                    list,
                    LVM_GETITEMSTATE,
                    Some(WPARAM(0)),
                    Some(LPARAM(LVIS_SELECTED.0 as isize)),
                )
                .0 != 0
            };
            set_item_state(
                list,
                0,
                off,
                LIST_VIEW_ITEM_STATE_FLAGS(LVIS_SELECTED.0 | LVIS_FOCUSED.0),
            );
            assert!(!selected());
            let before = geometry(list, w, h, (check_w, check_h), dpi as u32);
            let gap = crate::layout::DpiScale::new(dpi as u32, 100)
                .geometry_round(crate::layout::GRID_CHECK_GAP_DIP);
            assert_eq!(before.0 - w / 2 - before.2.right(), gap);
            set_item_state(
                list,
                0,
                LIST_VIEW_ITEM_STATE_FLAGS(LVIS_SELECTED.0 | LVIS_FOCUSED.0),
                LIST_VIEW_ITEM_STATE_FLAGS(LVIS_SELECTED.0 | LVIS_FOCUSED.0),
            );
            assert!(selected());
            assert_eq!(
                geometry(list, w, h, (check_w, check_h), dpi as u32),
                before,
                "select at {dpi} DPI, {dip} DIP"
            );
            set_item_state(
                list,
                0,
                off,
                LIST_VIEW_ITEM_STATE_FLAGS(LVIS_SELECTED.0 | LVIS_FOCUSED.0),
            );
            assert!(!selected());
            assert_eq!(
                geometry(list, w, h, (check_w, check_h), dpi as u32),
                before,
                "clear at {dpi} DPI, {dip} DIP"
            );
            SendMessageW(list, LVM_SETITEMCOUNT, Some(WPARAM(0)), None);
            SendMessageW(
                list,
                LVM_SETIMAGELIST,
                Some(WPARAM(LVSIL_NORMAL as usize)),
                Some(LPARAM(0)),
            );
            SendMessageW(
                list,
                LVM_SETIMAGELIST,
                Some(WPARAM(LVSIL_STATE as usize)),
                Some(LPARAM(0)),
            );
            let _ = ImageList_Destroy(Some(normal));
            let _ = ImageList_Destroy(Some(checks));
        }
        let _ = DestroyWindow(parent);
        let _ = DeactivateActCtx(0, cookie);
        ReleaseActCtx(ctx);
    }
}

#[test]
fn comparison_tint_yields_to_any_visible_row_interaction() {
    // Exhaustively verify the same priority gate used by draw_item.
    for mask in 0..16 {
        assert_eq!(
            row_tint_allowed(mask & 1 != 0, mask & 2 != 0, mask & 4 != 0, mask & 8 != 0),
            mask == 0,
        );
    }
}

#[test]
fn native_override_detection_includes_configured_groups() {
    let mut group = Entry::new(0, "Tools", 0);
    group.sub.push(Entry::new(CMD_RUN_AS as usize, "Run as", 0));
    group.sub.push(Entry::new(CMD_TERMINAL as usize, "Terminal", 0));
    let entries = [Entry::sep(), group];
    assert!(contains_own_command(&entries, CMD_RUN_AS as usize));
    assert!(contains_own_command(&entries, CMD_TERMINAL as usize));
    assert!(!contains_own_command(&entries, CMD_PASTE as usize));
}

#[test]
fn menu_route_pref_does_not_grant_virtual_provider_or_override_shift_mouse() {
    use crate::context_menu::{MenuRoute, menu_route};
    for collapse in [false, true] {
        for shift_mouse in [false, true] {
            assert_eq!(menu_route(false, collapse, shift_mouse), MenuRoute::Own);
        }
        assert_eq!(menu_route(true, collapse, true), MenuRoute::Extended);
    }
    assert_eq!(menu_route(true, false, false), MenuRoute::Expanded);
    assert_eq!(menu_route(true, true, false), MenuRoute::Own);
}

#[test]
fn color_badge_stays_inside_native_icon_at_all_supported_scales() {
    for dpi in [96, 120, 144, 192] {
        let width = 16 * dpi / 96;
        let height = 26 * dpi / 96;
        let slot = RECT {
            left: 21,
            top: 7,
            right: 21 + width,
            bottom: 7 + height,
        };
        let badge = ui::native_rect(color_badge_rect(slot, width, height, dpi).unwrap().rect);
        assert!(badge.left >= slot.left && badge.top >= slot.top);
        assert!(badge.right <= slot.right && badge.bottom <= slot.bottom);
        assert_eq!(badge.right - badge.left, badge.bottom - badge.top);
        assert_eq!(badge.right, slot.right);
    }
}

/// U4 diagnostic: real comctl tile allocation and the same TilePlan consumed
/// by draw_row_icon. Vary attached image size and narrow cell geometry; the
/// native HWND DPI is not changed by this test. Only the measured geometry
/// and click adapter are asserted here, not a full App rendering or a
/// mid-paint allocation failure. Run explicitly on a Windows desktop before
/// attempting to change the fallback renderer.
#[test]
#[ignore = "Native Tile hit/paint-plan diagnostic; run explicitly on Windows"]
fn native_tile_checkbox_hit_matches_paint_plan_and_native_fallback() {
    use windows::Win32::System::ApplicationInstallationAndServicing::{
        DeactivateActCtx,
        ReleaseActCtx,
    };
    unsafe {
        let (ctx, cookie) = activate_v6();
        let (parent, list) = test_list(w!("FileboxTileHitTest"));
        let style = GetWindowLongW(list, GWL_STYLE);
        SetWindowLongW(list, GWL_STYLE, style | LVS_SHAREIMAGELISTS as i32);
        SendMessageW(list, LVM_SETVIEW, Some(WPARAM(LV_VIEW_TILE as usize)), None);
        assert_eq!(
            SendMessageW(list, LVM_GETVIEW, None, None).0 as u32,
            LV_VIEW_TILE
        );
        let attach = |kind: u32, images: HIMAGELIST| {
            SendMessageW(
                list,
                LVM_SETIMAGELIST,
                Some(WPARAM(kind as usize)),
                Some(LPARAM(images.0)),
            );
        };
        let hit = |point: POINT| {
            let mut info = LVHITTESTINFO {
                pt: point,
                ..Default::default()
            };
            SendMessageW(
                list,
                LVM_HITTEST,
                None,
                Some(LPARAM(&mut info as *mut _ as isize)),
            );
            info
        };
        for dpi in [96, 144, 192] {
            let px = |v| crate::layout::DpiScale::new(dpi, 100).geometry_round(v);
            let side = px(48);
            let normal = ImageList_Create(side, side, ILC_COLOR32, 1, 1);
            assert!(!normal.is_invalid());
            assert!(ImageList_SetImageCount(normal, 1).as_bool());
            let checks = ui::check_images(&Theme::light(), dpi as i32, true);
            assert!(!checks.is_invalid());
            attach(LVSIL_NORMAL, normal);
            attach(LVSIL_STATE, checks);
            let (mut cw, mut ch) = (0, 0);
            assert!(ImageList_GetIconSize(checks, Some(&mut cw), Some(&mut ch)).as_bool());
            let metrics = crate::layout::TileMetrics {
                dpi,
                line: px(18),
                lines: 1,
                icon: (side, side),
                check: (cw, ch),
            };
            for width in [px(180), px(98), px(48)] {
                let _ = MoveWindow(list, 0, 0, width + px(24), 300, false);
                let info = LVTILEVIEWINFO {
                    cbSize: size_of::<LVTILEVIEWINFO>() as u32,
                    dwMask: LVTVIM_TILESIZE | LVTVIM_COLUMNS,
                    dwFlags: LVTVIF_FIXEDSIZE,
                    sizeTile: windows::Win32::Foundation::SIZE {
                        cx: width,
                        cy: metrics.height(),
                    },
                    cLines: 0,
                    ..Default::default()
                };
                SendMessageW(
                    list,
                    LVM_SETTILEVIEWINFO,
                    None,
                    Some(LPARAM(&info as *const _ as isize)),
                );
                let mut bounds = RECT {
                    left: LVIR_BOUNDS as i32,
                    ..Default::default()
                };
                assert_ne!(
                    SendMessageW(
                        list,
                        LVM_GETITEMRECT,
                        Some(WPARAM(0)),
                        Some(LPARAM(&mut bounds as *mut _ as isize))
                    )
                    .0,
                    0
                );
                let bounds = crate::layout::Rect::from_edges(
                    bounds.left,
                    bounds.top,
                    bounds.right,
                    bounds.bottom,
                );
                let Some(plan) = metrics.solve(bounds) else {
                    // A native allocation below the measured content cannot
                    // be custom-painted; do not assert a fabricated slot.
                    assert_ne!(
                        width,
                        px(180),
                        "wide allocation must support the paint plan"
                    );
                    continue;
                };
                let check = plan.checkbox.unwrap();
                let point = POINT {
                    x: check.x + check.w / 2,
                    y: check.y + check.h / 2,
                };
                assert_eq!(
                    row_render_icons::tile_checkbox_at(list, metrics, point, &hit(point)),
                    Some(0),
                    "native cell {width} at projected {dpi} DPI"
                );
                let text = POINT {
                    x: plan.label.x + plan.label.w / 2,
                    y: plan.label.y + plan.label.h / 2,
                };
                assert_eq!(
                    row_render_icons::tile_checkbox_at(list, metrics, text, &hit(text)),
                    None
                );
            }
            // A missing normal image list cannot be custom-rendered. Keep
            // the actual native state-icon hit result, without estimating.
            let mut slot = RECT {
                left: LVIR_ICON as i32,
                ..Default::default()
            };
            SendMessageW(
                list,
                LVM_GETITEMRECT,
                Some(WPARAM(0)),
                Some(LPARAM(&mut slot as *mut _ as isize)),
            );
            attach(LVSIL_NORMAL, HIMAGELIST::default());
            let point = POINT {
                x: slot.left,
                y: slot.top,
            };
            let native = hit(point);
            assert_eq!(
                row_render_icons::tile_checkbox_at(list, metrics, point, &native),
                (native.iItem >= 0 && native.flags.0 & LVHT_ONITEMSTATEICON.0 != 0)
                    .then_some(native.iItem as usize)
            );
            attach(LVSIL_STATE, HIMAGELIST::default());
            let _ = ImageList_Destroy(Some(normal));
            let _ = ImageList_Destroy(Some(checks));
        }
        let _ = DestroyWindow(parent);
        let _ = DeactivateActCtx(0, cookie);
        ReleaseActCtx(ctx);
    }
}

#[test]
fn drop_callbacks_reject_a_retired_or_foreign_sta_owner() {
    let owner = DropOwner { ptr: 0, thread: 7 };
    // Never use the pointer here: this verifies the gate before dereference.
    assert!(owner.allowed(7, false));
    assert!(!owner.allowed(8, false));
    assert!(!owner.allowed(7, true));
    assert!(!owner.allowed(8, true));
}

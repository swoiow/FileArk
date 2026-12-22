use super::*;

#[test]
fn home_sort_menu_picks() {
    assert_eq!(
        home_pick(SORT_DESC, 6, None),
        Some((0, true)),
        "a direction alone sorts by name"
    );
    assert_eq!(home_pick(SORT_ASC, 6, Some((2, true))), Some((2, false)));
    assert_eq!(
        home_pick(2, 6, None),
        Some((1, true)),
        "Date modified starts newest first"
    );
    assert_eq!(
        home_pick(2, 6, Some((1, false))),
        Some((1, false)),
        "the menu keeps the direction"
    );
    assert_eq!(
        (
            home_pick(7, 6, None),
            home_pick(0, 6, None),
            home_pick(GROUP_NONE, 6, None)
        ),
        (None, None, None)
    );
}

#[test]
fn the_header_menu_sizes_columns_first_and_ends_with_more() {
    let cols = vec![(1, "Name".to_string()), (4, "Date".to_string())];
    let ids = |e: &[(usize, String)]| e.iter().map(|x| x.0).collect::<Vec<_>>();
    let over = header_menu(cols.clone(), true);
    assert_eq!(ids(&over), [COL_FIT_ONE, COL_FIT_ALL, 0, 1, 4, 0, COL_MORE]);
    assert_eq!(
        (over[0].1.as_str(), over[1].1.as_str(), over[6].1.as_str()),
        ("Size column to fit", "Size all columns to fit", "More...")
    );
    assert_eq!(
        ids(&header_menu(cols, false)),
        [COL_FIT_ALL, 0, 1, 4, 0, COL_MORE],
        "right of the last column: no single column to size"
    );
    // A column's id is 1 + its shell index, at most 1000 of them: none can be taken for a menu command.
    assert!(1 + 1000 < COL_FIT_ONE.min(COL_FIT_ALL).min(COL_MORE));
}

#[test]
fn the_details_dialog_lists_the_shown_columns_first_each_by_title() {
    let pool: Vec<(u32, String)> =
        [(5, "Title"), (0, "Name"), (3, "date"), (9, "Authors"), (1, "Size")]
            .iter()
            .map(|&(i, t)| (i, t.to_string()))
            .collect();
    let rows = details_rows(&pool, &[0, 3, 1]);
    let got: Vec<(u32, &str, bool)> = rows.iter().map(|r| (r.0, r.1.as_str(), r.2)).collect();
    assert_eq!(
        got,
        [
            (3, "date", true),
            (0, "Name", true),
            (1, "Size", true),
            (9, "Authors", false),
            (5, "Title", false)
        ]
    );
}

#[test]
fn the_dialog_keeps_what_stays_and_appends_what_is_new() {
    let base = [(0, 300), (3, 120), (1, 80)];
    // 3 is unchecked, 7 and 5 are new, Name is kept whatever the answer says.
    assert_eq!(
        layout_after(&base, &[1, 7, 5]),
        [(0, 300), (1, 80), (7, 0), (5, 0)]
    );
    assert_eq!(layout_after(&base, &[0, 3, 1]), base, "no change");
    assert_eq!(layout_after(&[], &[0, 2]), [(0, 0), (2, 0)]);
}

#[test]
fn send_to_waits_for_a_new_zip_only() {
    let s = |v: &[&str]| v.iter().map(|n| n.to_string()).collect::<Vec<_>>();
    let before: HashSet<String> =
        ["c:\\t\\a.txt", "c:\\t\\old.zip"].iter().map(|n| n.to_string()).collect();
    let armed = std::time::SystemTime::now();
    let secs = std::time::Duration::from_secs;
    // Creation times: the old zip from an hour ago, the temporary file and A.zip from after the arming, Just.zip
    // from a second before it (the shell made it before the menu call returned), Moved.zip with none.
    let created = |p: &str| match p {
        "C:\\t\\Old.zip" => Some(armed - secs(3600)),
        "C:\\t\\Just.zip" => Some(armed - secs(1)),
        "C:\\t\\Moved.zip" => None,
        _ => Some(armed + secs(1)),
    };
    // The shell's temporary file shows first: not a zip, so nothing yet, and the old zip never counts.
    assert!(
        added_items(
            &s(&["C:\\t\\a.txt", "C:\\t\\Old.zip", "C:\\t\\~tmp1A.tmp", "C:\\t\\Moved.zip"]),
            &before,
            Some(armed),
            created
        )
        .is_empty()
    );
    // Then the new zip next to the old one, in either order with the temporary file.
    assert_eq!(
        added_items(
            &s(&["C:\\t\\a.txt", "C:\\t\\A.zip", "C:\\t\\~tmp1A.tmp", "C:\\t\\Old.zip"]),
            &before,
            Some(armed),
            created
        ),
        [1]
    );
    assert_eq!(
        added_items(
            &s(&["C:\\t\\~tmp1A.tmp", "C:\\t\\Old.zip", "C:\\t\\A.zip"]),
            &before,
            Some(armed),
            created
        ),
        [2]
    );
    assert_eq!(
        added_items(
            &s(&["C:\\t\\Old.zip", "C:\\t\\Just.zip"]),
            &before,
            Some(armed),
            created
        ),
        [1]
    );
    // Two since the arming: the newer one is Send to's, wherever the list sorts it.
    assert_eq!(
        added_items(
            &s(&["C:\\t\\A.zip", "C:\\t\\Just.zip"]),
            &before,
            Some(armed),
            created
        ),
        [0]
    );
    assert_eq!(
        added_items(
            &s(&["C:\\t\\Just.zip", "C:\\t\\A.zip"]),
            &before,
            Some(armed),
            created
        ),
        [1]
    );
    // A zip made well before the arming is somebody else's.
    assert!(
        added_items(
            &s(&["C:\\t\\Just.zip"]),
            &before,
            Some(armed + secs(3)),
            created
        )
        .is_empty()
    );
    // New takes whatever appeared.
    assert_eq!(
        added_items(
            &s(&["C:\\t\\a.txt", "C:\\t\\New.txt"]),
            &before,
            None,
            created
        ),
        [1]
    );
}

#[test]
fn sent_zip_reads_the_disk_and_expires() {
    let dir = std::env::temp_dir().join(format!("rexplorer-sent-zip-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let armed = std::time::SystemTime::now();
    let zip = dir.join("a.zip");
    std::fs::write(&zip, b"PK").unwrap();
    let names = vec![dir.join("a.txt").display().to_string(), zip.display().to_string()];
    let found = sent_zip(&names, armed);
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(found, Some(1));
    assert!(!zip_overdue(armed));
    assert!(zip_overdue(armed - std::time::Duration::from_secs(6)));
}

#[test]
fn new_item_is_told_apart_on_the_desktop_root() {
    let listed = [
        "::{20D04FE0-3AEA-1069-A2D8-08002B30309D}",
        "C:\\Users\\Public\\Desktop\\Edge.lnk",
        "C:\\Users\\u\\Desktop\\a.txt",
    ];
    // The stub landed before the menu returned, the listing has not reloaded yet: the disk sees it, the listing does not.
    let on_disk = ["c:\\users\\u\\desktop\\a.txt", "c:\\users\\u\\desktop\\stub.lnk"];
    let before = names_before(
        listed.iter().map(|s| s.to_string()),
        on_disk.iter().map(|s| s.to_string()),
    );
    let after = [
        listed[0],
        listed[1],
        listed[2],
        "C:\\Users\\u\\Desktop\\Stub.lnk",
        "C:\\Users\\u\\Desktop\\Nuevo documento.txt",
    ];
    let added: Vec<&str> =
        after.iter().copied().filter(|n| !before.contains(&n.to_lowercase())).collect();
    assert_eq!(added, ["C:\\Users\\u\\Desktop\\Nuevo documento.txt"]);
    // No disk read (a share): the listing alone still keeps This PC and the Public Desktop out.
    let before = names_before(listed.iter().map(|s| s.to_string()), std::iter::empty());
    assert_eq!(
        after.iter().filter(|n| !before.contains(&n.to_lowercase())).count(),
        2
    );
}

#[test]
fn the_search_options_menu_checks_what_the_box_holds() {
    let e = search_options(false, "budget tipo:imagen date:last week size:>1kb");
    let names: Vec<&str> = e.iter().map(|x| x.text.as_str()).collect();
    assert_eq!(
        names,
        ["Current folder only", "All subfolders", "", "Kind", "Date modified", "Size"]
    );
    assert_eq!(
        (e[0].checked, e[1].checked),
        (false, true),
        "all subfolders is the default"
    );
    let checked = |i: usize| {
        e[i].sub
            .iter()
            .filter(|x| x.checked)
            .map(|x| x.text.as_str())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        (checked(3), checked(4), checked(5)),
        (vec!["Picture"], vec!["Last week"], Vec::<&str>::new()),
        "a Spanish key is the same filter; a range is no menu value"
    );
    assert!(search_options(true, "")[0].checked);
    // Every value is a menu entry, its id past the submenu's base.
    assert_eq!(
        (e[3].sub.len(), e[4].sub.len(), e[5].sub.len()),
        (KINDS.len(), DATES.len(), SIZES.len())
    );
    assert_eq!(e[4].sub[0].id, SEARCH_DATE + 1);
}

#[test]
fn a_pick_is_a_filter_put_in_or_taken_out_of_the_box() {
    assert_eq!(filter_of(SEARCH_KIND + 2), Some((Family::Kind, "picture")));
    assert_eq!(
        filter_of(SEARCH_DATE + 8),
        Some((Family::Date, "last year"))
    );
    assert_eq!(filter_of(SEARCH_SIZE + 7), Some((Family::Size, "gigantic")));
    for id in [
        0,
        SEARCH_HERE,
        SEARCH_ALL,
        SEARCH_KIND,
        SEARCH_KIND + 6,
        SEARCH_DATE + 9,
        SEARCH_SIZE + 8,
        0x400,
    ] {
        assert_eq!(filter_of(id), None, "{id:#x}");
    }
    assert_eq!(
        picked_text("a kind:picture", Family::Kind, "video"),
        "a kind:video",
        "in place of the earlier one"
    );
    assert_eq!(
        picked_text("a kind:picture", Family::Kind, "picture"),
        "a",
        "the checked one goes"
    );
    assert_eq!(
        picked_text("a tipo:imagen", Family::Kind, "picture"),
        "a",
        "whatever its spelling"
    );
    assert_eq!(picked_text("", Family::Size, "tiny"), "size:tiny");
    assert_eq!(
        picked_text("size:tiny", Family::Size, "tiny"),
        "",
        "nothing is left: the search ends"
    );
}

#[test]
fn view_menu_chords_match_accels() {
    let ids: Vec<u16> = VIEW_MENU.iter().map(|e| e.0).collect();
    assert_eq!(
        ids,
        [
            CMD_VIEW_XL,
            CMD_VIEW1 + 1,
            CMD_VIEW_MEDIUM,
            CMD_VIEW_SMALL,
            CMD_VIEW_LIST,
            CMD_VIEW1,
            CMD_VIEW_TILES,
            CMD_VIEW_CONTENT,
            CMD_VIEW1 + 2
        ]
    );
    for (id, label, hint) in VIEW_MENU {
        match hint.strip_prefix("Ctrl+Shift+") {
            Some(n) => {
                let key = VK_0.0 + n.parse::<u16>().unwrap();
                assert!(
                    ACCELS.iter().any(|a| a.fVirt.0 == FVIRTKEY.0 | FCONTROL.0 | FSHIFT.0
                        && a.key == key
                        && a.cmd == id),
                    "{label}"
                );
            }
            None => assert!(
                hint.is_empty() && label == "menu.view.thumbnails",
                "{label}"
            ),
        }
    }
}

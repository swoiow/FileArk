use super::*;

#[test]
fn regions_come_from_the_solver_not_a_local_share() {
    // The pane widths `layout` places are the solver's: stored widths are preferred
    // inputs clamped to region bounds, and a region that cannot dock overlays.
    let solve = |width, left_preferred, inspector| {
        crate::layout::solve(&crate::layout::Input {
            width,
            height: 800,
            font_em: 13.0,
            measured_line: 0,
            density: crate::layout::Density::Balanced,
            left_count: 1,
            nav_label: 112,
            left_preferred,
            inspector,
            inspector_preferred: Some(360),
            grid_view: false,
            hierarchy_min: None,
            task_min: None,
        })
    };
    let sol = solve(1240, Some(220), true);
    assert_eq!(
        (sol.left.width, sol.inspector.width),
        (220, 360),
        "stored widths kept when they fit the bounds"
    );
    assert_eq!(
        solve(1240, Some(600), false).left.width,
        sol.left.max,
        "dragged past max clamps"
    );
    let narrow = solve(500, Some(220), true);
    assert_eq!(narrow.inspector.mode, crate::layout::RegionMode::Overlay);
    assert!(
        narrow.main.w >= narrow.main_min || narrow.left.mode == crate::layout::RegionMode::Overlay
    );
}

#[test]
fn the_splitter_follows_the_pointer_with_one_or_two_left_panes() {
    assert_eq!(pane_width_at(200, 1, 8), 200);
    // Sidebar 0..200, gap, tree 208..408: the splitter at 408.
    assert_eq!(pane_width_at(408, 2, 8), 200);
    assert_eq!(pane_width_at(200, 0, 8), 200, "no pane counts as one");
}

#[test]
fn one_folder_under_two_pidls_counts_once() {
    let _com = ComInit::sta();
    let desk = ShellFolder::parse(&known_folder(&FOLDERID_Desktop).unwrap()).unwrap();
    let mut root = desk.parent().unwrap();
    while !root.pidl.is_empty() {
        root = root.parent().unwrap();
    }
    unsafe {
        assert!(
            !ILIsEqual(root.pidl.as_ptr(), desk.pidl.as_ptr()).as_bool(),
            "the namespace root and This PC's path differ as pidls"
        );
        assert!(same_folder(&root.pidl, &desk.pidl), "but name one folder");
        let temp = ShellFolder::parse(&std::env::temp_dir().to_string_lossy()).unwrap();
        assert!(!same_folder(&temp.pidl, &desk.pidl));
        let pc = ShellFolder::parse("::{20D04FE0-3AEA-1069-A2D8-08002B30309D}").unwrap();
        assert!(
            !same_folder(
                &pc.pidl,
                &ShellFolder::parse("::{645FF040-5081-101B-9F08-00AA002F954E}").unwrap().pidl
            ),
            "no path: pidls only"
        );
    }
}

// env: real shell/font state of this machine; gated where the machine cannot provide it.
#[test]
fn sidebar_rows_of_this_machine() {
    let _com = ComInit::mta();
    // Some Windows installs have no Home namespace; sidebar_rows omits the row there.
    if ShellFolder::parse(settings::HOME_START).is_err() {
        return;
    }
    let gone = std::env::temp_dir()
        .join(format!("filebox-gone-bookmark-{}", std::process::id()))
        .display()
        .to_string();
    let marks = [
        ("My downloads".to_string(), "shell:Downloads".to_string()),
        ("Gone".to_string(), gone.clone()),
    ];
    // The first build gives a bookmark 300 ms; a loaded test run may need longer, so wait for Downloads' answer here.
    let t = Instant::now();
    while bookmark_places(&marks[..1], 0)[0].is_none() && t.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(20));
    }
    let SidebarRows { rows, places, .. } = sidebar_rows(&marks, 0);
    let kinds: Vec<&Kind> = places.iter().map(|p| &p.kind).collect();
    let names: Vec<(&str, &str)> = rows.iter().map(|r| (r.section, r.target.as_str())).collect();
    assert_eq!(rows.len(), kinds.len());
    assert_eq!(
        (rows[0].section, rows[0].target.as_str()),
        ("", nav::HOME),
        "Home first, without a header: {names:?}"
    );
    // Gallery sits right under Home when the shell has one, then come the bookmarks.
    let gallery = ShellFolder::parse(GALLERY).is_ok();
    assert_eq!(
        rows.get(1).is_some_and(|r| r.target.eq_ignore_ascii_case(GALLERY)),
        gallery,
        "Gallery row iff it parses: {names:?}"
    );
    let b = 1 + usize::from(gallery);
    assert_eq!(
        (rows[b].label.as_str(), kinds[b]),
        (
            "My downloads",
            &Kind::Bookmark {
                label: "My downloads".into(),
                stored_target: "shell:Downloads".into()
            }
        ),
        "then bookmarks"
    );
    // A bookmark to nothing keeps its row: its label, a plain folder icon, no PIDL of its own.
    assert_eq!(
        (
            rows[b + 1].label.as_str(),
            rows[b + 1].target.as_str(),
            rows[b + 1].plain,
            kinds[b + 1]
        ),
        (
            "Gone",
            gone.as_str(),
            true,
            &Kind::Bookmark {
                label: "Gone".into(),
                stored_target: gone.clone()
            }
        )
    );
    assert!(!rows[b].plain && places[b + 1].pidl.is_empty());
    let downloads = rows[b].target.to_lowercase();
    assert_eq!(
        rows.iter().filter(|r| r.target.to_lowercase() == downloads).count(),
        1,
        "Quick Access does not repeat it"
    );
    let recycle = "::{645FF040-5081-101B-9F08-00AA002F954E}";
    // The Recycle Bin is listed once, under Favorites: pinned by Quick Access (a per-user choice) or added after it.
    let bins: Vec<usize> = rows
        .iter()
        .enumerate()
        .filter(|(_, r)| r.target.eq_ignore_ascii_case(recycle))
        .map(|(i, _)| i)
        .collect();
    assert_eq!(bins.len(), 1, "Recycle Bin once: {names:?}");
    assert_eq!(rows[bins[0]].section, "Favorites");
    // Favorites holds folders only (Quick Access also lists recent files, and a .zip among them is a folder to
    // the shell), every pin before the first frequent folder, and only pins carry the mark.
    let favorites: Vec<usize> =
        (0..rows.len()).filter(|&i| rows[i].section == "Favorites").collect();
    assert!(
        favorites.iter().all(|&i| !std::path::Path::new(&rows[i].target).is_file()),
        "no files: {names:?}"
    );
    let quick: Vec<&Kind> = favorites
        .iter()
        .map(|&i| kinds[i])
        .filter(|k| matches!(k, Kind::Pinned | Kind::Frequent))
        .collect();
    assert!(
        quick.is_sorted_by_key(|k| **k == Kind::Frequent),
        "pins first: {quick:?}"
    );
    assert!(rows.iter().zip(&kinds).all(|(r, k)| r.pinned == (**k == Kind::Pinned)));
    assert!(matches!(kinds[bins[0]], Kind::Pinned | Kind::Place));
    assert!(
        rows.iter().zip(&places).all(|(r, p)| r.plain || !p.pidl.is_empty()),
        "every row but a plain one keeps its absolute PIDL"
    );
    let libs = ShellFolder::parse("shell:Libraries")
        .and_then(|f| f.enumerate())
        .is_ok_and(|v| !v.is_empty());
    assert_eq!(
        rows.iter()
            .any(|r| r.target.eq_ignore_ascii_case("::{031E4825-7B94-4DC3-B131-E946B44C8DD5}")),
        libs,
        "Libraries row iff the shell has libraries"
    );
    assert!(
        rows.iter().any(|r| r.section == "This PC" && r.target == "C:\\"),
        "drives: {names:?}"
    );
    assert!(
        !rows
            .iter()
            .any(|r| r.section == "This PC" && r.target.len() > 3 && ui::is_fs_path(&r.target)),
        "no user folders under This PC"
    );
    assert!(
        rows.iter()
            .filter(|r| r.section == "Devices")
            .all(|r| !NOT_DEVICES.contains(&r.target.as_str()))
    );
    assert_eq!(rows.last().map(|r| r.section), Some("Network"));
    assert!(rows.iter().all(|r| r.icon.is_some()));
    for i in rows.iter().filter_map(|r| r.icon) {
        let _ = unsafe { DestroyIcon(i) };
    }
}

#[test]
fn a_file_bookmark_opens_its_folder_and_nothing_else_does() {
    let _c = fm_core::com::ComInit::sta();
    let dir = std::env::temp_dir().join(format!("filebox-file-row-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (file, zip) = (dir.join("a.txt"), dir.join("e.zip"));
    std::fs::write(&file, b"x").unwrap();
    std::fs::write(&zip, [b"PK\x05\x06".as_slice(), &[0u8; 18]].concat()).unwrap();
    let d = dir.display().to_string();
    let got = |p: &std::path::Path| file_row_folder(&p.display().to_string());
    let stream = format!("{}:y.cmd", file.display());
    let results = (
        got(&file),
        got(&dir),
        got(&zip),
        file_row_folder(&stream),
        file_row_folder("shell:Downloads"),
        file_row_folder(r"\\srv\s\a.txt"),
    );
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(
        results,
        (Some(d), None, None, None, None, None),
        "a file: its folder; a folder, a .zip, a stream, a shell name, a share: no"
    );
}

#[test]
fn sidebar_menu_entries_by_kind() {
    for kind in [
        Kind::Place,
        Kind::Bookmark {
            label: "b".into(),
            stored_target: "C:\\b".into(),
        },
        Kind::Pinned,
        Kind::Frequent,
    ] {
        let (own, hide) = side_menu(&kind);
        let ids: Vec<usize> = own.iter().map(|e| e.id).collect();
        assert!(
            ids.starts_with(&[SIDE_OPEN, SIDE_TAB, SIDE_WINDOW]),
            "{kind:?}: {ids:?}"
        );
        assert_eq!(ids.contains(&SIDE_PIN), kind != Kind::Place, "{kind:?}");
        assert_eq!(
            ids.contains(&SIDE_REMOVE),
            kind == Kind::Frequent,
            "{kind:?}"
        );
        for v in [
            "open",
            "opennewtab",
            "opennewwindow",
            "opennewprocess",
            "explore",
            "rename",
            "delete",
            "cut",
        ] {
            assert!(hide.contains(&v), "{kind:?} hides {v}");
        }
        let pins = ["pintohome", "unpinfromhome", "removefromhome"];
        assert_eq!(
            pins.iter().all(|v| hide.contains(v)),
            matches!(kind, Kind::Pinned | Kind::Frequent),
            "{kind:?}"
        );
        assert_eq!(
            pins.iter().any(|v| hide.contains(v)),
            matches!(kind, Kind::Pinned | Kind::Frequent),
            "{kind:?}"
        );
    }
}

#[test]
fn under_a_directory() {
    assert!(is_under(r"C:\Users\v\Desktop\x", r"c:\users\v\desktop"));
    assert!(is_under(r"C:\Users\v\Desktop", r"C:\Users\v\Desktop\"));
    assert!(!is_under(r"C:\Users\v\Desktop2", r"C:\Users\v\Desktop"));
    assert!(!is_under(
        "::{B2B4A4D1-2754-4140-A2EB-9A76D9D7CDC6}",
        r"C:\Users\v\Desktop"
    ));
}

#[test]
fn toggling_a_right_pane_says_which_and_whether_it_shows() {
    use RightPane::*;
    assert_eq!(toggled_note(Preview, true), "Preview pane shown");
    assert_eq!(toggled_note(Preview, false), "Preview pane hidden");
    assert_eq!(toggled_note(Details, true), "Details pane shown");
    assert_eq!(toggled_note(Details, false), "Details pane hidden");
}

#[test]
fn right_panes_exclude_each_other() {
    use RightPane::*;
    assert_eq!(right_panes(false, false, Preview), (true, false));
    assert_eq!(right_panes(false, false, Details), (false, true));
    assert_eq!(right_panes(true, false, Details), (false, true));
    assert_eq!(right_panes(false, true, Preview), (true, false));
    assert_eq!(right_panes(true, false, Preview), (false, false));
    assert_eq!(right_panes(false, true, Details), (false, false));
}

#[test]
fn details_text_rows() {
    let one = |size, modified: Option<&str>, created: Option<&str>| {
        details_text(&Info::One {
            name: "a.png".into(),
            type_text: "PNG File".into(),
            size,
            modified: modified.map(Into::into),
            created: created.map(Into::into),
        })
    };
    let t = one(Some(1536), Some("m"), None);
    assert_eq!((t.heading.as_str(), t.sub.as_str()), ("a.png", "PNG File"));
    assert_eq!(
        t.rows,
        vec![("Size", "1.5 KB".to_string()), ("Date modified", "m".to_string())]
    );
    let t = one(None, Some("m"), Some("c"));
    assert_eq!(
        t.rows,
        vec![("Date modified", "m".to_string()), ("Date created", "c".to_string())]
    );
    let t = details_text(&Info::Many {
        count: 3,
        bytes: Some(2048),
    });
    assert_eq!(
        (t.heading.as_str(), t.sub.as_str()),
        ("3 items selected", "")
    );
    assert_eq!(t.rows, vec![("Total size", "2.0 KB".to_string())]);
    assert!(
        details_text(&Info::Many {
            count: 3,
            bytes: None
        })
        .rows
        .is_empty()
    );
    for (n, sub) in [(0, "0 items"), (1, "1 item"), (12, "12 items")] {
        let t = details_text(&Info::Folder {
            name: "Docs".into(),
            count: n,
        });
        assert_eq!((t.heading.as_str(), t.sub.as_str()), ("Docs", sub));
        assert!(t.rows.is_empty());
    }
}

#[test]
fn format_time_is_local_text() {
    use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows::Win32::System::Time::SystemTimeToFileTime;
    let st = SYSTEMTIME {
        wYear: 2024,
        wMonth: 6,
        wDay: 15,
        wHour: 12,
        ..Default::default()
    };
    let mut ft = FILETIME::default();
    unsafe { SystemTimeToFileTime(&st, &mut ft).unwrap() };
    let text = format_time(&ft).expect("a date");
    assert!(text.contains("2024"), "{text}");
    assert!(
        !text
            .chars()
            .any(|c| matches!(c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}')),
        "{text:?}"
    );
}

#[test]
fn widths_clamp() {
    assert_eq!(clamp_width(10), 120);
    assert_eq!(clamp_width(300), 300);
    assert_eq!(clamp_width(5000), 600);
}

#[test]
fn storage_columns_of_a_filesystem_folder() {
    let _com = ComInit::sta();
    let f = ShellFolder::parse(&std::env::temp_dir().display().to_string()).unwrap();
    let (size, kind) = size_and_type_columns(&f.folder);
    assert!(
        size.is_some() && kind.is_some(),
        "size={size:?} type={kind:?}"
    );
    assert_ne!(size, kind);
}

#[test]
fn an_ftp_file_is_copied_for_the_preview_with_only_a_plain_extension_of_its_name() {
    assert_eq!(remote_ext("a.txt", Some(10)).as_deref(), Some("txt"));
    assert_eq!(
        remote_ext("p.PNG", Some(archive_view::MEMBER_MAX)).as_deref(),
        Some("png"),
        "a picture up to the limit"
    );
    assert_eq!(
        remote_ext("p.png", Some(archive_view::MEMBER_MAX + 1)),
        None,
        "larger than an archive member may be"
    );
    assert_eq!(
        remote_ext("doc.pdf", Some(1)),
        None,
        "only pictures and text"
    );
    for bad in ["", "txt", "x.", "x.t?t", "x.tx t", "x.txt:s"] {
        assert_eq!(remote_ext(bad, Some(1)), None, "{bad:?}");
    }
    // The copy's name is the app's own: a device name or a path in the server's name is never on disk.
    assert_eq!(remote_ext("NUL.txt", None).as_deref(), Some("txt"));
    assert_eq!(remote_ext("..\\COM1.jpg", None).as_deref(), Some("jpg"));
}

#[test]
fn the_copies_are_of_one_listing_and_cannot_be_written_over() {
    use std::os::windows::fs::OpenOptionsExt;
    let mut r = Remote::default();
    let dir = r.dir().expect("a fresh folder");
    assert!(dir.file_name().is_some_and(|n| {
        n.to_string_lossy().starts_with(&format!("filebox-ftp-{}-", std::process::id()))
    }));
    r.of_listing(7);
    let path = dir.join("1.txt");
    std::fs::write(&path, "remote text").unwrap();
    let file = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(windows::Win32::Storage::FileSystem::FILE_SHARE_READ.0)
        .open(&path)
        .unwrap();
    r.copies.insert("ftp://h/docs/\na.txt".into(), (path.clone(), file));
    assert!(
        std::fs::write(&path, "replaced").is_err(),
        "nothing else writes a copy while it is kept"
    );
    assert!(
        std::fs::remove_file(&path).is_err() && std::fs::rename(&path, dir.join("2.txt")).is_err()
    );
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "remote text",
        "the pane reads it"
    );
    assert!(
        !r.copies.contains_key("ftp://h/docs/\nA.txt"),
        "a name that differs in case is another file"
    );
    r.of_listing(7);
    assert_eq!(r.copies.len(), 1);
    r.of_listing(8);
    assert!(
        r.copies.is_empty() && !path.exists(),
        "another listing (F5) copies again"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn nav_toggle_separates_intent_from_drawer_visibility() {
    // Tree-only overlay: Ctrl+B turns the sidebar intent on and opens the drawer.
    assert_eq!(nav_toggle(false, true, true, true), (true, true));
    assert_eq!(nav_toggle(false, true, true, false), (true, true));
    // Intent on, drawer shut: the toggle only reveals, intent unchanged.
    assert_eq!(nav_toggle(true, false, true, false), (true, true));
    assert_eq!(nav_toggle(true, true, true, false), (true, true));
    // Drawer open: toggling one of two surfaces off keeps the drawer for the other.
    assert_eq!(nav_toggle(true, true, true, true), (false, true));
    // Turning the last surface off closes the drawer with it.
    assert_eq!(nav_toggle(true, false, true, true), (false, false));
    // Docked: plain intent toggle.
    assert_eq!(nav_toggle(false, false, false, false), (true, true));
    assert_eq!(nav_toggle(true, false, false, false), (false, false));
}

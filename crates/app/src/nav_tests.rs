use super::*;

fn names(n: &[&str]) -> Vec<String> {
    n.iter().map(|s| s.to_string()).collect()
}

/// The marker a delete of `sel` (rows of a..e in C:\d) leaves once it returned at `t0`, everything gone.
fn deleted(sel: &[usize], focused: Option<usize>, t0: Instant) -> Option<Deleted> {
    let rows = ["a", "b", "c", "d", "e"].map(|n| format!(r"C:\d\{n}"));
    let d = Deleted {
        folder: r"C:\d".into(),
        names: sel.iter().map(|&i| rows[i].clone()).collect(),
        next: row_taking_place(rows.len(), sel, focused).map(|i| rows[i].clone()),
        at: None,
    };
    d.over(t0, |_| true)
}

#[test]
fn a_reload_selects_the_next_row_only_after_the_users_own_delete() {
    let t0 = Instant::now();
    let soon = t0 + Duration::from_secs(1);
    let reload = |d: Option<Deleted>, replaced: &[&str]| {
        d.and_then(|d| d.next_for(true, r"c:\D", false, &names(replaced), soon))
    };
    assert_eq!(
        reload(deleted(&[1], Some(1), t0), &[r"C:\d\b"]),
        Some(r"C:\d\c".into()),
        "the next row"
    );
    assert_eq!(
        reload(deleted(&[4], Some(4), t0), &[r"C:\d\e"]),
        Some(r"C:\d\d".into()),
        "the last row went: the new last row"
    );
    assert_eq!(
        reload(None, &[r"C:\d\b"]),
        None,
        "another program removed the selected file: nothing"
    );
    // Several rows: where the focused one was (the first selected when the focus is not on one of them).
    assert_eq!(
        reload(deleted(&[0, 3], Some(3), t0), &[r"C:\d\a", r"C:\d\d"]),
        Some(r"C:\d\e".into())
    );
    assert_eq!(
        reload(
            deleted(&[0, 1, 4], Some(2), t0),
            &[r"C:\d\a", r"C:\d\b", r"C:\d\e"]
        ),
        Some(r"C:\d\c".into())
    );
    assert_eq!(
        row_taking_place(3, &[0, 1, 2], Some(1)),
        None,
        "nothing survives"
    );
    // A reload while the delete ran took part of the selection; the rest is what the next one replaces.
    assert_eq!(
        reload(deleted(&[0, 3], Some(3), t0), &[r"C:\d\d"]),
        Some(r"C:\d\e".into())
    );
    assert_eq!(
        reload(deleted(&[1], Some(1), t0), &[r"C:\d\c"]),
        None,
        "the user selected another row since"
    );
    assert_eq!(
        reload(deleted(&[1], Some(1), t0), &[]),
        None,
        "nothing was selected when the reload came"
    );
    let other = deleted(&[1], Some(1), t0)
        .and_then(|d| d.next_for(true, r"C:\elsewhere", false, &names(&[r"C:\d\b"]), soon));
    assert_eq!(other, None, "another folder");
    let late = deleted(&[1], Some(1), t0).and_then(|d| {
        d.next_for(
            true,
            r"C:\d",
            false,
            &names(&[r"C:\d\b"]),
            t0 + DELETED_WAIT,
        )
    });
    assert_eq!(late, None, "no reload came soon after the delete");
    let running = Deleted {
        at: None,
        ..deleted(&[1], Some(1), t0).unwrap()
    };
    assert_eq!(
        running.next_for(true, r"C:\d", false, &names(&[r"C:\d\b"]), soon),
        None,
        "the delete still runs"
    );
}

#[test]
fn a_cancelled_delete_disarms() {
    let t0 = Instant::now();
    let armed = Deleted {
        at: None,
        ..deleted(&[1], Some(1), t0).unwrap()
    };
    // The confirmation was cancelled: the file is still there, so an unrelated reload later (another program
    // removing it) selects nothing.
    assert!(armed.over(t0, |_| false).is_none());
    let d = Deleted {
        at: None,
        ..deleted(&[1, 2], Some(1), t0).unwrap()
    };
    assert!(
        d.over(t0, |n| n.ends_with('c')).is_some(),
        "one of them went"
    );
}

#[test]
fn a_navigation_or_home_never_selects_after_a_delete() {
    let t0 = Instant::now();
    let soon = t0 + Duration::from_secs(1);
    let replaced = names(&[r"C:\d\b"]);
    // A navigation (and Back to the folder) consumes the marker without selecting.
    assert_eq!(
        deleted(&[1], Some(1), t0).and_then(|d| d.next_for(false, r"C:\d", false, &replaced, soon)),
        None
    );
    // On Home and Quick Access the list behind the page would select a row the page does not show there.
    let home = Deleted {
        folder: HOME.into(),
        ..deleted(&[1], Some(1), t0).unwrap()
    };
    assert_eq!(home.next_for(true, HOME, true, &replaced, soon), None);
}

#[test]
fn find_tab_follows_the_tab_not_its_old_index() {
    let tabs: Vec<Arc<AtomicU64>> = (0..3).map(|_| Arc::default()).collect();
    let id = tabs[2].clone();
    assert_eq!(find_tab(tabs.iter(), &id), Some(2));
    let after_close: Vec<_> = tabs[1..].to_vec();
    assert_eq!(
        find_tab(after_close.iter(), &id),
        Some(1),
        "a tab before it closed"
    );
    assert_eq!(find_tab(tabs[..2].iter(), &id), None, "it closed");
}

#[test]
fn only_libraries_and_archives_sort_on_the_ui_thread() {
    let dir = std::env::temp_dir().join(format!("filebox-test-sorts-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let zip = dir.join("a.zip");
    std::fs::write(&zip, b"PK\x05\x06").unwrap();
    let d = dir.to_string_lossy();
    assert!(!sorts_on_ui_thread(&d), "a plain directory");
    assert!(sorts_on_ui_thread(&zip.to_string_lossy()));
    assert!(
        sorts_on_ui_thread(&format!("{d}\\a.zip\\sub\\deeper")),
        "a folder inside the archive"
    );
    assert!(sorts_on_ui_thread(
        "::{031E4825-7B94-4DC3-B131-E946B44C8DD5}"
    ));
    assert!(sorts_on_ui_thread(
        "::{031E4825-7B94-4DC3-B131-E946B44C8DD5}\\Documents.library-ms"
    ));
    assert!(sorts_on_ui_thread(
        "C:\\Users\\u\\AppData\\Roaming\\Microsoft\\Windows\\Libraries\\Music.library-ms"
    ));
    for loader in [
        "::{645FF040-5081-101B-9F08-00AA002F954E}",
        "::{20D04FE0-3AEA-1069-A2D8-08002B30309D}",
        "::{F02C1A0D-BE21-4350-88B0-7367FC96EF3C}",
        "::{26EE0668-A00A-44D7-9371-BEB064C98683}\\0",
    ] {
        assert!(!sorts_on_ui_thread(loader), "{loader}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn history_jump_keeps_order() {
    let mut b = vec!["A", "B", "D", "E"];
    assert_eq!(take_steps(&mut b, 3), Some(("B", vec!["E", "D"])));
    assert_eq!(b, ["A"]);
    let mut f = vec![];
    land(&mut f, "C", vec!["E", "D"]);
    assert_eq!(
        (f.pop(), f.pop(), f.pop()),
        (Some("D"), Some("E"), Some("C"))
    );
    assert_eq!(take_steps(&mut b, 0), None);
    assert_eq!(take_steps(&mut b, 9), None);
    assert_eq!(b, ["A"]);
}

#[test]
fn a_back_given_up_puts_its_history_back() {
    let mut b = vec!["A", "B", "C", "D"];
    let (dest, skipped) = take_steps(&mut b, 3).unwrap();
    assert_eq!(b, ["A"]);
    put_back(&mut b, dest, skipped);
    assert_eq!(b, ["A", "B", "C", "D"]);
}

#[test]
fn jumps_given_up_together_put_the_whole_history_back() {
    // root, docs, out: Back, Back, then Stop.
    let (mut back, mut forward) = (vec!["root", "docs"], Vec::<&str>::new());
    let (dest, skipped) = jump_from(&mut back, &mut forward, None, true, 1).unwrap();
    assert_eq!(
        (dest, &skipped[..], &back[..]),
        ("docs", &[][..], &["root"][..])
    );
    let (dest, skipped) = jump_from(
        &mut back,
        &mut forward,
        Some((true, dest, skipped)),
        true,
        1,
    )
    .unwrap();
    assert_eq!(
        (dest, &skipped[..]),
        ("root", &["docs"][..]),
        "two steps from where the first started"
    );
    let mut stopped = back.clone();
    put_back(&mut stopped, dest, skipped.clone());
    assert_eq!(
        stopped,
        ["root", "docs"],
        "Stop: the next Back is docs again"
    );
    land(&mut forward, "out", skipped);
    assert_eq!(
        forward,
        ["out", "docs"],
        "landed on root: Forward goes to docs, then out"
    );
    // Back then Forward: the Back's entry goes back before the Forward is taken.
    let (mut back, mut forward) = (vec!["a", "b"], vec!["x"]);
    let first = jump_from(&mut back, &mut forward, None, true, 1).unwrap();
    let (dest, skipped) = jump_from(
        &mut back,
        &mut forward,
        Some((true, first.0, first.1)),
        false,
        1,
    )
    .unwrap();
    assert_eq!(
        (dest, skipped.len(), &back[..], forward.len()),
        ("x", 0, &["a", "b"][..], 0)
    );
}

#[test]
fn a_question_is_not_asked_for_a_load_given_up() {
    // Superseded before the second question: no listing, so no question, and the first answer stands.
    let target = Target::Name(std::env::temp_dir().to_string_lossy().into_owned());
    assert!(
        ask_again(target.clone(), 0, || false),
        "a folder that lists, asked again"
    );
    assert!(
        !ask_again(target, 0, || true),
        "given up: not listed, not asked"
    );
}

#[test]
fn a_load_turns_slow_after_a_second_and_is_told_once() {
    let mut l = Loading {
        name: "x".into(),
        parsing: r"\\h\x".into(),
        reuse: true,
        visit: false,
        since: Instant::now(),
        history: History::Push,
        said: false,
        step: None,
    };
    assert!(!l.slow() && !l.tell_now(), "a quick load says nothing");
    l.since = Instant::now().checked_sub(SLOW_DELAY).unwrap();
    assert!(l.slow() && l.tell_now());
    assert!(!l.tell_now(), "once per load");
}

#[test]
fn back_cancels_only_a_forward_step_in_flight() {
    assert!(back_cancels_load(Some(History::Push), true));
    // Nothing on screen to stay on, nothing loading, or a load whose history already moved: a normal Back.
    assert!(!back_cancels_load(Some(History::Push), false));
    assert!(!back_cancels_load(None, true));
    for h in [History::Back, History::Forward, History::Refresh] {
        assert!(!back_cancels_load(Some(h), true));
    }
}

#[test]
fn history_menu_rows() {
    assert_eq!(
        history_entries(&["A", "R&D"]),
        [(1, "R&&D".to_string()), (2, "A".to_string())]
    );
    assert_eq!(history_entries(&["x"; 20]).len(), 16);
}

#[test]
fn to_close_rules() {
    assert_eq!(to_close(4, 1, true), [3, 2, 0]);
    assert_eq!(to_close(4, 1, false), [3, 2]);
    assert!(to_close(4, 3, false).is_empty());
    assert!(to_close(1, 0, true).is_empty());
}

#[test]
fn a_folder_that_is_gone_leaves_for_its_nearest_parent_and_a_sleeping_share_stays() {
    let world = |map: &'static [(&'static str, Found)]| {
        move |p: &str| {
            map.iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(p.trim_end_matches('\\')))
                .map_or(Found::Missing, |(_, f)| *f)
        }
    };
    // Deleted, or renamed elsewhere: the nearest parent that is there.
    let w = world(&[(r"C:\w", Found::Folder), (r"C:", Found::Folder)]);
    assert_eq!(gone_to(r"C:\w\a\b", w), Some(r"C:\w".into()));
    // There, may not be read, a file: the tab stays.
    assert_eq!(gone_to(r"C:\w", w), None);
    let w = world(&[(r"C:\w\x", Found::Other), (r"C:\w", Found::Folder)]);
    assert_eq!(gone_to(r"C:\w\x", w), None, "access denied is not gone");
    assert_eq!(
        gone_to(r"C:\w\x\a", w),
        None,
        "inside an archive: a file above it"
    );
    // Its drive removed: This PC.
    let w = world(&[(r"E:\w", Found::NoDrive), (r"E:", Found::NoDrive)]);
    assert_eq!(gone_to(r"E:\w", w), Some(ui::THIS_PC.into()));
    let w = world(&[]);
    assert_eq!(
        gone_to(r"E:\w\a", w),
        Some(ui::THIS_PC.into()),
        "nothing on the way answers that it is there"
    );
    // A share: its folder deleted while the share answers goes up; a share that does not answer stays.
    let w = world(&[(r"\\srv\share", Found::Folder)]);
    assert_eq!(gone_to(r"\\srv\share\a\b", w), Some(r"\\srv\share\".into()));
    let w = world(&[
        (r"\\srv\share\a\b", Found::Other),
        (r"\\srv\share\a", Found::Other),
        (r"\\srv\share", Found::Other),
    ]);
    assert_eq!(gone_to(r"\\srv\share\a\b", w), None, "asleep or slow");
    let w = world(&[(r"\\srv\share", Found::Other)]);
    assert_eq!(
        gone_to(r"\\srv\share\a\b", w),
        None,
        "gone below a share that does not answer: not judged"
    );
    // The real machine: a folder that is there, one that is not, and a drive letter with nothing behind it.
    let tmp = std::env::temp_dir();
    assert_eq!(found(&tmp.display().to_string()), Found::Folder);
    assert_eq!(
        found(&tmp.join("filebox-no-such-folder").display().to_string()),
        Found::Missing
    );
    let missing = tmp.join("filebox-no-such-folder");
    assert_eq!(
        gone_to(&missing.join("a").display().to_string(), found),
        missing.parent().map(|p| p.display().to_string())
    );
}

#[test]
fn destinations_resolve_namespace_names_and_keep_typed_paths() {
    let _com = ComInit::sta();
    let (name, parsing) = destination(&Target::Name(format!("shell:{HOME}")));
    assert_eq!(parsing, HOME);
    assert!(
        !name.is_empty() && !name.starts_with("shell:"),
        "the shell's (localized) name: {name:?}"
    );
    let pc = ShellFolder::parse("shell:MyComputerFolder").unwrap();
    assert_eq!(
        destination(&Target::Pidl(pc.pidl.clone())),
        (pc.name.clone(), pc.parsing_name.clone())
    );
    // Search results no longer kept go back to the folder searched.
    assert_eq!(
        destination(&Target::Search(9, pc.pidl.clone())),
        (pc.name.clone(), pc.parsing_name.clone())
    );
    let typed = r"C:\x\a.rar\docs".to_string();
    assert_eq!(
        destination(&Target::Name(typed.clone())),
        (typed.clone(), typed)
    );
    let bad = "shell:NoSuchFolder".to_string();
    assert_eq!(destination(&Target::Name(bad.clone())), (bad.clone(), bad));
}

#[test]
fn typed_addresses_expand_environment_names() {
    let get = |n: &str| match n.to_ascii_uppercase().as_str() {
        "TEMP" => Some(r"C:\T".to_string()),
        "USERPROFILE" => Some(r"C:\Users\u".to_string()),
        _ => None,
    };
    assert_eq!(expand_env("%TEMP%", get), r"C:\T");
    assert_eq!(
        expand_env(r"%userprofile%\Documents", get),
        r"C:\Users\u\Documents"
    );
    assert_eq!(expand_env(r"%TEMP%\%USERPROFILE%", get), r"C:\T\C:\Users\u");
    assert_eq!(
        expand_env(r"%NOPE%\x", get),
        r"%NOPE%\x",
        "unknown names stay"
    );
    assert_eq!(expand_env("100% sure", get), "100% sure");
    assert_eq!(expand_env("a%%b", get), "a%%b");
    assert_eq!(expand_env(r"C:\plain", get), r"C:\plain");
}

#[test]
fn home_falls_back_to_this_pc_and_nothing_else_does() {
    assert_eq!(
        fallback_of(settings::HOME_START),
        Some("shell:MyComputerFolder")
    );
    assert_eq!(
        fallback_of(&settings::HOME_START.to_ascii_lowercase()),
        Some("shell:MyComputerFolder")
    );
    for other in [r"C:\", "shell:MyComputerFolder", HOME, r"\\server\share"] {
        assert_eq!(fallback_of(other), None, "{other}");
    }
}

#[test]
fn destination_of_an_unreachable_share_touches_no_network() {
    // A non-routable address: any SMB or DNS attempt would take seconds before failing.
    let unc = r"\\10.255.255.1\share\folder".to_string();
    let t = Instant::now();
    assert_eq!(destination(&Target::Name(unc.clone())), (unc.clone(), unc));
    assert!(
        t.elapsed() < Duration::from_millis(200),
        "{:?}",
        t.elapsed()
    );
}

#[test]
fn a_zip_opened_as_a_folder_is_no_folder_for_apply_to_folders() {
    let _com = ComInit::sta();
    let dir = std::env::temp_dir().join(format!("filebox-nav-fsfolder-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let zip = dir.join("e.zip");
    std::fs::write(&zip, [b"PK\x05\x06".as_slice(), &[0u8; 18]].concat()).unwrap();
    let is =
        |p: &std::path::Path| is_fs_folder(&ShellFolder::parse(&p.display().to_string()).unwrap());
    let got = (is(&dir), is(&zip), is(std::path::Path::new("C:\\")));
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(got, (true, false, true));
    assert!(!is_fs_folder(
        &ShellFolder::parse("shell:MyComputerFolder").unwrap()
    ));
}

#[test]
fn ctrl_double_click_opens_folders_in_a_tab() {
    assert!(opens_tab(true, true, false));
    assert!(!opens_tab(true, false, false));
    assert!(!opens_tab(false, true, false));
    assert!(!opens_tab(true, true, true));
}

fn shell_listing(dir: &std::path::Path, sort: (u32, bool)) -> Listing {
    match load(
        Target::Name(dir.display().to_string()),
        (true, true),
        Some((sort.0, sort.1, None)),
        &[],
        &|| false,
    ) {
        Ok(Loaded {
            source: Source::Shell(l),
            ..
        }) => l,
        _ => panic!("a shell listing"),
    }
}

#[test]
fn this_pc_with_no_memory_opens_in_tiles_grouped_with_counts() {
    let _com = ComInit::mta();
    let loaded = load(
        Target::Name("shell:MyComputerFolder".into()),
        (false, false),
        None,
        &[],
        &|| false,
    );
    let Ok(Loaded {
        source: Source::Shell(l),
        ..
    }) = loaded
    else {
        panic!("This PC lists")
    };
    assert!(matches!(l.presentation.view(), Some(views::View::Tiles)));
    assert_eq!(l.title_counts(), None, "devices are not a filesystem split");
    assert_eq!(l.composition(), None);
    assert!(l.group.is_some(), "grouped by item type");
    // The count is added once, in the header, by the code every grouping shares.
    let header = l.header(0).unwrap_or_default();
    assert!(
        header.starts_with(&format!("{} (", tr("group.pc.devices")))
            && header.ends_with(')')
            && header.matches('(').count() == 1,
        "{header}"
    );
    assert!(
        l.groups.first().is_some_and(|g| g.0 == tr("group.pc.devices") && g.1 == 0),
        "{:?}",
        l.groups
    );
    // What the user chose for the folder wins.
    let kept = [(
        l.folder.parsing_name.clone(),
        session::FolderView {
            view: "details".into(),
            sort: (0, false),
            group: None,
            cols: Vec::new(),
            density: String::new(),
        },
    )];
    let loaded = load(
        Target::Name("shell:MyComputerFolder".into()),
        (false, false),
        None,
        &kept,
        &|| false,
    );
    let Ok(Loaded {
        source: Source::Shell(l),
        ..
    }) = loaded
    else {
        panic!("This PC lists")
    };
    assert!(
        matches!(l.presentation.view(), Some(views::View::Details))
            && l.group.is_none()
            && l.groups.is_empty()
    );
}

#[test]
fn load_sorts_on_the_worker_and_caches_cells_and_sorting_keeps_each_items_icon() {
    let _com = ComInit::mta();
    let dir = std::env::temp_dir().join(format!("filebox-nav-load-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    for n in ["c.txt", "a.txt", "b.txt"] {
        std::fs::write(dir.join(n), b"x").unwrap();
    }
    let names = |l: &Listing| {
        l.items
            .iter()
            .map(|i| i.display_name().trim_end_matches(".txt").to_string())
            .collect::<Vec<_>>()
    };
    let l = shell_listing(&dir, (0, false));
    assert_eq!(
        names(&l),
        ["sub", "a", "b", "c"],
        "folders first, then by name"
    );
    assert_eq!(
        l.icons,
        vec![ICON_UNKNOWN; 4],
        "no icon is looked up before the folder shows"
    );
    assert_eq!(
        names(&shell_listing(&dir, (0, true))),
        ["c", "b", "a", "sub"]
    );

    let src = Source::Shell(l);
    let Source::Shell(l) = &src else {
        unreachable!()
    };
    assert!(
        l.cells.iter().all(|row| row.get().is_none()),
        "rows wait until asked for"
    );
    let name = src.text(1, 0);
    assert_eq!(src.text(1, 0), name);
    assert_eq!(l.cells[1].get().unwrap()[0].get(), Some(&name));
    assert!(
        l.cells[1].get().unwrap().get(1).is_none_or(|c| c.get().is_none()),
        "other cells wait until asked for"
    );
    assert!(l.cells[2].get().is_none(), "other rows too");
    assert_eq!(src.text(9, 0), "");
    let mut src = src;
    let Source::Shell(l) = &mut src else {
        unreachable!()
    };
    l.icons[1] = 42;
    l.sort_desc = true;
    unsafe { sort_listing(l, None) };
    assert!(l.cells[1].get().is_none(), "sorting moves the rows");
    let unknown = l.icons.iter().filter(|&&i| i == ICON_UNKNOWN).count();
    assert_eq!(
        (names(l)[2].as_str(), l.icons[2], unknown),
        ("a", 42, 3),
        "a keeps its icon"
    );
    assert!(
        load(
            Target::Name(dir.display().to_string()),
            (true, true),
            Some((0, false, None)),
            &[],
            &|| true
        )
        .is_err(),
        "superseded"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn pictures_folders_open_in_large_icons_and_every_other_folder_as_before() {
    let roots = [r"C:\Users\x\Pictures".to_string(), r"D:\Videos\".to_string()];
    let view = |p: &str| default_view(p, &roots);
    for inside in [
        r"C:\Users\x\Pictures",
        r"c:\users\X\PICTURES\",
        r"C:\Users\x\Pictures\2024\Trip",
        r"D:\Videos",
        r"d:\videos\clips",
    ] {
        assert_eq!(view(inside), Some(views::View::Icons), "{inside}");
    }
    for outside in [
        r"C:\Users\x\Pictures2",
        r"C:\Users\x",
        r"C:\Users\x\Documents\Pictures",
        r"D:\Videos2\a",
        r"E:\",
        "",
    ] {
        assert_eq!(view(outside), None, "{outside}");
    }
    assert_eq!(
        (
            kind_of(r"C:\Users\x\Pictures\a", &roots),
            kind_of(r"C:\Windows", &roots)
        ),
        (FolderKind::Pictures, FolderKind::General)
    );
    assert_eq!(view(r"C:\Users\x\Pictures"), Some(views::View::Icons));
    assert_eq!(
        default_view(r"C:\Users\x\Pictures", &[]),
        None,
        "no known folders, no default"
    );
    assert_ne!(FolderKind::Pictures.key(), FolderKind::General.key());
}

#[test]
fn the_title_shows_the_full_path_only_for_file_system_folders_when_asked() {
    assert_eq!(window_title(false, "Docs", r"C:\Users\x\Docs"), "Docs");
    assert_eq!(
        window_title(true, "Docs", r"C:\Users\x\Docs"),
        r"C:\Users\x\Docs"
    );
    assert_eq!(
        window_title(true, "Share", r"\\srv\share\a"),
        r"\\srv\share\a"
    );
    assert_eq!(
        window_title(true, "This PC", "::{20D04FE0-3AEA-1069-A2D8-08002B30309D}"),
        "This PC"
    );
    assert_eq!(window_title(true, "Search: x", ""), "Search: x");
}

#[test]
fn default_sort_is_name_except_downloads_newest_first() {
    let _com = ComInit::mta();
    let l = shell_listing(&std::env::temp_dir(), (0, false));
    let date = l
        .columns
        .iter()
        .find(|c| c.kind == SHCOLSTATE_TYPE_DATE)
        .expect("a date column")
        .index;
    assert_eq!(
        default_sort(&std::env::temp_dir().display().to_string(), &l.columns),
        (0, false, None)
    );
    let dl = panes::known_folder(&FOLDERID_Downloads).unwrap();
    let everywhere = [(
        session::DEFAULT_GENERAL.to_string(),
        session::FolderView {
            view: "tiles".into(),
            sort: (0, false),
            group: None,
            cols: Vec::new(),
            density: String::new(),
        },
    )];
    let view = |p: &str| match load(
        Target::Name(p.into()),
        (false, false),
        None,
        &everywhere,
        &|| false,
    ) {
        Ok(Loaded {
            source: Source::Shell(l),
            ..
        }) => (l.presentation.view(), l.sort_desc),
        _ => panic!("{p} lists"),
    };
    assert_eq!(
        view(&std::env::temp_dir().display().to_string()),
        (Some(views::View::Tiles), false),
        "Apply to Folders reaches a folder with no memory"
    );
    assert_eq!(view(&dl), (None, true), "but not Downloads");
    assert_eq!(default_sort(&dl, &l.columns), (date, true, Some(date)));
    assert_eq!(
        default_sort(&format!("{}\\", dl.to_uppercase()), &l.columns),
        (date, true, Some(date)),
        "case and trailing backslash"
    );
}

/// Days since 1601-01-01 of a date, as Windows counts them (independent of `civil`).
fn day(y: u16, m: u16, d: u16) -> i64 {
    let mut ft = FILETIME::default();
    unsafe {
        SystemTimeToFileTime(
            &SYSTEMTIME {
                wYear: y,
                wMonth: m,
                wDay: d,
                ..Default::default()
            },
            &mut ft,
        )
    }
    .unwrap();
    ((ft.dwHighDateTime as i64) << 32 | ft.dwLowDateTime as i64) / 864_000_000_000
}

#[test]
fn civil_epoch_is_monday_1601() {
    assert_eq!((day(1601, 1, 1), civil(0)), (0, (1601, 1, 1)));
    assert_eq!(day(2026, 10, 12) % 7, 0, "a Monday");
    for (y, m, d) in [
        (1601, 12, 31),
        (1700, 3, 1),
        (1900, 2, 28),
        (2000, 2, 29),
        (2024, 12, 31),
        (2026, 10, 13),
        (2028, 2, 29),
        (2100, 3, 1),
    ] {
        assert_eq!(civil(day(y, m, d)), (y as i64, m as i64, d as i64));
    }
}

#[test]
fn date_groups_like_explorer() {
    let today = day(2026, 10, 13); // a Tuesday
    let g = |y, m, d, week_start| tr(DATE_GROUPS[date_group(day(y, m, d), today, week_start)]);
    let monday = [
        ((2026, 10, 14), "In the future"),
        ((2026, 10, 13), "Today"),
        ((2026, 10, 12), "Yesterday"),
        ((2026, 10, 11), "Last week"),
        ((2026, 10, 5), "Last week"),
        ((2026, 10, 4), "Earlier this month"),
        ((2026, 10, 1), "Earlier this month"),
        ((2026, 9, 30), "Last month"),
        ((2026, 9, 1), "Last month"),
        ((2026, 8, 31), "Earlier this year"),
        ((2026, 1, 1), "Earlier this year"),
        ((2025, 12, 31), "A long time ago"),
    ];
    for ((y, m, d), want) in monday {
        assert_eq!(g(y, m, d, 0), want, "{y}-{m}-{d}");
    }
    // Weeks that start on Sunday: the 11th is this week's.
    assert_eq!(g(2026, 10, 11, 6), "Earlier this week");
    assert_eq!(g(2026, 10, 4, 6), "Last week");
    assert_eq!(g(2026, 10, 3, 6), "Earlier this month");
}

#[test]
fn date_group_edges() {
    let g = |d, today| tr(DATE_GROUPS[date_group(d, today, 0)]);
    // Today starts the week: the day before is Yesterday, the one before that last week.
    assert_eq!(g(day(2026, 10, 11), day(2026, 10, 12)), "Yesterday");
    assert_eq!(g(day(2026, 10, 10), day(2026, 10, 12)), "Last week");
    let today = day(2026, 1, 2);
    assert_eq!(g(day(2025, 12, 31), today), "Earlier this week");
    assert_eq!(g(day(2025, 12, 22), today), "Last week");
    assert_eq!(g(day(2025, 12, 15), today), "Last month");
    assert_eq!(g(day(2025, 11, 30), today), "A long time ago");
    assert_eq!(g(day(2028, 2, 29), day(2028, 3, 1)), "Yesterday");
    assert_eq!(g(day(2028, 2, 1), day(2028, 3, 1)), "Last month");
}

#[test]
fn group_rows_contiguous_stable() {
    let names = |rows: &[(&'static str, usize)]| rows.iter().map(|r| r.0).collect::<Vec<_>>();
    // The shell's order (folders F first) with each row's group rank; newest first is the lowest rank first.
    let mut rows = vec![("F1", 2), ("F2", 1), ("a", 1), ("b", 2), ("c", 8), ("d", 2)];
    assert_eq!(
        group_rows(&mut rows, |r| r.1, true),
        [(1, 0), (2, 2), (8, 5)]
    );
    assert_eq!(names(&rows), ["F2", "a", "F1", "b", "d", "c"]);
    let mut rows = vec![("F1", 2), ("F2", 1), ("c", 8), ("b", 2), ("a", 1)];
    assert_eq!(
        group_rows(&mut rows, |r| r.1, false),
        [(8, 0), (2, 1), (1, 3)]
    );
    assert_eq!(names(&rows), ["c", "F1", "b", "F2", "a"]);
    assert!(group_rows(&mut Vec::<u8>::new(), |_| 0, true).is_empty());
}

#[test]
fn group_headers_count_their_rows_once() {
    assert_eq!(group_header("Today", 0, 4), "Today (4)");
    assert_eq!(
        group_header("Large (128 MB - 1 GB)", 4, 5),
        "Large (128 MB - 1 GB) (1)",
        "a label with its own brackets"
    );
}

#[test]
fn rows_in_a_folded_group() {
    let groups = vec![
        ("Today".to_string(), 0),
        ("Last week".to_string(), 4),
        ("Long ago".to_string(), 6),
    ];
    let folded: std::collections::HashSet<String> = ["Last week".to_string()].into();
    let rows: Vec<bool> = (0..9).map(|r| in_folded(&groups, &folded, r)).collect();
    assert_eq!(
        rows,
        [false, false, false, false, true, true, false, false, false]
    );
    assert!(
        !in_folded(&groups, &Default::default(), 4),
        "nothing folded"
    );
    assert!(!in_folded(&[], &folded, 0), "no groups");
}

/// Two filtered columns' ranks and labels: column 7 by letter, column 9 by size class.
fn ranked() -> Vec<(Vec<usize>, Vec<String>)> {
    let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    vec![
        (vec![0, 1, 0, 2, 1], s(&["A", "B", "C"])),
        (vec![0, 0, 1, 1, 1], s(&["Big", "Small"])),
    ]
}

#[test]
fn filters_split_the_items_by_their_labels() {
    let f = |col: u32, labels: &[&str]| {
        (
            col,
            labels.iter().map(|x| x.to_string()).collect::<Vec<_>>(),
        )
    };
    let ranked = ranked();
    // One column: items 0 and 2 are "A".
    assert_eq!(
        resolve_filters(&[f(7, &["A"])], &ranked[..1], 5),
        [true, false, true, false, false]
    );
    // Two labels of a column pass either; two columns must both pass.
    assert_eq!(
        resolve_filters(&[f(7, &["A", "C"])], &ranked[..1], 5),
        [true, false, true, true, false]
    );
    assert_eq!(
        resolve_filters(&[f(7, &["A", "B"]), f(9, &["Small"])], &ranked, 5),
        [false, false, true, false, true],
        "A or B, and Small"
    );
}

#[test]
fn a_label_that_no_longer_exists_only_stops_matching() {
    let f = |col: u32, labels: &[&str]| {
        (
            col,
            labels.iter().map(|x| x.to_string()).collect::<Vec<_>>(),
        )
    };
    let ranked = ranked();
    // "Z" is no column value now: it matches nothing, "B" still does.
    assert_eq!(
        resolve_filters(&[f(7, &["Z", "B"])], &ranked[..1], 5),
        [false, true, false, false, true]
    );
    // Every item that passed is gone (deleted): the filter still holds the others back, the list is empty.
    assert_eq!(
        resolve_filters(&[f(7, &["Z"]), f(9, &["Big"])], &ranked, 5),
        [false; 5]
    );
    // Cleared: no filters, all pass.
    assert_eq!(resolve_filters(&[], &[], 3), [true; 3]);
}

#[test]
fn a_filter_offers_each_label_present_in_rank_order_up_to_200() {
    let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    assert_eq!(
        present_labels(&[2, 0, 2, 0], &s(&["New", "Mid", "Old"])),
        ["New", "Old"],
        "Mid has no item"
    );
    assert!(present_labels(&[], &s(&["a"])).is_empty());
    let table: Vec<String> = (0..300).map(|i| format!("t{i:03}")).collect();
    let ranks: Vec<usize> = (0..300).rev().collect();
    let all = present_labels(&ranks, &table);
    assert_eq!(
        (all.len(), all[0].as_str(), all[199].as_str()),
        (200, "t000", "t199")
    );
}

#[test]
fn a_column_the_menu_lacks_is_asked_for_by_its_index() {
    // The layout of a folder (or a type default) holds a "More..." column, 41; 0 and the menu's own are not extra.
    assert_eq!(
        extra_wanted(
            &[0, 1, 2, 3],
            &[(0, 300), (41, 0), (2, 80), (41, 0), (55, 0)]
        ),
        [41, 41, 55]
    );
    assert!(extra_wanted(&[0, 1], &[(0, 0), (1, 0)]).is_empty());
    // chosen_columns keeps it once the folder has offered it.
    assert_eq!(
        chosen_columns(&[0, 1, 2, 3, 41], &[(41, 0), (2, 0), (55, 0)]),
        [0, 41, 2],
        "55 is offered by no one"
    );
}

#[test]
fn the_filters_of_a_listing_hold_items_back_and_bring_them_back() {
    let _com = ComInit::mta();
    let dir = std::env::temp_dir().join(format!("filebox-nav-filter-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    for n in ["a.txt", "b.txt", "c.md"] {
        std::fs::write(dir.join(n), b"x").unwrap();
    }
    let mut l = shell_listing(&dir, (0, false));
    assert_eq!(l.title_counts(), Some((1, 3)));
    assert_eq!(l.composition().unwrap().doc_code, 3);
    let type_col = panes::size_and_type_columns(&l.folder.folder).1.expect("a type column");
    let txt = l
        .items
        .iter()
        .find(|i| i.file_name() == "a.txt")
        .map(|i| i.detail(type_col))
        .unwrap();
    let offered = unsafe { filter_values(&l, type_col, None) };
    assert!(
        offered.len() == 3 && offered.contains(&txt),
        "folder, text and Markdown: {offered:?}"
    );
    l.filters = vec![(type_col, vec![txt.clone()])];
    unsafe { apply_filters(&mut l, None) };
    assert_eq!(l.title_counts(), Some((0, 2)));
    assert_eq!(l.composition().unwrap().doc_code, 2);
    let names = |l: &Listing| l.items.iter().map(|i| i.file_name()).collect::<Vec<_>>();
    assert_eq!(
        (names(&l), l.held.len(), l.icons.len(), l.cells.len()),
        (vec!["a.txt".to_string(), "b.txt".to_string()], 2, 2, 2)
    );
    assert_eq!(
        unsafe { filter_values(&l, type_col, None) },
        offered,
        "the values count what is held back too"
    );
    // The same filters again change nothing; another label brings the Markdown file in.
    unsafe { apply_filters(&mut l, None) };
    assert_eq!((l.items.len(), l.held.len()), (2, 2));
    assert_eq!(l.title_counts(), Some((0, 2)));
    let md = l
        .held
        .iter()
        .find(|i| i.file_name() == "c.md")
        .map(|i| i.detail(type_col))
        .unwrap();
    l.filters = vec![(type_col, vec![txt.clone(), md])];
    unsafe { apply_filters(&mut l, None) };
    assert_eq!(
        (names(&l), l.held.len()),
        (
            vec!["a.txt".to_string(), "b.txt".to_string(), "c.md".to_string()],
            1
        ),
        "sorted again, the folder held back"
    );
    assert_eq!(l.title_counts(), Some((0, 3)));
    assert_eq!(l.composition().unwrap().doc_code, 3);
    // A label no item has stays a filter and holds every item back ("0 of 4 items"); clearing brings everything back.
    l.filters = vec![(type_col, vec!["No such type".to_string()])];
    unsafe { apply_filters(&mut l, None) };
    assert_eq!((l.items.len(), l.held.len(), l.filters.len()), (0, 4, 1));
    assert_eq!(l.title_counts(), Some((0, 0)));
    assert_eq!(l.composition().unwrap().files, 0);
    l.filters.clear();
    unsafe { apply_filters(&mut l, None) };
    assert_eq!((l.items.len(), l.held.len(), l.filters.len()), (4, 0, 0));
    assert_eq!(l.title_counts(), Some((1, 3)));
    assert_eq!(l.composition().unwrap().doc_code, 3);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn toggled_columns() {
    let base = [(0, 300), (3, 100)];
    assert_eq!(toggled(&base, 2), [(0, 300), (3, 100), (2, 0)]);
    assert_eq!(toggled(&base, 3), [(0, 300)]);
    assert_eq!(toggled(&base, 0), base);
}

#[test]
fn chosen_columns_keep_name_first() {
    assert_eq!(
        chosen_columns(
            &[0, 1, 2, 3, 4, 10],
            &[(3, 0), (0, 0), (2, 0), (99, 0), (3, 0)]
        ),
        [0, 3, 2]
    );
    assert_eq!(chosen_columns(&[0, 1], &[]), [0]);
}

#[test]
fn default_columns_come_from_the_solver() {
    // All configured columns retain their constraint floors under overflow.
    let density = crate::layout::Density::Balanced;
    let spacing = crate::layout::spacing(1024, 13.0, 0, density);
    let m = crate::layout::Measurements {
        name: Some(180),
        kind: Some(90),
        date: Some(110),
        size: Some(60),
    };
    let wide = crate::layout::columns(826, 13.0, &spacing, &m);
    assert!(
        wide.width_of(crate::layout::ColumnId::Name) > wide.width_of(crate::layout::ColumnId::Type)
    );
    assert!(wide.row_width <= 826);
    let narrow = crate::layout::columns(300, 13.0, &spacing, &m);
    assert!(narrow.width_of(crate::layout::ColumnId::Type) > 0);
    assert!(narrow.row_width > 300);
    assert!(narrow.width_of(crate::layout::ColumnId::Name) > 0);
}

#[test]
fn search_columns_share_the_same_solver() {
    use crate::layout::{ColumnId, column_spec, solve_column_widths};
    let specs = [ColumnId::Name, ColumnId::Path, ColumnId::Type, ColumnId::Size]
        .map(|id| column_spec(id, 13.0, 65, 120, 26));
    let narrow = solve_column_widths(&specs, 200);
    assert_eq!(narrow, specs.iter().map(|s| s.min).collect::<Vec<_>>());
    let wide = solve_column_widths(&specs, 1000);
    assert!(wide.iter().sum::<i32>() <= 1000);
    assert!(wide[1] >= narrow[1]);
    assert!(wide[3] >= narrow[3]);
}

#[test]
fn layout_round_trip() {
    let layout = [(3, 100), (0, 300), (2, 90)];
    assert_eq!(display_order(&layout, &[0, 3, 2]), [1, 0, 2]);
    assert_eq!(layout_of(&[1, 0, 2], &[0, 3, 2], &[300, 100, 90]), layout);
    assert_eq!(display_order(&[(9, 1)], &[0, 3]), [0, 1]);
    assert_eq!(display_order(&[(3, 1), (3, 2)], &[0, 3]), [1, 0]);
}

#[test]
fn size_groups_like_explorer() {
    let g = |folder, b| tr(SIZE_GROUPS[size_group(folder, b)]);
    assert_eq!(g(false, Some(0)), "Empty (0 KB)");
    for b in [1, 16 * 1024 - 1] {
        assert_eq!(g(false, Some(b)), "Tiny (0 - 16 KB)");
    }
    assert_eq!(g(false, Some(16 * 1024)), "Small (16 KB - 1 MB)");
    assert_eq!(g(false, Some(1 << 20)), "Medium (1 - 128 MB)");
    assert_eq!(g(false, Some(128 << 20)), "Large (128 MB - 1 GB)");
    assert_eq!(g(false, Some(1 << 30)), "Huge (1 - 4 GB)");
    assert_eq!(g(false, Some(4 << 30)), "Huge (1 - 4 GB)");
    assert_eq!(g(false, Some((4 << 30) + 1)), "Gigantic (> 4 GB)");
    assert_eq!(g(true, Some(0)), "Unspecified");
    assert_eq!(g(false, None), "Unspecified");
}

#[test]
fn name_groups() {
    for (n, g) in [
        ("alpha", "A"),
        ("Ébène", "É"),
        ("42.txt", "0 - 9"),
        ("_x", "Other"),
        ("", "Other"),
    ] {
        assert_eq!(name_group(n), g, "{n}");
    }
}

#[test]
fn text_ranks_put_unspecified_last() {
    let s = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    assert_eq!(
        text_ranks(s(&["Text Document", "", "JPEG image", "Text Document"])),
        (
            vec![1, 2, 0, 1],
            s(&["JPEG image", "Text Document", "Unspecified"])
        )
    );
}

#[test]
fn group_order_follows_the_group_column() {
    assert!(groups_lowest_first(false, false, false) && groups_lowest_first(false, true, true));
    assert!(groups_lowest_first(true, true, true));
    assert!(!groups_lowest_first(true, false, true));
    assert!(groups_lowest_first(true, false, false));
    assert!(!groups_lowest_first(true, true, false));
}

#[test]
fn load_groups_by_date_size_and_name() {
    let _com = ComInit::mta();
    let dir = std::env::temp_dir().join(format!("filebox-nav-groups-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    for n in ["new.txt", "old.txt"] {
        std::fs::write(dir.join(n), b"x").unwrap();
    }
    let old = std::time::SystemTime::now() - Duration::from_secs(800 * 86_400);
    std::fs::File::options()
        .write(true)
        .open(dir.join("old.txt"))
        .unwrap()
        .set_modified(old)
        .unwrap();
    let probe = shell_listing(&dir, (0, false));
    let date = probe
        .columns
        .iter()
        .find(|c| c.kind == SHCOLSTATE_TYPE_DATE)
        .expect("a date column")
        .index;
    let size = panes::size_and_type_columns(&probe.folder.folder).0.unwrap();
    let get = |sort| match load(
        Target::Name(dir.display().to_string()),
        (true, true),
        Some(sort),
        &[],
        &|| false,
    ) {
        Ok(Loaded {
            source: Source::Shell(l),
            ..
        }) => (
            l.items
                .iter()
                .map(|i| i.display_name().trim_end_matches(".txt").to_string())
                .collect::<Vec<_>>(),
            l.groups.into_iter().collect::<Vec<_>>(),
        ),
        _ => panic!("a shell listing"),
    };
    let by_date = get((date, true, Some(date)));
    let none = get((date, true, None)).1;
    let by_name = get((0, false, Some(0)));
    let by_size = get((size, true, Some(size)));
    let _ = std::fs::remove_dir_all(&dir);
    let at = |g: &[(String, usize)]| g.iter().map(|(l, f)| (l.clone(), *f)).collect::<Vec<_>>();
    let want = |v: &[(&str, usize)]| v.iter().map(|(l, f)| (l.to_string(), *f)).collect::<Vec<_>>();
    assert_eq!(
        by_date.0,
        ["new", "sub", "old"],
        "the folder stays in its group"
    );
    assert_eq!(
        at(&by_date.1),
        want(&[("Today", 0), ("A long time ago", 2)])
    );
    assert!(none.is_empty(), "off");
    assert_eq!(by_name.0, ["new", "old", "sub"]);
    assert_eq!(at(&by_name.1), want(&[("N", 0), ("O", 1), ("S", 2)]));
    assert_eq!(
        at(&by_size.1),
        want(&[("Tiny (0 - 16 KB)", 0), ("Unspecified", 2)])
    );
}

#[test]
fn selection_matches_exact_first_then_ascii_case_insensitively() {
    let s = |v: &[&str]| v.iter().map(|p| p.to_string()).collect::<Vec<_>>();
    let names = s(&["C:\\a.txt", "c:\\b.txt"]);
    let parsing =
        ["C:\\a.txt", "c:\\x", "c:\\b.txt", "never"]
            .into_iter()
            .enumerate()
            .map(|(i, p)| {
                assert!(i < 3, "read past the last exact match");
                p.to_string()
            });
    assert_eq!(selection_matches(&names, parsing), [0, 2]);
    assert_eq!(
        selection_matches(
            &s(&["C:\\a.txt"]),
            s(&["C:\\A.txt", "C:\\a.txt"]).into_iter()
        ),
        [1],
        "the exact one wins in a case-sensitive folder"
    );
    assert_eq!(
        selection_matches(&s(&["C:\\a.txt"]), s(&["C:\\A.txt"]).into_iter()),
        [0],
        "a rename that only changed case still reselects"
    );
    assert_eq!(
        selection_matches(
            &s(&["C:\\a.txt", "C:\\A.txt"]),
            s(&["C:\\a.txt"]).into_iter()
        ),
        [0],
        "an item already hit is not taken twice"
    );
    assert_eq!(
        selection_matches(
            &s(&["C:\\A.txt", "c:\\B.TXT"]),
            s(&["c:\\a.TXT", "c:\\x", "C:\\b.txt"]).into_iter()
        ),
        [0, 2]
    );
    assert!(
        selection_matches(&["É".to_string()], ["é".to_string()].into_iter()).is_empty(),
        "ASCII only, as eq_ignore_ascii_case"
    );
    assert!(
        selection_matches(
            &[],
            std::iter::once_with(|| -> String { panic!("no names, nothing to parse") })
        )
        .is_empty()
    );
}

#[test]
fn renamed_row_updates_the_cached_type_without_waiting_for_reload() {
    let _com = ComInit::mta();
    let dir = std::env::temp_dir().join(format!("filebox-nav-stats-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    std::fs::write(dir.join("a.txt"), b"x").unwrap();
    let mut l = shell_listing(&dir, (0, false));
    assert_eq!(l.title_counts(), Some((1, 1)));
    assert_eq!(l.composition().unwrap().doc_code, 1);
    let i = l.items.iter().position(|i| i.file_name() == "a.txt").unwrap();

    std::fs::rename(dir.join("a.txt"), dir.join("a.JPG")).unwrap();
    let target = l
        .folder
        .enumerate()
        .unwrap()
        .into_iter()
        .find(|i| i.file_name() == "a.JPG")
        .unwrap();
    l.replace_item(i, target, "a.JPG");
    let c = l.composition().unwrap();
    assert_eq!((c.files, c.media, c.doc_code), (1, 1, 0));
    assert_eq!(l.title_counts(), Some((1, 1)));

    unsafe { sort_listing(&mut l, None) };
    unsafe { apply_filters(&mut l, None) };
    assert_eq!(l.composition(), Some(c));
    assert_eq!(l.title_counts(), Some((1, 1)));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn unknown_namespace_items_are_not_labeled_files() {
    use crate::auto_view::FileFamily;
    let mut shown = Measured::default();
    shown.add(ItemKind::Folder);
    shown.add(ItemKind::File(FileFamily::DocCode));
    shown.add(ItemKind::Unknown);
    assert_eq!(shown.counts(), None);
    assert_eq!(shown.composition(), None);
    shown.remove(ItemKind::Unknown);
    assert_eq!(shown.counts(), Some((1, 1)));
    assert_eq!(shown.composition().unwrap().doc_code, 1);
}

#[test]
fn encrypted_archive_is_never_retried_through_windows_shell() {
    use windows::Win32::Foundation::ERROR_INVALID_PASSWORD;
    for wrong in [false, true] {
        let result = Err(LoadError {
            name: "encrypted.zip".into(),
            err: Error::from_hresult(ERROR_INVALID_PASSWORD.to_hresult()),
            password: Some(wrong),
        });
        assert!(!may_ask(&result));
    }
    let shell = Err(LoadError::new(
        "network share".into(),
        Error::from_hresult(ERROR_INVALID_PASSWORD.to_hresult()),
    ));
    assert!(may_ask(&shell));
}

#[test]
fn fit_all_auto_mode_preserves_column_order() {
    assert_eq!(
        auto_layout(vec![(0, 300), (3, 90), (2, 200)]),
        [(0, 0), (3, 0), (2, 0)]
    );
}

#[test]
fn column_resize_and_reorder_do_not_freeze_automatic_peers() {
    let saved = [(0, 0), (3, 90), (2, 0)];
    let reordered = vec![(2, 180), (0, 400), (3, 90)];
    assert_eq!(
        merge_width_modes(reordered.clone(), &saved, None),
        [(2, 0), (0, 0), (3, 90)]
    );
    assert_eq!(
        merge_width_modes(reordered, &saved, Some(2)),
        [(2, 180), (0, 0), (3, 90)]
    );
}

#[test]
fn column_browser_never_saves_a_default_native_adapter() {
    use crate::presentation::resolve::Resolved;
    let resolved = Resolved::resolve(None, None, None, None);
    assert_eq!(resolved.saved_view(), "");
    assert_eq!(resolved.saved_density(), "");
}

#[test]
fn promoted_row_pick_is_generation_bound_and_one_shot() {
    let mut pending = Some((3, Some(String::from("item"))));
    assert_eq!(
        take_column_pick(&mut pending, 3).flatten().as_deref(),
        Some("item")
    );
    assert_eq!(take_column_pick(&mut pending, 3), None);
    pending = Some((3, Some(String::from("obsolete"))));
    assert_eq!(take_column_pick(&mut pending, 4), None);
    assert_eq!(pending, None);
    pending = Some((5, None)); // blank promotion is still an explicit mode action
    assert_eq!(take_column_pick(&mut pending, 5), Some(None));
    assert_eq!(pending, None);
}

#[test]
fn passive_column_pick_rejects_a_case_only_replacement() {
    let paths = || [String::from(r"C:\Tree\File.txt")].into_iter();
    assert!(exact_column_pick(r"C:\Tree\File.txt", paths()));
    assert!(!exact_column_pick(r"C:\Tree\file.txt", paths()));
}

#[test]
fn a_finishing_column_load_cannot_clear_a_newer_transition() {
    let mut transition = Some(12);
    assert!(!finish_column_transition(&mut transition, 11));
    assert_eq!(transition, Some(12));
    assert!(finish_column_transition(&mut transition, 12));
    assert_eq!(transition, None);
    assert!(!finish_column_transition(&mut transition, 12));
}

#[test]
fn navigation_snapshot_rebinds_after_worker_apartment_exits() {
    let dir = std::env::temp_dir().join(format!("filebox-nav-wire-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("hello.txt"), b"hello").unwrap();
    let name = dir.to_string_lossy().into_owned();
    let wire = std::thread::spawn(move || {
        let com = ComInit::mta();
        assert!(com.ok());
        let loaded = load(Target::Name(name), (true, true), None, &[], &|| false)
            .ok()
            .expect("worker load");
        WireLoaded::freeze(loaded).ok().expect("wire snapshot")
    })
    .join()
    .unwrap();
    let _com = ComInit::sta();
    let Loaded {
        source: Source::Shell(listing),
        ..
    } = wire.bind().ok().expect("bind on receiving apartment")
    else {
        panic!("expected shell listing")
    };
    assert_eq!(listing.title_counts(), Some((0, 1)));
    assert_eq!(listing.items[0].file_name(), "hello.txt");
    drop(listing);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn color_column_sort_and_filter_follow_the_tag_snapshot_not_shell_properties() {
    use fm_core::tags::{Change, ColorLabel, Tags};
    let _com = ComInit::mta();
    let dir = std::env::temp_dir().join(format!("filebox-nav-color-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("folder")).unwrap();
    for name in ["a.txt", "b.txt", "c.txt"] {
        std::fs::write(dir.join(name), b"x").unwrap();
    }
    let mut l = shell_listing(&dir, (0, false));
    assert!(l.columns.iter().all(|c| c.index != COLOR));
    l.columns.push(crate::own_cols::Own::Color.column());
    let mut tags = Tags::default();
    for (name, color) in [
        ("folder", ColorLabel::Blue),
        ("a.txt", ColorLabel::Red),
        ("b.txt", ColorLabel::Blue),
    ] {
        let path = l.items.iter().find(|it| it.file_name() == name).unwrap().parsing_name();
        assert!(tags.apply(
            &Change::SetColor {
                path,
                color: Some(color)
            },
            1
        ));
    }
    let l_folder = l.folder.parsing_name.clone();
    let snapshot = |store: &Tags, revision| crate::tags::DirectoryColors {
        revision,
        colors: store.directory_colors(&l_folder),
    };
    let colors = snapshot(&tags, 1);
    let names = |l: &Listing| l.items.iter().map(|it| it.file_name()).collect::<Vec<_>>();
    l.sort_col = COLOR;
    unsafe { sort_listing(&mut l, Some(&colors)) };
    assert_eq!(names(&l), ["a.txt", "folder", "b.txt", "c.txt"]);
    assert!(!colors_stale(&l, 1));
    let offered = unsafe { filter_values(&l, COLOR, Some(&colors)) };
    assert_eq!(
        offered,
        [
            crate::tags::color_name(Some(ColorLabel::Red)),
            crate::tags::color_name(Some(ColorLabel::Blue)),
            crate::tags::color_name(None)
        ]
    );
    l.filters = vec![(
        COLOR,
        vec![crate::tags::color_name(Some(ColorLabel::Blue)).into()],
    )];
    unsafe { apply_filters(&mut l, Some(&colors)) };
    assert_eq!(names(&l), ["folder", "b.txt"]);
    assert_eq!(l.held.len(), 2);
    let path = l.items.iter().find(|it| it.file_name() == "b.txt").unwrap().parsing_name();
    assert!(tags.apply(&Change::SetColor { path, color: None }, 2));
    let colors = snapshot(&tags, 2);
    assert!(colors_stale(&l, 2));
    unsafe { apply_filters(&mut l, Some(&colors)) };
    assert_eq!(names(&l), ["folder"]);
    assert_eq!(l.held.len(), 3);
    l.filters.clear();
    unsafe { apply_filters(&mut l, Some(&colors)) };
    assert_eq!(names(&l), ["a.txt", "folder", "b.txt", "c.txt"]);
    let _ = std::fs::remove_dir_all(&dir);
}

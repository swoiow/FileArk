use super::*;

#[test]
fn history_activation_rebinds_only_existing_local_files() {
    let _com = ComInit::sta();
    for invalid in ["https://example.org", "shell:MyComputerFolder", r"C:relative.txt"] {
        assert!(history_file_hit(invalid).is_none(), "{invalid}");
    }
    let dir = std::env::temp_dir().join(format!("filebox-history-hit-{}", std::process::id()));
    // History is explicitly local fixed-disk only. Some test machines use
    // redirected temp; do not manufacture a drive location on those hosts.
    if !ui::is_fixed_drive(dir.to_str().unwrap()) {
        return;
    }
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("document.txt");
    std::fs::write(&file, b"history").unwrap();
    assert!(history_file_hit(file.to_str().unwrap()).is_some());
    assert!(history_file_hit(dir.to_str().unwrap()).is_none());
    std::fs::remove_file(&file).unwrap();
    assert!(history_file_hit(file.to_str().unwrap()).is_none());
    std::fs::create_dir(&file).unwrap();
    assert!(history_file_hit(file.to_str().unwrap()).is_none());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_past_search_is_its_trimmed_text() {
    assert_eq!(kept_search("  budget 2026 "), Some("budget 2026"));
    assert_eq!(kept_search("   "), None);
    assert_eq!(
        kept_search(" ftp://bob:s3cret@h/docs/ "),
        None,
        "an address with a password is never kept"
    );
    assert_eq!(kept_search("ftp://bob@h/docs/"), Some("ftp://bob@h/docs/"));
    assert_eq!(kept_search(""), None);
    assert_eq!(PAST_SEARCHES, 20);
}

#[test]
fn archive_up_goes_dir_root_folder() {
    let a = Path::new(r"C:\x\a.rar");
    assert_eq!(
        archive_parent(a, r"docs\sub").as_deref(),
        Some(r"C:\x\a.rar\docs")
    );
    assert_eq!(archive_parent(a, "docs").as_deref(), Some(r"C:\x\a.rar"));
    assert_eq!(archive_parent(a, "").as_deref(), Some(r"C:\x"));
}

#[test]
fn search_rows_sort_folders_first_then_column() {
    let rows = [
        ("a10.txt", "C:\\x", "Text", Some(10), false),
        ("a2.txt", "C:\\y", "Text", Some(30), false),
        ("sub", "C:\\x", "File folder", None, true),
        ("B.txt", "C:\\a", "Document", Some(20), false),
    ];
    let order = |col: usize| {
        let mut idx = [0usize, 1, 2, 3];
        idx.sort_by(|&i, &j| cells_cmp(col, rows[i], rows[j]));
        idx.map(|i| ["a", "b", "c", "d"][i]).join("")
    };
    assert_eq!(order(0), "cbad");
    assert_eq!(order(3), "cadb");
    assert_eq!(order(1), "cdab");
    assert_eq!(order(2), "cdba");
}

#[test]
fn remove_indices_drops_each_once() {
    let mut v = vec!["a", "b", "c", "d"];
    remove_indices(&mut v, &[3, 1, 3, 9]);
    assert_eq!(v, ["a", "c"]);
}

#[test]
fn search_results_select_like_a_folder_after_a_delete() {
    // Rows 1, 2 and 5 of 7 go, the focus on 5: the row after it (6) takes the place, which is row 3 once they are gone.
    let (gone, len) = ([1, 2, 5], 7);
    let next = row_after_pruning(len, &gone, Some(5));
    assert_eq!(next, Some(3));
    let mut rows: Vec<usize> = (0..len).collect();
    remove_indices(&mut rows, &gone);
    assert_eq!(rows[3], 6);
    // Focus elsewhere: from the first deleted row; the last rows gone: the survivor before them.
    assert_eq!(
        row_after_pruning(len, &gone, Some(0)),
        Some(1),
        "row 3, now second"
    );
    assert_eq!(row_after_pruning(4, &[2, 3], Some(3)), Some(1));
    assert_eq!(row_after_pruning(2, &[0, 1], None), None);
}

#[test]
fn name_cell_follows_show_extensions() {
    let cell = |shown: &str, file: &str, show: bool| {
        file_name_cell(shown.to_string(), file, show, |e| e == ".lnk")
    };
    let own = |t: &str, s: Option<&str>| (t.to_string(), s.map(str::to_string));
    // The shell shows extensions.
    assert_eq!(
        cell("report v1.2.txt", "report v1.2.txt", false),
        own("report v1.2", Some(".txt"))
    );
    assert_eq!(
        cell("report v1.2.txt", "report v1.2.txt", true),
        own("report v1.2.txt", None)
    );
    // The shell hides them: never cut into the name, and put the extension back when asked to show it.
    assert_eq!(
        cell("report v1.2", "report v1.2.txt", false),
        own("report v1.2", None)
    );
    assert_eq!(
        cell("report v1.2", "report v1.2.txt", true),
        own("report v1.2.txt", Some(""))
    );
    assert_eq!(cell("Chrome", "Chrome.lnk", true), own("Chrome", None));
    assert_eq!(
        cell("Recycled name", "$R1X2.txt", true),
        own("Recycled name", None)
    );
    assert_eq!(
        cell(".gitignore", ".gitignore", false),
        own(".gitignore", None)
    );
    assert!(fm_core::item::never_shows_ext(".lnk") && !fm_core::item::never_shows_ext(".txt"));
}

#[test]
fn rename_selects_the_stem() {
    assert_eq!(stem_len("a.txt", "a.txt"), Some(1));
    assert_eq!(stem_len("archive.tar.gz", "archive.tar.gz"), Some(11));
    assert_eq!(stem_len("ñandú.txt", "ñandú.txt"), Some(5));
    assert_eq!(
        (
            stem_len(".gitignore", ".gitignore"),
            stem_len("noext", "noext")
        ),
        (None, None)
    );
    // Extensions hidden: the text is all name, its dots included.
    assert_eq!(
        (
            stem_len("report v1.2", "report v1.2.txt"),
            stem_len("Chrome", "Chrome.lnk")
        ),
        (None, None)
    );
    // The shell hides them and Show file extensions puts them back: the cell carries the extension.
    let (shown, _) = file_name_cell("report v1.2".into(), "report v1.2.txt", true, |_| false);
    assert_eq!(stem_len(&shown, "report v1.2.txt"), Some(11));
}

/// #34: a folder whose path is over 260 characters lists, and its file renames, through the shell. It lives in
/// the app's tests because only this exe carries app.manifest's longPathAware; it needs LongPathsEnabled=1.
/// %TEMP% with long names: the shell answers with them, and %TEMP% can be a short one (RUNNER~1 on CI).
fn long_temp() -> std::path::PathBuf {
    let long = std::fs::canonicalize(std::env::temp_dir()).unwrap();
    std::path::PathBuf::from(long.to_string_lossy().trim_start_matches(r"\\?\"))
}

#[test]
fn lists_and_renames_in_a_folder_over_260_characters() {
    let _c = ComInit::sta();
    let root = long_temp().join(format!("filebox-test-long-{}", std::process::id()));
    let dir = (0..6).fold(root.clone(), |d, i| {
        d.join(format!("{i}-{}", "x".repeat(50)))
    });
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.txt"), b"x").unwrap();
    let name = dir.to_str().unwrap();
    assert!(name.len() > 260, "{}", name.len());
    let (f, mut items) = fm_core::folder::list(name).unwrap();
    assert_eq!(items.len(), 1);
    let rename = |item: &mut fm_core::item::ShellItem, name: &str| {
        let proof = fm_core::undo::RenameTarget::capture(&item.parsing_name()).unwrap();
        item.rename(&proof, name, true)
    };
    let renamed = rename(&mut items[0], "b.txt");
    let moved = dir.join("b.txt").is_file() && !dir.join("a.txt").exists();
    let new_name = items[0].parsing_name();
    // Onto a taken name: refused, both files kept.
    std::fs::write(dir.join("c.txt"), b"c").unwrap();
    let onto_c = rename(&mut items[0], "c.txt");
    let kept = (
        std::fs::read(dir.join("b.txt")).ok(),
        std::fs::read(dir.join("c.txt")).ok(),
    );
    let bad = rename(&mut items[0], r"..\escape.txt");
    // Trailing dots and spaces go, as in Explorer; what is left must be a usable file name.
    let trimmed = rename(&mut items[0], "d.txt. .").is_ok() && dir.join("d.txt").is_file();
    let refused = [".", "..", "...", " ", "CON", "nul.txt", "com1"]
        .map(|n| rename(&mut items[0], n).is_err());
    let only = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect::<Vec<_>>();
    std::fs::remove_dir_all(&root).unwrap();
    renamed.unwrap();
    assert!(moved);
    assert_eq!(f.parsing_name, name);
    assert_eq!(
        new_name,
        dir.join("b.txt").to_str().unwrap(),
        "the item follows its new name"
    );
    assert!(onto_c.is_err());
    assert_eq!(kept, (Some(b"x".to_vec()), Some(b"c".to_vec())));
    assert!(bad.is_err());
    assert!(trimmed);
    assert_eq!(refused, [true; 7]);
    assert_eq!(only, ["c.txt", "d.txt"]);
}

#[test]
fn search_rows_from_walker_and_paths() {
    let _com = ComInit::mta();
    let dir = std::env::temp_dir().join(format!("filebox-source-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("needle-dir")).unwrap();
    std::fs::write(dir.join("needle.txt"), b"12345").unwrap();
    let root = ShellFolder::parse(dir.to_str().unwrap()).unwrap().pidl;
    let mut rows = Vec::new();
    search::walk(
        &root,
        &Query::parse("needle"),
        search::Scope::default(),
        &AtomicBool::new(false),
        &mut |h| rows.extend(rows_of(h)),
    )
    .unwrap();
    let by_path = hit_for_path(&dir.join("needle.txt")).map(|h| rows_of(vec![h]));
    std::fs::remove_dir_all(&dir).unwrap();
    // Folders first. The file's name follows the user's "hide extensions for known file types" setting.
    rows.sort_by(|a, b| b.is_folder.cmp(&a.is_folder).then(a.name.cmp(&b.name)));
    let names: Vec<(&str, bool)> =
        rows.iter().map(|r| (r.name.trim_end_matches(".txt"), r.is_folder)).collect();
    assert_eq!(names, [("needle-dir", true), ("needle", false)]);
    let file = &rows[1];
    // Type and size are localized shell text: only check that the shell filled them.
    assert!(
        !file.kind.is_empty() && !file.size.is_empty(),
        "kind={:?} size={:?}",
        file.kind,
        file.size
    );
    assert!(
        file.folder.ends_with(&format!("filebox-source-{}", std::process::id())),
        "{}",
        file.folder
    );
    let by_path = by_path.expect("path resolves to a shell item");
    assert_eq!(by_path[0].name, file.name);
    assert_eq!(by_path[0].size, file.size);
}

#[test]
fn a_cell_is_kept_only_for_a_copy_of_its_item() {
    let _com = ComInit::mta();
    let dir = std::env::temp_dir();
    let a = ShellFolder::parse(dir.to_str().unwrap()).unwrap().pidl;
    let b = ShellFolder::parse(dir.parent().unwrap().to_str().unwrap()).unwrap().pidl;
    assert!(same_pidl(&a, &a.clone()));
    assert!(!same_pidl(&a, &b));
    assert!(!same_pidl(&b, &a));
}

#[test]
fn leaving_search_results_keeps_them_for_back() {
    let _com = ComInit::mta();
    let root = ShellFolder::parse(std::env::temp_dir().to_str().unwrap()).unwrap().pidl;
    let listing = |generation: u64| SearchListing {
        color: None,
        color_revision: 0,
        needle: "needle".into(),
        root: root.clone(),
        root_parsing: String::new(),
        root_editing: String::new(),
        root_crumbs: Vec::new(),
        rows: Vec::new(),
        icons: Vec::new(),
        sort: Some((1, true)),
        generation,
        running: true,
        shallow: false,
        dups: None,
        cancel: Arc::new(AtomicBool::new(false)),
        outcome: None,
        retired: Default::default(),
    };
    let mut tab = nav::Tab {
        name: String::new(),
        source: None,
        back: Vec::new(),
        forward: Vec::new(),
        skipped: Vec::new(),
        watch: None,
        dirty: false,
        pending: 0,
        latest: Arc::default(),
        top: 7,
        selected: vec![r"C:\x\needle.txt".into()],
        forget_view: false,
        column_browser: false,
        column_widths: Default::default(),
        transient_view: None,
        column_pick: None,
        column_transition: None,
        select_after: Vec::new(),
        search_after: None,
        crumbs: Vec::new(),
        icon: (0, 0),
        loading: None,
        home_filter: crate::home::Filter::Recent,
        kept: Vec::new(),
        deleted: None,
    };
    let (target, label) = tab.leave(Source::Search(listing(1)));
    assert!(matches!(target, Target::Search(1, _)));
    assert_eq!(label, trf("tabs.search", &[("needle", &"needle")]));
    let k = &tab.kept[0];
    assert!(
        !k.listing.running && k.listing.cancel.load(Ordering::Relaxed),
        "a kept search is stopped"
    );
    assert_eq!(
        (k.top, k.selected.as_slice(), k.listing.sort),
        (
            7,
            [r"C:\x\needle.txt".to_string()].as_slice(),
            Some((1, true))
        )
    );
    for g in 2..=6 {
        tab.leave(Source::Search(listing(g)));
    }
    let ids: Vec<u64> = tab.kept.iter().map(|k| k.listing.generation).collect();
    assert_eq!(
        ids,
        [3, 4, 5, 6],
        "the oldest go; Back to them reloads their folder"
    );
    // A re-run keeps the picked order, a new search does not.
    let old = Source::Search(listing(7));
    assert_eq!(
        (
            kept_sort(false, Some(&old)),
            kept_sort(true, Some(&old)),
            kept_sort(false, None)
        ),
        (Some((1, true)), None, None)
    );
}

#[test]
fn index_and_walk_hits_merge_without_duplicates() {
    let _com = ComInit::mta();
    let fixture = crate::test_temp::TestDir::new_in(&long_temp(), "source-merge").unwrap();
    let dir = fixture.path();
    for n in ["needle-a.txt", "needle-b.txt"] {
        std::fs::write(dir.join(n), b"x").unwrap();
    }
    let a = dir.join("needle-a.txt").display().to_string();
    let mut found = HashSet::new();
    // The index can name a file twice (case differs); it is one row.
    let from_index = index_hits(
        vec![a.clone(), a.to_uppercase()],
        search::Scope::default(),
        &mut found,
    );
    let root = ShellFolder::parse(dir.to_str().unwrap()).unwrap().pidl;
    let mut walked = Vec::new();
    search::walk(
        &root,
        &Query::parse("needle"),
        search::Scope::default(),
        &AtomicBool::new(false),
        &mut |h| walked.extend(dedup_hits(h, &mut found)),
    )
    .unwrap();
    let walked: Vec<String> = walked.iter().map(|h| h.item.parsing_name()).collect();
    // Two files that differ only in case, in a case-sensitive folder, are two rows.
    let cs = dir.join("cs");
    std::fs::create_dir_all(&cs).unwrap();
    let on = std::process::Command::new("fsutil.exe")
        .args(["file", "setCaseSensitiveInfo"])
        .arg(&cs)
        .arg("enable")
        .output()
        .is_ok_and(|o| o.status.success());
    // env: fsutil can report success on volumes that still refuse the twin writes
    // (redirected TEMP, non-NTFS); that is the machine declining, not a merge bug.
    let twins = on
        .then(|| {
            for n in ["Needle-c.txt", "needle-c.txt"] {
                std::fs::write(cs.join(n), b"x").ok()?;
            }
            Some(
                index_hits(
                    ["Needle-c.txt", "needle-c.txt"]
                        .iter()
                        .map(|n| cs.join(n).display().to_string())
                        .collect(),
                    search::Scope::default(),
                    &mut found,
                )
                .len(),
            )
        })
        .flatten();
    // Overlapping roots: walking the same root again adds nothing.
    let mut again = Vec::new();
    search::walk(
        &root,
        &Query::parse("needle"),
        search::Scope::default(),
        &AtomicBool::new(false),
        &mut |h| again.extend(dedup_hits(h, &mut found)),
    )
    .unwrap();
    assert!(again.is_empty(), "overlapping roots repeat no row");
    assert_eq!(from_index.len(), 1);
    assert_eq!(
        walked,
        [dir.join("needle-b.txt").display().to_string()],
        "the walk adds only what the index lacked"
    );
    assert!(twins.is_none_or(|n| n == 2), "{twins:?}");
}

#[test]
fn search_asks_nothing_more_once_the_limit_is_reached() {
    use wsearch::Pass::{Contents, Names};
    let fail = || {
        Err(windows::core::Error::from(
            windows::Win32::Foundation::E_FAIL,
        ))
    };
    // Runs the index part with an index that answers `names` and `contents` (after setting the limit on `limit_at`).
    let run = |query: Query,
               indexed: bool,
               archives: bool,
               names: Result<()>,
               contents: Result<()>,
               limit_at: Option<wsearch::Pass>| {
        let cancel = AtomicBool::new(false);
        let (mut asked, walked_left_out) = (Vec::new(), std::cell::Cell::new(false));
        let mut ask = |pass| {
            asked.push(pass);
            if limit_at == Some(pass) {
                cancel.store(true, Ordering::Relaxed);
            }
            if pass == Names {
                names.clone()
            } else {
                contents.clone()
            }
        };
        let left_out = || {
            walked_left_out.set(true);
            Ok(vec![r"C:\p\AppData".to_string()])
        };
        let walk = index_part(&query, indexed, archives, &mut ask, &left_out, &cancel);
        (asked, walk, walked_left_out.get())
    };
    let appdata = Walk::Folders(vec![r"C:\p\AppData".into()]);
    // The limit reached by the names: no contents question, no left-out folders, no walk.
    assert_eq!(
        run(
            Query::parse("the"),
            false,
            false,
            Ok(()),
            Ok(()),
            Some(Names)
        ),
        (vec![Names], Walk::Folders(vec![]), false)
    );
    // ... nor after a failed names question, which would otherwise walk everything.
    assert_eq!(
        run(
            Query::parse("the"),
            false,
            false,
            fail(),
            Ok(()),
            Some(Names)
        ),
        (vec![Names], Walk::Folders(vec![]), false)
    );
    // Reached by the contents: no walk of the left-out folders.
    assert_eq!(
        run(
            Query::parse("the"),
            false,
            false,
            Ok(()),
            Ok(()),
            Some(Contents)
        ),
        (vec![Names, Contents], Walk::Folders(vec![]), false)
    );
    // Reached by the drive's own index before the Windows index was asked.
    assert_eq!(
        run(Query::parse("the"), true, false, Ok(()), Ok(()), None).0,
        [Contents]
    );
    // Not reached: as before.
    assert_eq!(
        run(Query::parse("the"), false, false, Ok(()), Ok(()), None),
        (vec![Names, Contents], appdata.clone(), true)
    );
    assert_eq!(
        run(Query::parse("the"), false, false, fail(), Ok(()), None).1,
        Walk::Root,
        "a failed names question walks everything"
    );
    assert_eq!(
        run(Query::parse("the"), false, false, Ok(()), fail(), None).1,
        appdata,
        "a plain word keeps the names it has"
    );
    assert_eq!(
        run(
            Query::parse("content:the"),
            false,
            false,
            Ok(()),
            fail(),
            None
        ),
        (vec![Contents], Walk::Root, false),
        "content: walks"
    );
    assert_eq!(
        run(Query::parse("the"), false, true, Ok(()), Ok(()), None),
        (vec![Contents], Walk::Root, false),
        "archives are walked into"
    );
    assert_eq!(
        run(Query::parse("the"), true, false, Ok(()), Ok(()), None).1,
        Walk::Folders(vec![]),
        "the drive's index walked nothing"
    );
    assert_eq!(
        run(Query::parse("*.txt"), false, false, Ok(()), Ok(()), None).0,
        [Names],
        "a wildcard is for names only"
    );
    // "Search file contents" on: a plain word is read in contents, so the contents are never skipped.
    let deep = || Query::parse("the").with_deep(true);
    assert_eq!(
        run(deep(), false, false, Ok(()), fail(), None).1,
        Walk::Root,
        "a failed contents question walks the indexed area too"
    );
    assert_eq!(
        run(deep(), true, false, Ok(()), Ok(()), None),
        (vec![Contents], appdata.clone(), true),
        "after the drive's index: contents asked, left-out folders walked"
    );
    assert_eq!(
        run(deep(), true, false, Ok(()), fail(), None).1,
        Walk::Root,
        "the drive's index alone (no Windows index): its names, then a walk for contents"
    );
    assert_eq!(
        run(deep(), false, false, Ok(()), Ok(()), None),
        (vec![Names, Contents], appdata, true)
    );
}

#[test]
fn search_admission_never_exceeds_shared_result_limit() {
    assert_eq!(search_admission(0, 10_000), USN_LIMIT);
    assert_eq!(search_admission(4_999, 256), 1);
    assert_eq!(search_admission(USN_LIMIT, 256), 0);
}

#[test]
fn color_collection_only_resolves_explicit_existing_paths_and_cancel_stops() {
    let _com = ComInit::mta();
    let root = crate::test_temp::TestDir::new_in(&std::env::temp_dir(), "color-results").unwrap();
    let base = root.path();
    std::fs::create_dir_all(base.join("left")).unwrap();
    std::fs::create_dir_all(base.join("right")).unwrap();
    let file = base.join("left").join("marked.txt");
    let folder = base.join("right").join("marked-folder");
    std::fs::write(&file, b"marked").unwrap();
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(base.join("unmarked.txt"), b"unmarked").unwrap();
    let paths: Vec<String> = [file, folder, base.join("gone")]
        .iter()
        .map(|p| p.display().to_string())
        .collect();
    let stopped = AtomicBool::new(false);
    let mut names = Vec::new();
    assert_eq!(
        color_rows(paths.clone(), &stopped, |hits| {
            names.extend(hits.into_iter().map(|h| h.item.parsing_name()));
            true
        }),
        SearchOutcome::Complete
    );
    // Shell parsing names can use the long spelling even when %TEMP%
    // (and thus the input) uses an 8.3 alias. Compare existing path identities,
    // preserving the exact result count and order, not their textual spelling.
    let canonical = |names: &[String]| {
        names
            .iter()
            .map(std::fs::canonicalize)
            .collect::<std::io::Result<Vec<_>>>()
            .unwrap()
    };
    assert_eq!(canonical(&names), canonical(&paths[..2]));
    stopped.store(true, Ordering::Relaxed);
    assert_eq!(
        color_rows(paths, &stopped, |_| panic!("cancelled work posts nothing")),
        SearchOutcome::Cancelled
    );
}

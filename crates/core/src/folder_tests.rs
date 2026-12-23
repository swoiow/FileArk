use windows::Win32::UI::Shell::Common::SHCOLSTATE_TYPE_STR;

use super::*;
use crate::com::ComInit;

#[test]
fn descending_first_by_type() {
    let c = |kind| Column {
        index: 0,
        title: String::new(),
        width_chars: 0,
        right_align: false,
        kind,
    };
    assert!(
        c(SHCOLSTATE_TYPE_INT).descending_first() && c(SHCOLSTATE_TYPE_DATE).descending_first()
    );
    assert!(!c(SHCOLSTATE_TYPE_STR).descending_first());
}

#[test]
fn in_menu_rule() {
    let st = |s: SHCOLSTATE| Some(s);
    assert!(in_menu(st(SHCOLSTATE_ONBYDEFAULT), 3));
    assert!(in_menu(st(SHCOLSTATE(0)), 3));
    assert!(!in_menu(st(SHCOLSTATE_SECONDARYUI), 3));
    assert!(!in_menu(st(SHCOLSTATE_HIDDEN), 3));
    assert!(in_menu(
        st(SHCOLSTATE(
            SHCOLSTATE_ONBYDEFAULT.0 | SHCOLSTATE_SECONDARYUI.0
        )),
        3
    ));
    assert!(in_menu(None, 0));
    assert!(!in_menu(None, 5));
}

#[test]
fn adopt_gives_libraries_their_names_here() {
    let _c = ComInit::sta();
    // The Libraries root and a library; none on a server image, and an empty one has nothing to look at.
    for lib in [
        r"::{031E4825-7B94-4DC3-B131-E946B44C8DD5}",
        r"::{031E4825-7B94-4DC3-B131-E946B44C8DD5}\Documents.library-ms",
    ] {
        if !ShellFolder::parse(lib).and_then(|f| f.enumerate()).is_ok_and(|v| !v.is_empty()) {
            continue;
        }
        let (mut f, mut items) = bound_elsewhere(std::path::Path::new(lib));
        f.adopt(&mut items).unwrap();
        assert!(
            !items[0].display_name().is_empty() && !items[0].in_folder_name().is_empty(),
            "{lib}: rebound here, it answers"
        );
        assert!(f.enumerate().is_ok(), "{lib}");
    }
}

/// Binds `name` and lists it on an MTA thread, as the app's loader does.
fn bound_elsewhere(name: &std::path::Path) -> (ShellFolder, Vec<ShellItem>) {
    let name = name.to_str().unwrap().to_string();
    let addr = std::thread::spawn(move || {
        let _c = ComInit::mta();
        let f = ShellFolder::parse(&name).unwrap();
        let items = f.enumerate().unwrap();
        Box::into_raw(Box::new((f, items))) as usize
    })
    .join()
    .unwrap();
    // The MTA ended with its thread; the shell keeps the objects alive (the app's loader thread ends too).
    *unsafe { Box::from_raw(addr as *mut (ShellFolder, Vec<ShellItem>)) }
}

#[test]
fn adopt_rebinds_only_a_folder_this_thread_cannot_call() {
    let _c = ComInit::sta();
    let dir = std::env::temp_dir().join(format!("rexplorer-test-adopt-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.txt"), b"x").unwrap();
    // An empty .zip, as New > Compressed (zipped) Folder makes it: the end-of-central-directory record alone.
    let zip = dir.join("e.zip");
    std::fs::write(&zip, [b"PK\x05\x06".as_slice(), &[0u8; 18]].concat()).unwrap();

    let (mut f, mut items) = bound_elsewhere(&dir);
    let before = f.folder.as_raw();
    f.adopt(&mut items).unwrap();
    assert_eq!(
        f.folder.as_raw(),
        before,
        "a file system folder works from any thread"
    );
    assert!(items.iter().any(|i| i.file_name() == "a.txt"));

    let (mut z, mut none) = bound_elsewhere(&zip);
    assert!(z.enumerate().is_err(), "zipfldr refuses another thread");
    z.adopt(&mut none).unwrap();
    assert!(z.enumerate().is_ok());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_parked_listing_keeps_nothing_of_its_thread_and_answers_after_rebind() {
    let _c = ComInit::sta();
    let dir = std::env::temp_dir().join(format!("rexplorer-test-park-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.txt"), b"x").unwrap();
    let path = dir.to_str().unwrap().to_string();
    // As the app's FTP loader does: bound and listed on a single-threaded apartment that ends with its thread.
    let addr = std::thread::spawn(move || {
        let _c = ComInit::sta();
        let mut f = ShellFolder::parse(&path).unwrap();
        let mut items = f.enumerate().unwrap();
        let bound = f.folder.as_raw();
        f.park(&mut items).unwrap();
        assert!(
            f.folder.as_raw() != bound
                && items.iter().all(|i| i.parent.as_raw() == f.folder.as_raw()),
            "no reference to the worker's object is left"
        );
        Box::into_raw(Box::new((f, items))) as usize
    })
    .join()
    .unwrap();
    let (mut f, mut items) = *unsafe { Box::from_raw(addr as *mut (ShellFolder, Vec<ShellItem>)) };
    let parked = f.folder.as_raw();
    f.rebind(&mut items).unwrap();
    assert!(
        f.folder.as_raw() != parked && items.iter().all(|i| i.parent.as_raw() == f.folder.as_raw()),
        "bound again here"
    );
    assert!(items.iter().any(|i| i.file_name() == "a.txt"));
    assert!(f.enumerate().is_ok_and(|v| v.len() == items.len()));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn menu_columns_extend_the_defaults() {
    let _c = ComInit::sta();
    let dir = std::env::temp_dir().join(format!("rexplorer-test-menucols-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let f = ShellFolder::parse(dir.to_str().unwrap()).unwrap();
    let (defaults, menu) = (f.columns(), f.menu_columns());
    let _ = std::fs::remove_dir_all(&dir);
    assert!(defaults.iter().all(|d| menu.iter().any(|m| m.index == d.index)));
    assert!(menu.len() > defaults.len());
    assert_eq!(menu[0].index, 0);
}

#[test]
fn every_column_includes_ones_the_menu_leaves_out_and_asks_by_index() {
    let _c = ComInit::sta();
    let dir = std::env::temp_dir().join(format!("rexplorer-test-allcols-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let f = ShellFolder::parse(dir.to_str().unwrap()).unwrap();
    let (menu, all) = (f.menu_columns(), f.all_columns());
    let extra = all
        .iter()
        .find(|c| !menu.iter().any(|m| m.index == c.index))
        .expect("a column the menu leaves out")
        .clone();
    let by_index = f.columns_at(&[extra.index, 0, extra.index]);
    let none = f.columns_at(&[100_000]);
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        all.len() > menu.len() && all.iter().all(|c| !c.title.is_empty()),
        "{} of {}",
        all.len(),
        menu.len()
    );
    assert!(all.windows(2).all(|w| w[0].index < w[1].index) && all[0].index == 0);
    let got: Vec<(u32, &str)> = by_index.iter().map(|c| (c.index, c.title.as_str())).collect();
    assert_eq!(
        got,
        [(extra.index, extra.title.as_str()), (0, all[0].title.as_str())],
        "in the order asked, each once"
    );
    assert!(none.is_empty(), "no such column");
}

#[test]
fn the_shared_sort_never_panics_and_matches_sort_by_on_a_total_order() {
    use std::cmp::Ordering;
    let mut seed = 0x2545_f491_4f6c_dd1du64;
    let mut rnd = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    for n in [0usize, 1, 2, 3, 7, 31, 32, 33, 100, 1000] {
        let v: Vec<u64> = (0..n).map(|_| rnd() % 50).collect();
        let is_perm = |o: &[usize]| {
            let mut s = o.to_vec();
            s.sort_unstable();
            s == (0..n).collect::<Vec<_>>()
        };
        // Random, always Less, cyclic: each gives a permutation, no panic.
        let mut r2 = rnd();
        assert!(
            is_perm(&sort_order(&v, |_, _| {
                r2 = r2.wrapping_mul(6364136223846793005).wrapping_add(1);
                [Ordering::Less, Ordering::Equal, Ordering::Greater][(r2 >> 33) as usize % 3]
            })),
            "random {n}"
        );
        assert!(
            is_perm(&sort_order(&v, |_, _| Ordering::Less)),
            "always Less {n}"
        );
        assert!(
            is_perm(&sort_order(&v, |a, b| ((a % 3 + 3 - b % 3) % 3).cmp(&1))),
            "cyclic {n}"
        );
        // A total order, with ties: the same as the standard stable sort.
        let mut want: Vec<(u64, usize)> = v.iter().copied().zip(0..).collect();
        want.sort_by_key(|x| x.0);
        let mut got = want.clone();
        got.reverse();
        got.sort_by_key(|x| x.1);
        stable_sort_by(&mut got, |a, b| a.0.cmp(&b.0));
        assert_eq!(got, want, "{n}");
    }
    // 100,000 rows against the standard sort, same comparison (the speed limit is 1.2 times).
    let v: Vec<u64> = (0..100_000).map(|_| rnd()).collect();
    let t = std::time::Instant::now();
    let mut a = v.clone();
    a.sort();
    let std_time = t.elapsed();
    let t = std::time::Instant::now();
    let mut b = v.clone();
    stable_sort_by(&mut b, |x, y| x.cmp(y));
    let ours = t.elapsed();
    assert_eq!(a, b);
    // Counted in comparisons, which is what a shell listing pays for: random, and already in order.
    let count = |v: &[u64], ours: bool| {
        let mut n = 0usize;
        let mut c = v.to_vec();
        if ours {
            stable_sort_by(&mut c, |x, y| {
                n += 1;
                x.cmp(y)
            })
        } else {
            c.sort_by(|x, y| {
                n += 1;
                x.cmp(y)
            })
        }
        n
    };
    let (rs, ro, ss, so) = (
        count(&v, false),
        count(&v, true),
        count(&a, false),
        count(&a, true),
    );
    println!(
        "100000 rows: sort_by {std_time:?}, stable_sort_by {ours:?}; comparisons random {rs} vs {ro}, in order {ss} vs {so}"
    );
    assert!(
        ro as f64 <= rs as f64 * 1.2 && so <= ss * 2,
        "{rs} {ro} {ss} {so}"
    );
}

#[test]
fn only_a_share_is_connected_and_only_some_errors_ask() {
    assert_eq!(share_of(r"\\srv\share"), Some(r"\\srv\share"));
    assert_eq!(share_of(r"\\srv\share\a\b"), Some(r"\\srv\share"));
    for none in [
        r"\\srv",
        r"\\srv\",
        r"\\?\C:\x",
        r"\\.\pipe\x",
        r"C:\x",
        "shell:Downloads",
        r"\\srv\s:x",
        r"\\\x",
    ] {
        assert_eq!(share_of(none), None, "{none}");
    }
    assert!(
        !connect_share(r"C:\Windows", HWND::default()),
        "not a share: nothing is asked"
    );
    let code = |e: u32| windows::core::WIN32_ERROR(e).to_hresult();
    assert!([5, 86, 1326, 1201, 2250].into_iter().all(|e| windows_may_ask(code(e))));
    // ERROR_BAD_NETPATH, ERROR_BAD_NET_NAME, not found, ERROR_CANCELLED: nothing to sign in to, or answered already.
    assert!([53, 67, 2, 3, 1223].into_iter().all(|e| !windows_may_ask(code(e))));
}

#[test]
fn text_that_names_a_link_is_not_a_place() {
    // Judged on the text only: nothing here is parsed or started.
    for bad in [
        "ms-msdt:/id PCWDiagnostic",
        "MS-MSDT:x",
        "search-ms:query=x&crumb=location:\\\\h\\s",
        "javascript:alert(1)",
        "vbscript:x",
        "http://example.com",
        "ms-settings:display",
        "calculator:",
        " ms-msdt:x",
        "\"ms-msdt:x\"",
        "x.cmd::$DATA",
        "C:\\w\\x.cmd::$DATA",
        "C:\\w\\a.txt:y.cmd",
        "\\\\srv\\share\\a:b",
        "\\\\?\\C:\\a:b",
        "sub\\..\\ms-msdt:x",
        "C:\\w\\x\nshell:x",
    ] {
        assert!(!is_place_name(bad), "{bad:?}");
    }
    for good in [
        "C:\\",
        "C:",
        "C:\\Users\\a b\\x.zip",
        "C:\\w\\a.rar\\dir",
        "\\\\srv\\share",
        "\\\\?\\C:\\Windows",
        "shell:MyComputerFolder",
        "SHELL:Downloads",
        "::{20D04FE0-3AEA-1069-A2D8-08002B30309D}\\\\\\?\\usb#vid_1&pid_2#3#{6ac27878-a6fa-4155-ba85-f98f491d4f33}",
        "ftp://u@127.0.0.1:2121/a",
        "FTPS://h/",
        "sftp://h:22/x",
        "file:///C:/Windows",
        "Documents",
    ] {
        assert!(is_place_name(good), "{good:?}");
    }
}

#[test]
fn only_what_the_shell_calls_a_folder_opens() {
    let _c = ComInit::sta();
    // An unregistered scheme (`rexprobe-none:` exists nowhere): the shell parses it to a link item that binds as a
    // folder object but is only browsable. Built from its PIDL, past the text check.
    let wide = HSTRING::from("rexprobe-none:x");
    let mut abs = ptr::null_mut();
    unsafe { SHParseDisplayName(PCWSTR(wide.as_ptr()), None, &mut abs, 0, None) }.unwrap();
    let link = unsafe { Pidl::from_raw(abs) };
    assert!(
        ShellFolder::from_pidl(&link).is_err(),
        "a link item is not a place"
    );
    assert!(ShellFolder::parse("rexprobe-none:x").is_err());
    // A file is not a place either; its folder is.
    let exe = std::env::current_exe().unwrap();
    assert!(ShellFolder::parse(exe.to_str().unwrap()).is_err());
    // What must keep opening.
    let dir = std::env::temp_dir().join(format!("rexplorer-gate-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file_url = format!("file:///{}", dir.display().to_string().replace('\\', "/"));
    for name in [
        "shell:MyComputerFolder",
        "shell:RecycleBinFolder",
        "shell:ControlPanelFolder",
        "::{20D04FE0-3AEA-1069-A2D8-08002B30309D}",
        "shell:Downloads",
        "C:\\",
        dir.to_str().unwrap(),
        &file_url,
    ] {
        assert!(ShellFolder::parse(name).is_ok(), "{name}");
    }
    // env: places a Windows install may not have — Home and Gallery namespaces
    // (Gallery is Windows 11), Libraries, Control Panel subpages, Network places,
    // and \\localhost when the SMB server service is off. Where they resolve they
    // must open; the sidebar already treats the namespace rows as optional.
    for optional in [
        "shell:::{F874310E-B6B7-47DC-BC84-B9E6B38F5903}",
        "shell:::{E88865EA-0E1C-4E20-9AA6-EDCD0212C87C}",
        "shell:NetworkPlacesFolder",
        "::{26EE0668-A00A-44D7-9371-BEB064C98683}\\0\\::{BB06C0E4-D293-4F75-8A90-CB05B6477EEE}",
        "::{21EC2020-3AEA-1069-A2DD-08002B30309D}",
        "shell:Libraries",
        "shell:Libraries\\Documents.library-ms",
        "\\\\localhost",
    ] {
        if let Ok(f) = ShellFolder::parse(optional) {
            assert!(!f.parsing_name.is_empty(), "{optional}");
        }
    }
    assert!(ShellFolder::desktop().is_ok());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn every_call_that_starts_something_is_a_known_one() {
    // Navigation reaches the shell only through ShellFolder (the gate above).
    // Inventory Shell execution, direct process construction and Explorer
    // delegation together. The terminal migration must not escape the gate
    // merely by switching from ShellExecute to Command::new.
    let known: &[(&str, &str, usize)] = &[
        ("app/src/address_run.rs", "shell_open(", 1), // typed target, by classify's rules
        ("app/src/desktop.rs", "Command::new(", 1),   // current Filebox executable
        ("app/src/instance.rs", "Command::new(", 1), // current executable, validated new-window args
        ("app/src/instance.rs", "ShellExecute", 1),  // file extracted from an archive
        ("app/src/main.rs", "ShellExecute", 1),      // fixed release page
        ("app/src/main.rs", "open_in_explorer(", 2), // displayed tab and --recover validated place
        ("app/src/main.rs", "run_explorer(", 1),     // --recover without a place
        ("app/src/setup.rs", "Command::new(", 1),    // installed Filebox executable
        ("app/src/source.rs", "open_in_explorer(", 1), // loaded place the embedded view could not show
        ("app/src/terminal.rs", "Command::new(", 2), // verified canonical executable, cwd and fixed shell args
        ("app/src/terminal.rs", "ShellExecute", 1), // verified WT app-execution alias and escaped directory
        ("app/src/ui.rs", "Command::new(", 2),      // registered/installed Filebox desktop helper
        ("core/src/browser.rs", "BrowseToIDList(", 1), // loaded place (Source::Browser)
        ("core/src/crash.rs", "CreateProcessW(", 1), // previously built own recovery command line
        ("core/src/elevation.rs", "CreateProcessWithTokenW(", 1), // current exe with shell user's token
        ("core/src/fallback.rs", "CreateProcessW(", 1), // Explorer executable and forwarded parameters
        ("core/src/fallback.rs", "ShellExecute", 2), // open_in_explorer and shell_open themselves
        ("core/src/fallback.rs", "run_explorer(", 1), // /idlist command line rebuilt by cli::forward_of
        ("core/src/fallback.rs", "shell_open(", 1),   // one link alone (cli::forward_of)
        ("core/src/sftp.rs", "Command::new(", 1), // Windows OpenSSH path, typed SFTP connection args
        ("core/src/update.rs", "CreateProcessW(", 1), // downloaded, verified Filebox installer
    ];
    let crates = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().to_path_buf();
    let mut found = Vec::new();
    // Include nested production modules so moving an implementation into
    // a subdirectory does not silently remove it from the source inventory.
    fn visit(path: &std::path::Path, files: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(path).unwrap() {
            let entry = entry.unwrap();
            let kind = entry.file_type().unwrap();
            if kind.is_dir() {
                visit(&entry.path(), files);
            } else if kind.is_file()
                && entry.path().extension().is_some_and(|x| x == "rs")
                && !entry.file_name().to_string_lossy().ends_with("_tests.rs")
            {
                files.push(entry.path());
            }
        }
    }
    let mut files = Vec::new();
    for dir in ["app/src", "core/src"] {
        visit(&crates.join(dir), &mut files);
    }
    for file in files {
        let text = std::fs::read_to_string(&file).unwrap();
        let code = text.split("mod tests {").next().unwrap_or("");
        let name = file.strip_prefix(&crates).unwrap().to_string_lossy().replace('\\', "/");
        for word in [
            "ShellExecute",
            "Command::new(",
            "CreateProcessW(",
            "CreateProcessA(",
            "CreateProcessAsUserW(",
            "CreateProcessAsUserA(",
            "CreateProcessWithLogonW(",
            "CreateProcessWithTokenW(",
            "open_in_explorer(",
            "run_explorer(",
            "BrowseToIDList(",
            "shell_open(",
        ] {
            let calls = code
                .lines()
                .map(str::trim_start)
                .filter(|l| {
                    !l.starts_with("//")
                        && !l.starts_with("use ")
                        && !l.starts_with("pub fn")
                        && !l.starts_with("fn ")
                })
                .map(|l| {
                    l.matches(word)
                        .filter(|_| {
                            word.ends_with('(')
                                || l.contains(&format!("{word}W("))
                                || l.contains(&format!("{word}A("))
                                || l.contains(&format!("{word}ExW("))
                                || l.contains(&format!("{word}ExA("))
                        })
                        .count()
                })
                .sum::<usize>();
            if calls > 0 {
                found.push((name.clone(), word, calls));
            }
        }
    }
    found.sort();
    let mut want: Vec<(String, &str, usize)> =
        known.iter().map(|(f, w, n)| (f.to_string(), *w, *n)).collect();
    want.sort();
    assert_eq!(found, want);
}

#[test]
fn parses_windows_dir() {
    let _c = ComInit::sta();
    let f = ShellFolder::parse(r"C:\Windows").unwrap();
    assert_eq!(f.name, "Windows");
    assert_eq!(f.parsing_name, r"C:\Windows");
    assert_eq!(f.editing_name, r"C:\Windows");
    assert_eq!(f.parent().unwrap().parsing_name, r"C:\");
}

#[test]
fn enumerates_temp_dir_contents() {
    let _c = ComInit::sta();
    let dir = std::env::temp_dir().join(format!("rexplorer-test-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    for n in ["a.txt", "b.txt", "c.txt"] {
        std::fs::write(dir.join(n), b"x").unwrap();
    }
    let (f, mut items) = list(dir.to_str().unwrap()).unwrap();
    // Display names follow the user's "hide extensions for known file types" setting.
    let bare = |s: String| s.trim_end_matches(".txt").to_string();
    items.sort_by(|a, b| f.compare(0, a, b));
    let names: Vec<(String, bool)> =
        items.iter().map(|i| (bare(i.display_name()), i.is_folder())).collect();
    // Column titles are localized; filesystem folders always expose Name, Size, Type, Date modified.
    let cols = f.columns();
    assert!(cols.len() >= 4, "{} columns", cols.len());
    let a = items.iter().find(|i| bare(i.display_name()) == "a").unwrap();
    let size_of_a = a.detail(cols[1].index);
    let sizes = (
        a.size(),
        items.iter().find(|i| i.is_folder()).unwrap().size(),
    );
    std::fs::remove_dir_all(&dir).unwrap();
    // Folders sort first.
    assert_eq!(
        names,
        vec![
            ("sub".into(), true),
            ("a".into(), false),
            ("b".into(), false),
            ("c".into(), false)
        ]
    );
    assert_eq!(cols[0].kind, SHCOLSTATE_TYPE_STR, "Name");
    assert!(
        cols.iter().any(|c| c.kind == SHCOLSTATE_TYPE_DATE),
        "a date column"
    );
    assert!(size_of_a.starts_with("1 "), "size text: {size_of_a:?}");
    assert_eq!(sizes, (Some(1), Some(0)), "the shell reports 0 for folders");
}

#[test]
fn enumerate_returns_hidden_and_protected_files_and_is_shown_filters_them() {
    use windows::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_HIDDEN,
        FILE_ATTRIBUTE_SYSTEM,
        SetFileAttributesW,
    };
    let _c = ComInit::sta();
    let dir = std::env::temp_dir().join(format!("rexplorer-test-protected-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for (n, attrs) in [
        ("plain.txt", 0),
        ("hid.txt", FILE_ATTRIBUTE_HIDDEN.0),
        (
            "prot.txt",
            FILE_ATTRIBUTE_HIDDEN.0 | FILE_ATTRIBUTE_SYSTEM.0,
        ),
    ] {
        std::fs::write(dir.join(n), b"x").unwrap();
        if attrs != 0 {
            unsafe {
                SetFileAttributesW(
                    &HSTRING::from(dir.join(n).as_os_str()),
                    windows::Win32::Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES(attrs),
                )
            }
            .unwrap();
        }
    }
    let (_, items) = list(dir.to_str().unwrap()).unwrap();
    let shown = |sh, sp| {
        let mut v: Vec<String> =
            items.iter().filter(|i| i.is_shown(sh, sp)).map(|i| i.file_name()).collect();
        v.sort();
        v
    };
    let (all, hidden_only, none) = (shown(true, true), shown(true, false), shown(false, false));
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!(
        all,
        ["hid.txt", "plain.txt", "prot.txt"],
        "enumerate returns protected files"
    );
    assert_eq!(hidden_only, ["hid.txt", "plain.txt"]);
    assert_eq!(none, ["plain.txt"]);
}

#[test]
fn file_time_matches_fs() {
    let _c = ComInit::sta();
    let dir = std::env::temp_dir().join(format!("rexplorer-time-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("a.txt");
    std::fs::write(&file, b"x").unwrap();
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(40 * 86_400);
    std::fs::File::options()
        .write(true)
        .open(&file)
        .unwrap()
        .set_modified(old)
        .unwrap();
    let (f, items) = list(dir.to_str().unwrap()).unwrap();
    let date = f
        .columns()
        .into_iter()
        .find(|c| c.kind == SHCOLSTATE_TYPE_DATE)
        .expect("a date column");
    let key = f.column_key(date.index).expect("its property");
    let ft = items[0].property_time(&key).expect("a date");
    let unix =
        ((ft.dwHighDateTime as u64) << 32 | ft.dwLowDateTime as u64) / 10_000_000 - 11_644_473_600;
    let fs = std::fs::metadata(&file)
        .unwrap()
        .modified()
        .unwrap()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    std::fs::remove_dir_all(&dir).unwrap();
    assert!(unix.abs_diff(fs) <= 2, "shell {unix} vs fs {fs}");
}

#[test]
fn virtual_folders_open_and_enumerate() {
    let _c = ComInit::sta();
    for name in ["shell:MyComputerFolder", "shell:RecycleBinFolder"] {
        let (f, items) = list(name).unwrap();
        assert!(!f.columns().is_empty(), "{name} has columns");
        let _ = items.len();
    }
}

#[test]
fn this_pc_lists_drives_and_no_hidden_by_default_folders() {
    let _c = ComInit::sta();
    let (_, items) = list("shell:MyComputerFolder").unwrap();
    let names: Vec<String> = items.iter().map(|i| i.display_name()).collect();
    assert!(
        items.iter().any(|i| i.parsing_name() == r"C:\"),
        "{names:?}"
    );
    // The folders Windows 11 marks HiddenByDefault stay out; where the keys are absent there is nothing to check.
    let all = namespace_keys(
        HKEY_LOCAL_MACHINE,
        w!(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\MyComputer\NameSpace"),
    );
    for (guid, _) in all.iter().filter(|k| k.1) {
        assert!(
            items
                .iter()
                .all(|i| !i.parsing_name().eq_ignore_ascii_case(&format!("::{guid}"))),
            "{guid} is hidden by default: {names:?}"
        );
    }
    assert!(items.iter().all(|i| i.is_folder()), "{names:?}");
}

#[test]
fn hidden_by_default_keys_are_skipped() {
    use windows::Win32::System::Registry::{
        REG_DWORD,
        REG_OPTION_VOLATILE,
        RegCreateKeyExW,
        RegDeleteKeyW,
        RegSetValueExW,
    };
    // Not below Software\rexplorer-test: a volatile key there would refuse the keys the install checks make.
    let base = format!(r"Software\rexplorer-hidden-keys-{}", std::process::id());
    let make = |name: &str, hidden: Option<u32>| unsafe {
        let mut k = HKEY::default();
        let sub = HSTRING::from(format!(r"{base}\{name}"));
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            &sub,
            None,
            PCWSTR::null(),
            REG_OPTION_VOLATILE,
            KEY_READ | windows::Win32::System::Registry::KEY_WRITE,
            None,
            &mut k,
            None,
        )
        .ok()
        .unwrap();
        if let Some(v) = hidden {
            RegSetValueExW(
                k,
                w!("HiddenByDefault"),
                None,
                REG_DWORD,
                Some(&v.to_le_bytes()),
            )
            .ok()
            .unwrap();
        }
        let _ = RegCloseKey(k);
    };
    make("{A}", Some(1));
    make("{B}", Some(0));
    make("{C}", None);
    make("NotAGuid", None);
    let wbase = HSTRING::from(base.as_str());
    let mut seen = visible_namespace_keys(HKEY_CURRENT_USER, PCWSTR(wbase.as_ptr()));
    seen.sort();
    for sub in ["{A}", "{B}", "{C}", "NotAGuid", ""] {
        let _ = unsafe {
            RegDeleteKeyW(
                HKEY_CURRENT_USER,
                &HSTRING::from(format!(r"{base}\{sub}").trim_end_matches('\\')),
            )
        };
    }
    assert_eq!(seen, ["{B}", "{C}"]);
}

#[test]
fn this_pc_details_show_total_and_free_space_of_c_by_default() {
    use windows::Win32::Foundation::PROPERTYKEY;
    use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    use windows::core::GUID;
    let _c = ComInit::sta();
    let (pc, items) = list("shell:MyComputerFolder").unwrap();
    let c = items.iter().find(|i| i.parsing_name() == r"C:\").expect("C: listed");
    let fmtid = GUID::from_u128(0x9B174B35_40FF_11D2_A27E_00C04FC30871);
    let shown = pc.columns();
    // System.Capacity is pid 3, System.FreeSpace pid 2.
    let of = |pid| {
        shown
            .iter()
            .find(|col| {
                pc.column_key(col.index)
                    .is_some_and(|k: PROPERTYKEY| k.fmtid == fmtid && k.pid == pid)
            })
            .expect("on by default")
    };
    let gb = |text: String| {
        let digits: String = text
            .chars()
            .take_while(|ch| ch.is_ascii_digit() || *ch == '.' || *ch == ',')
            .collect();
        let n: f64 = digits.replace(',', ".").parse().expect(&text);
        n * match text
            .trim_start_matches(|ch: char| ch.is_ascii_digit() || ch == '.' || ch == ',')
            .trim()
        {
            "TB" => 1024.0,
            "GB" => 1.0,
            "MB" => 1.0 / 1024.0,
            u => panic!("{u}"),
        }
    };
    let (total, free) = (gb(c.detail(of(3).index)), gb(c.detail(of(2).index)));
    let (mut t, mut f) = (0u64, 0u64);
    unsafe { GetDiskFreeSpaceExW(w!(r"C:\"), None, Some(&mut t), Some(&mut f)).unwrap() };
    let g = |b: u64| b as f64 / (1u64 << 30) as f64;
    assert!(
        (total - g(t)).abs() < 1.0 && (free - g(f)).abs() < 1.0,
        "shell {total}/{free} GB, system {}/{}",
        g(t),
        g(f)
    );
}

#[test]
fn child_folder_opens_and_parent_returns() {
    let _c = ComInit::sta();
    let (pc, items) = list("shell:MyComputerFolder").unwrap();
    let c = items.iter().find(|i| i.parsing_name() == r"C:\").expect("C: drive listed");
    assert!(c.is_folder());
    let drive = pc.child(c).unwrap();
    assert_eq!(drive.parsing_name, r"C:\");
    assert!(!drive.enumerate().unwrap().is_empty());
    assert_eq!(drive.parent().unwrap().parsing_name, pc.parsing_name);
    // Root of the namespace: This PC's parent is the desktop, whose parent is None.
    assert!(pc.parent().unwrap().parent().is_none());
}

/// Read only: the shell's desktop root shows what is in the user's and in the public Desktop folder.
#[test]
fn desktop_root_merges_user_and_public_desktops() {
    use windows::Win32::UI::Shell::{FOLDERID_Desktop, FOLDERID_PublicDesktop};
    let _c = ComInit::sta();
    let shown: Vec<String> = ShellFolder::desktop()
        .unwrap()
        .enumerate()
        .unwrap()
        .iter()
        .map(|i| i.parsing_name().to_lowercase())
        .collect();
    for id in [&FOLDERID_Desktop, &FOLDERID_PublicDesktop] {
        let dir = crate::install::known_folder(id).unwrap();
        for e in std::fs::read_dir(&dir).unwrap().flatten() {
            let attrs = std::os::windows::fs::MetadataExt::file_attributes(&e.metadata().unwrap());
            if attrs & (2 | 4) == 0 {
                let p = e.path().display().to_string().to_lowercase();
                assert!(
                    shown.contains(&p),
                    "{p} missing from the desktop root: {shown:?}"
                );
            }
        }
    }
}

#[test]
fn enumeration_caps_and_cancellation_are_exact() {
    let _com = ComInit::sta();
    let dir = std::env::temp_dir().join(format!("rexplorer-enum-bound-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for i in 0..258 {
        std::fs::create_dir_all(dir.join(format!("{i:04}"))).unwrap();
    }
    let f = ShellFolder::parse(dir.to_str().unwrap()).unwrap();
    for max in [0, 1, 255, 256, 257, 258, 259] {
        assert_eq!(f.subfolders_up_to(max).unwrap().len(), max.min(258));
    }
    let checks = std::cell::Cell::new(0);
    let cancelled = f.enumerate_cancellable(&|| {
        let n = checks.get() + 1;
        checks.set(n);
        n > 3
    });
    assert_eq!(
        cancelled.err().unwrap().code(),
        windows::Win32::Foundation::E_ABORT
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn short_shell_batches_do_not_truncate_worker_listings() {
    let _com = ComInit::mta();
    let dir = std::env::temp_dir().join(format!("rexplorer-enum-short-{}", std::process::id()));
    for name in ["sub-a", "sub-b"] {
        std::fs::create_dir_all(dir.join(name)).unwrap();
    }
    for name in ["a.txt", "b.txt", "c.txt"] {
        std::fs::write(dir.join(name), b"x").unwrap();
    }
    let f = ShellFolder::parse(dir.to_str().unwrap()).unwrap();
    let mut listed: Vec<_> = f.enumerate().unwrap().iter().map(|i| i.file_name()).collect();
    let mut streamed = Vec::new();
    f.enumerate_stream(|i| {
        streamed.push(i.file_name());
        true
    })
    .unwrap();
    let mut folders: Vec<_> =
        f.subfolders_up_to(10).unwrap().iter().map(|i| i.file_name()).collect();
    std::fs::remove_dir_all(&dir).unwrap();
    listed.sort();
    streamed.sort();
    folders.sort();
    assert_eq!(listed, ["a.txt", "b.txt", "c.txt", "sub-a", "sub-b"]);
    assert_eq!(streamed, listed);
    assert_eq!(folders, ["sub-a", "sub-b"]);
}

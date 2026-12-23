use super::*;

fn sample() -> Session {
    Session {
        tabs: vec!["C:/a".into(), "::{GUID}/x=y".into()],
        active: 1,
        view: "icons".into(),
        show_tree: true,
        show_sidebar: false,
        show_preview: true,
        show_details: false,
        tree_width: 300,
        preview_width: 500,
        ..Session::default()
    }
}

fn stored<'a>(s: &'a Session, key: &str) -> Option<&'a FolderView> {
    s.folders.iter().find(|(k, _)| k == key).map(|(_, f)| f)
}

fn default_fv(view: &str, col: u32) -> FolderView {
    FolderView {
        view: view.into(),
        sort: (col, true),
        group: Some(2),
        cols: vec![(0, 300), (3, 0)],
        density: String::new(),
    }
}

#[test]
fn the_two_defaults_round_trip_through_folders_txt() {
    let mut s = Session::default();
    s.remember("C:\\a", default_fv("details", 1));
    s.remember(DEFAULT_GENERAL, default_fv("tiles", 3));
    s.remember(DEFAULT_PICTURES, default_fv("icons", 0));
    let (back, extra) = parse_folders(&format_folders(&s.folders, &[]));
    assert_eq!(back, *s.folders);
    assert!(extra.is_empty());
    assert_eq!(
        stored(&s, DEFAULT_PICTURES).map(|f| f.view.as_str()),
        Some("icons")
    );
    assert_eq!(stored(&s, DEFAULT_GENERAL).map(|f| f.sort), Some((3, true)));
}

#[test]
fn the_defaults_survive_the_cap_on_remembered_folders() {
    let mut s = Session::default();
    s.remember(DEFAULT_GENERAL, default_fv("tiles", 0));
    for i in 0..MAX_FOLDERS + 20 {
        s.remember(&format!("C:\\f{i}"), default_fv("details", 0));
    }
    assert_eq!(s.folders.len(), MAX_FOLDERS);
    assert!(
        stored(&s, DEFAULT_GENERAL).is_some(),
        "the oldest entry was the default, and stayed"
    );
    assert!(stored(&s, "C:\\f0").is_none(), "an old folder went instead");
}

#[test]
fn a_window_writes_only_what_it_changed_over_what_the_others_wrote() {
    let f = |pairs: &[(&str, &str)]| {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), fv(v, (0, false), None, &[])))
            .collect::<Vec<_>>()
    };
    let keys = |v: &[(String, FolderView)]| {
        v.iter().map(|(k, f)| format!("{k}={}", f.view)).collect::<Vec<_>>().join(" ")
    };
    // This window read A and B at start; another window since wrote B as list and C.
    let mut s = Session {
        folders: std::sync::Arc::new(f(&[("C:\\a", "icons"), ("C:\\b", "icons")])),
        ..Session::default()
    };
    let disk = f(&[("C:\\c", "tiles"), ("C:\\b", "list"), ("C:\\a", "icons")]);
    s.remember("c:\\A", fv("details", (0, false), None, &[]));
    assert_eq!(
        keys(&merge_folders(disk.clone(), &s.folders, &s.touched, false)),
        "c:\\A=details C:\\c=tiles C:\\b=list",
        "B stays the other window's"
    );
    // A forgotten folder goes from the file too; one only the other window has stays.
    s.forget(|k| k.eq_ignore_ascii_case("C:\\b"));
    assert_eq!(
        keys(&merge_folders(disk.clone(), &s.folders, &s.touched, false)),
        "c:\\A=details C:\\c=tiles"
    );
    // Nothing touched: the file as it is.
    assert_eq!(merge_folders(disk.clone(), &[], &[], false), disk);
    // Reset Folders drops what the others wrote before it; a folder remembered after it stays.
    s.reset_folders();
    assert!(merge_folders(disk.clone(), &s.folders, &s.touched, s.cleared).is_empty());
    s.remember("C:\\d", fv("list", (0, false), None, &[]));
    assert_eq!(
        keys(&merge_folders(disk, &s.folders, &s.touched, s.cleared)),
        "C:\\d=list"
    );
    // The cap still holds, and a default outlives the oldest folders.
    let many: Vec<_> = (0..MAX_FOLDERS)
        .map(|i| (format!("C:\\f{i}"), fv("icons", (0, false), None, &[])))
        .collect();
    let mut s = Session::default();
    s.remember(DEFAULT_GENERAL, fv("tiles", (0, false), None, &[]));
    let out = merge_folders(many, &s.folders, &s.touched, false);
    assert_eq!(
        (
            out.len(),
            out[0].0.as_str(),
            out.last().map(|l| l.0.as_str())
        ),
        (MAX_FOLDERS, DEFAULT_GENERAL, Some("C:\\f498"))
    );
}

/// These tests check the disk merge/rollback/refusal contract, not the
/// production lock's two-second timeout. All test fixtures share the same
/// user-wide Windows writer mutex even though their directories are distinct.
/// Wait for ownership before the actual save; a recursive acquisition on
/// this thread is immediate. Retry only lock contention, never a read/write.
fn fixture_transaction(
    dir: &Path,
) -> Result<rexplorer_core::settings::Transaction, rexplorer_core::settings::SettingsError> {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        match rexplorer_core::settings::transaction(dir) {
            Err(e) if e.kind() == std::io::ErrorKind::TimedOut && Instant::now() < deadline => {
                continue;
            }
            result => return result,
        }
    }
}

fn save_fixture_folders(p: &Path, s: &mut Session) -> Result<(), FolderSaveError> {
    if s.touched.is_empty() && !s.cleared {
        return save_folders_to(p, s);
    }
    let dir = p.parent().ok_or(FolderSaveError::MissingParent)?;
    let _fixture_guard = fixture_transaction(dir).map_err(FolderSaveError::Lock)?;
    save_folders_to(p, s)
}

fn save_fixture_session(
    p: &Path,
    s: &Session,
) -> Result<(), rexplorer_core::settings::SettingsError> {
    let _fixture_guard = fixture_transaction(p.parent().expect("test fixture directory"))?;
    save_to(p, s)
}

#[test]
fn save_folders_rereads_the_file_and_skips_when_nothing_changed() {
    let fixture =
        crate::test_temp::TestDir::new_in(&std::env::temp_dir(), "session-merge").unwrap();
    let dir = fixture.path();
    let p = dir.join("folders.txt");
    let original = format_folders(
        &[("C:\\other".to_string(), fv("tiles", (0, false), None, &[]))],
        &[],
    );
    std::fs::write(&p, &original).unwrap();
    let mut s = Session::default();
    save_folders_to(&p, &mut s).unwrap();
    assert_eq!(
        std::fs::read_to_string(&p).unwrap(),
        original,
        "nothing touched, nothing written"
    );
    s.remember("C:\\mine", fv("list", (0, false), None, &[]));
    save_fixture_folders(&p, &mut s).unwrap();
    let back = parse_folders(&std::fs::read_to_string(&p).unwrap()).0;
    assert_eq!(
        back.iter().map(|(k, _)| k.as_str()).collect::<Vec<_>>(),
        ["C:\\mine", "C:\\other"]
    );
    assert_eq!(
        ((*s.folders).clone(), s.touched.len()),
        (back, 0),
        "the window takes the merged list"
    );
    // An unreadable (invalid UTF-8) file is never replaced with defaults.
    // Failed saves must not lose pending edits, even on repeated attempts.
    let damaged = b"\xff\xfe junk";
    std::fs::write(&p, damaged).unwrap();
    let mut s = Session::default();
    // No pending edits: even a damaged file is left alone, without a read.
    save_folders_to(&p, &mut s).unwrap();
    assert_eq!(std::fs::read(&p).unwrap().as_slice(), damaged);
    s.remember("ftp://u:pw@h/x", fv("icons", (0, false), None, &[]));
    s.remember("C:\\mine", fv("list", (0, false), None, &[]));
    let pending = s.touched.clone();
    let remembered = s.folders.clone();
    for _ in 0..2 {
        let error = save_fixture_folders(&p, &mut s).unwrap_err();
        assert!(
            matches!(&error, FolderSaveError::Read(e) if e.kind() == std::io::ErrorKind::InvalidData),
            "unexpected save error: {error:?}"
        );
        assert_eq!(std::fs::read(&p).unwrap().as_slice(), damaged);
        assert_eq!(s.touched, pending);
        assert_eq!(s.folders, remembered);
    }

    // Once the user replaces the damaged file with a valid empty store,
    // retrying persists the local edit, but never the FTP password.
    std::fs::write(&p, format_folders(&[], &[])).unwrap();
    save_fixture_folders(&p, &mut s).unwrap();
    save_fixture_folders(&p, &mut s).unwrap();
    let text = std::fs::read_to_string(&p).unwrap();
    let (back, _) = parse_folders(&text);
    assert_eq!(back.len(), 1, "{text}");
    assert_eq!(back[0].0, "C:\\mine");
    assert!(!text.contains("pw") && s.folders.iter().any(|(k, _)| k == "ftp://u:pw@h/x"));
}

#[test]
fn restores_rules() {
    assert!(restores(true, false, false, false));
    assert!(restores(true, false, false, true), "recover is unchanged");
    assert!(restores(false, true, false, false));
    assert!(!restores(false, true, true, false), "new window");
    assert!(!restores(false, true, false, true), "paths given");
    assert!(!restores(false, false, false, false));
}

#[test]
fn recovery_opens_home_for_the_tabs_that_were_loading() {
    let tabs = |v: &[&str]| v.iter().map(|t| t.to_string()).collect::<Vec<_>>();
    let parsing = |n: &str| {
        if n == "shell:Downloads" {
            r"C:\D".to_string()
        } else {
            n.to_string()
        }
    };
    let saved = tabs(&[r"C:\a", r"c:\CRASH", "shell:Downloads", "ftp://u@h/x"]);
    let got = recover_tabs(
        saved.clone(),
        "C:\\crash\nC:\\D\nftp://u@h/x\n",
        parsing,
        "HOME",
    );
    assert_eq!(
        got,
        tabs(&[r"C:\a", "HOME", "HOME", "HOME"]),
        "by parsing name, any case"
    );
    assert_eq!(
        recover_tabs(saved.clone(), "", parsing, "HOME"),
        saved,
        "nothing was loading"
    );
    assert_eq!(
        recover_tabs(tabs(&[""]), "\n\n", parsing, "HOME"),
        tabs(&[""]),
        "an empty line matches nothing"
    );
}

#[test]
fn round_trip_with_equals_in_tab() {
    let s = sample();
    assert_eq!(parse(&format(&s)), s);
}

#[test]
fn details_flag_round_trip_and_exclusion() {
    let s = Session {
        show_details: true,
        show_preview: false,
        ..sample()
    };
    assert_eq!(parse(&format(&s)), s);
    let both = parse("preview=1\ndetails=1\n");
    assert!(both.show_preview && !both.show_details);
    assert!(parse("details=1\n").show_details);
    assert!(
        !parse("preview=1\n").show_details,
        "an old file without the key"
    );
}

#[test]
fn ftp_passwords_are_not_persisted() {
    let s = Session {
        tabs: vec!["ftp://u:pw@h/x".into()],
        ..Session::default()
    };
    assert!(!format(&s).contains("pw"));
    assert_eq!(parse(&format(&s)).tabs, vec!["ftp://u@h/x".to_string()]);
}

#[test]
fn a_tab_with_a_line_break_adds_no_lines() {
    let s = Session {
        tabs: vec!["ftp://h/a\ntab=\\\\attacker\\share\nview=x".into(), "C:\\b".into()],
        ..Session::default()
    };
    let back = parse(&format(&s));
    assert_eq!(
        (back.tabs, back.view.as_str()),
        (vec!["C:\\b".to_string()], "details")
    );
    // The active tab keeps its place among the tabs written, and a skipped active one gives way to the nearest.
    let tabs = |v: &[&str]| v.iter().map(|t| t.to_string()).collect::<Vec<_>>();
    let s = Session {
        tabs: tabs(&["C:\\a", "ftp://h/x\ny", "C:\\c", "C:\\d"]),
        active: 2,
        ..Session::default()
    };
    let back = parse(&format(&s));
    assert_eq!(
        (back.tabs[back.active].as_str(), back.tabs.len()),
        ("C:\\c", 3)
    );
    let s = Session { active: 1, ..s };
    assert_eq!(
        parse(&format(&s)).active,
        0,
        "C:\\a, before the skipped one"
    );
    let s = Session {
        tabs: tabs(&["ftp://h/x\ny", "C:\\b"]),
        active: 0,
        ..Session::default()
    };
    assert_eq!(parse(&format(&s)).active, 0, "C:\\b, after it");
}

#[test]
fn clamping_and_unknown_lines() {
    assert_eq!(
        parse(&format!("tab={}\ntab=C:\\b\n", "t".repeat(40_000))).tabs,
        [r"C:\b"],
        "no path is that long"
    );
    let s = parse("junk\nfoo=bar\ntab=a\ntab=b\nactive=9\ntree_width=5\npreview_width=99999\n");
    assert_eq!(s.active, 1);
    assert_eq!(s.tree_width, 120);
    assert_eq!(s.preview_width, 1200);
    assert_eq!(parse("active=4").active, 0);
    assert_eq!(s.extra, vec![("foo".to_string(), "bar".to_string())]);
    assert!(format(&s).ends_with("foo=bar\n"));
    assert_eq!(parse(&format(&s)), s);
}

/// session.txt as 0.1.0 through 0.1.4 wrote it (their writers are identical).
const SESSION_0_1: &str = "tab=C:\\Users\\x\ntab=::{20D04FE0-3AEA-1069-A2D8-08002B30309D}\nactive=1\nview=icons\ntree=1\nsidebar=0\npreview=1\n\
    tree_width=300\npreview_width=500\n";

#[test]
fn v0_1_session_migrates_and_round_trips() {
    let s = parse(SESSION_0_1);
    assert_eq!(
        (
            s.tabs.len(),
            s.active,
            s.view.as_str(),
            s.show_tree,
            s.show_sidebar
        ),
        (2, 1, "icons", true, false)
    );
    assert_eq!(
        (
            s.show_preview,
            s.show_details,
            s.tree_width,
            s.preview_width,
            s.format
        ),
        (true, false, 300, 500, FORMAT)
    );
    assert!(s.extra.is_empty());
    let text = format(&s);
    assert!(text.starts_with("format=1\ntab="), "{text}");
    assert_eq!(parse(&text), s);
    // Only a format 0 file gets the sidebar migration.
    assert!(parse("format=1\ntree=1\n").show_tree);
}

#[test]
fn newer_session_keeps_its_format_and_unknown_keys() {
    let s = parse("format=4\ntab=C:\\a\ntree=1\nsidebar=0\nribbon=1\nlayout=a=b\n");
    assert_eq!((s.format, s.show_tree, s.tabs.len()), (4, true, 1));
    let text = format(&s);
    assert!(
        text.starts_with("format=4\n")
            && text.contains("ribbon=1\n")
            && text.contains("layout=a=b\n"),
        "{text}"
    );
    assert_eq!(parse(&text), s);
}

#[test]
fn newer_folders_lines_are_kept() {
    let f = vec![("C:\\a".to_string(), fv("icons", (0, false), None, &[]))];
    let text = format!(
        "format=3\n{}new-record\n",
        format_folders(&f, &[]).trim_start_matches("format=2\n")
    );
    let (back, extra) = parse_folders(&text);
    assert_eq!(back, f);
    assert_eq!(
        extra,
        vec!["format=3".to_string(), "new-record".to_string()]
    );
    let again = format_folders(&back, &extra);
    assert!(
        !again.contains("format=2") && again.ends_with("format=3\nnew-record\n"),
        "{again}"
    );
    assert_eq!(parse_folders(&again), (back, extra));
    // Junk in this build's format is dropped, not kept.
    assert_eq!(parse_folders("format=1\njunk\n").1, Vec::<String>::new());
    assert_eq!(parse_folders("junk\n").1, Vec::<String>::new());
}

#[test]
fn sessions_before_the_sidebar_get_it() {
    let old = parse("tab=C:\\Windows\nactive=0\nview=details\ntree=1\npreview=0\ntree_width=240\n");
    assert!(!old.show_tree && old.show_sidebar);
    assert_eq!(old.tree_width, 240);
    let new = parse("tree=1\nsidebar=0\n");
    assert!(new.show_tree && !new.show_sidebar);
}

#[test]
fn missing_file_is_default_and_save_load_equal() {
    let fixture = crate::test_temp::TestDir::new_in(&std::env::temp_dir(), "session").unwrap();
    let dir = fixture.path();
    let p = dir.join("session.txt");
    assert_eq!(load_from(&p), Session::default());
    save_fixture_session(&p, &sample()).unwrap();
    assert_eq!(load_from(&p), sample());
}

fn fv(view: &str, sort: (u32, bool), group: Option<u32>, cols: &[(u32, i32)]) -> FolderView {
    FolderView {
        view: view.into(),
        sort,
        group,
        cols: cols.to_vec(),
        density: String::new(),
    }
}

#[test]
fn folders_round_trip() {
    let f = vec![
        (
            "C:\\a=b".to_string(),
            fv("icons", (3, true), Some(3), &[(0, 300), (3, 120)]),
        ),
        (
            "::{20D04FE0-3AEA-1069-A2D8-08002B30309D}\\x".to_string(),
            fv("details", (0, false), None, &[]),
        ),
    ];
    assert!(format_folders(&f, &[]).starts_with("format=2\n"));
    assert_eq!(parse_folders(&format_folders(&f, &[])), (f, Vec::new()));
}

#[test]
fn folders_keep_new_view_names() {
    let f = vec![
        ("C:\\a".to_string(), fv("list", (0, false), None, &[])),
        (
            "C:\\b".to_string(),
            fv("tiles", (2, true), Some(2), &[(0, 280)]),
        ),
        ("C:\\c".to_string(), fv("content", (0, false), None, &[])),
    ];
    assert_eq!(parse_folders(&format_folders(&f, &[])).0, f);
}

#[test]
fn folders_bounded_and_bad_lines_skipped() {
    let mut s = Session::default();
    for i in 0..600 {
        s.remember(&format!("C:\\f{i}"), fv("details", (0, false), None, &[]));
    }
    assert_eq!(
        (s.folders.len(), s.folders[0].0.as_str()),
        (500, "C:\\f599")
    );
    s.remember("C:\\A", fv("icons", (0, false), None, &[]));
    s.remember("c:\\a", fv("details", (0, false), None, &[]));
    assert_eq!(
        s.folders.iter().filter(|(k, _)| k.eq_ignore_ascii_case("C:\\a")).count(),
        1
    );
    assert_eq!(s.folders[0].1.view, "details");
    assert!(parse_folders("junk\nicons\tx\t1\t-\t\tC:\\a\n").0.is_empty());
    let cols = (0..1200).map(|i| format!("{i}:99999")).collect::<Vec<_>>().join(",");
    let p = parse_folders(&format!("icons\t0\t0\t-\t{cols}\tC:\\a\n")).0;
    assert_eq!((p[0].1.cols.len(), p[0].1.cols[0].1), (MAX_COLS, 4000));
    assert!(
        parse_folders(&format!("icons\t0\t0\t-\t\tC:\\{}\n", "x".repeat(MAX_LINE)))
            .0
            .is_empty()
    );
    let ftp = [(
        "ftp://u:pw@h/x".to_string(),
        fv("icons", (0, false), None, &[]),
    )];
    assert!(!format_folders(&ftp, &[]).contains("pw"));
}

#[test]
fn folders_file_round_trip() {
    let fixture = crate::test_temp::TestDir::new_in(&std::env::temp_dir(), "folders").unwrap();
    let dir = fixture.path();
    let p = dir.join("folders.txt");
    let read = || std::fs::read_to_string(&p).map(|t| parse_folders(&t).0).unwrap_or_default();
    assert!(read().is_empty());
    let f = vec![(
        "C:\\a".to_string(),
        fv("small", (2, true), Some(2), &[(0, 280), (2, 90)]),
    )];
    std::fs::write(&p, format_folders(&f, &[])).unwrap();
    assert_eq!(read(), f);
    // More than 32 columns (More... checks any number) survive a restart, up to every column a folder has.
    let many: Vec<(u32, i32)> = (0..1000).map(|i| (i, 4000)).collect();
    let f = vec![(
        format!("C:\\{}", "p".repeat(2000)),
        fv("details", (0, false), None, &many),
    )];
    std::fs::write(&p, format_folders(&f, &[])).unwrap();
    assert_eq!(read(), f);
}

#[test]
fn debounce_timing() {
    let t0 = Instant::now();
    let mut d = Debounce::new(Duration::from_secs(2));
    assert!(d.should_save(t0));
    assert!(!d.should_save(t0 + Duration::from_secs(1)));
    assert!(d.should_save(t0 + Duration::from_secs(2)));
    assert!(!d.should_save(t0 + Duration::from_secs(3)));
    assert_eq!(
        d.remaining(t0 + Duration::from_secs(3)),
        Duration::from_secs(1)
    );
    assert_eq!(d.remaining(t0 + Duration::from_secs(9)), Duration::ZERO);
}

// Fuzz-style: seeded junk through the session and folders parsers (a tiny xorshift, no dependency).
fn junk(seed: u64, max: u64) -> String {
    const T: &[&str] = &[
        "tab=",
        "active=",
        "view=",
        "tree_width=",
        "preview_width=",
        "preview=",
        "details=",
        "format=",
        "=",
        "\n",
        "\r\n",
        "\t",
        "-",
        "0",
        "1",
        "9",
        "99999999999999999999",
        "-5",
        "details",
        "C:\\a",
        "0:100,",
        "1:99999",
        ":",
        ",",
        "x",
        "\u{e9}",
    ];
    let mut s = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut next = move || {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        s
    };
    let n = next() % (max + 1);
    (0..n).map(|_| T[(next() % T.len() as u64) as usize]).collect()
}

#[test]
fn fuzz_session_file_keeps_its_clamps() {
    for seed in 0..500 {
        let s = parse(&junk(seed, 120));
        assert!(s.active < s.tabs.len().max(1), "seed {seed}");
        assert!(
            (s.tree_width == 0 || (120..=1200).contains(&s.tree_width))
                && (s.preview_width == 0 || (120..=1200).contains(&s.preview_width)),
            "seed {seed}"
        );
        assert!(!(s.show_details && s.show_preview), "seed {seed}");
        assert_eq!(format(&parse(&format(&s))), format(&s), "seed {seed}");
    }
}

#[test]
fn hostile_session_and_folders_files() {
    let big = "9".repeat(40);
    let lone = String::from_utf16_lossy(&[0xD800, 0x61]);
    for t in [
        "a".repeat(1 << 20),
        "=".repeat(100_000),
        format!(
            "tab={}\nactive={big}\ntree_width={big}\npreview_width=-{big}\nformat={big}",
            "t".repeat(1 << 20)
        ),
        format!("\0=\0\ntab=\0\n{lone}={lone}"),
        format!(
            "icons\t{big}\t1\t-\t0:100\tC:\\a\nicons\t3\t1\t{big}\t{big}:{big}\tC:\\b\nformat={big}"
        ),
        format!("icons\t3\t1\t-\t{}\tC:\\a", "1:5,".repeat(100_000)),
        "\t".repeat(100_000),
    ] {
        let s = parse(&t);
        assert!(
            s.active < s.tabs.len().max(1)
                && (s.tree_width == 0 || (120..=1200).contains(&s.tree_width))
                && (s.preview_width == 0 || (120..=1200).contains(&s.preview_width))
        );
        assert_eq!(format(&parse(&format(&s))), format(&s));
        let (f, extra) = parse_folders(&t);
        assert!(f.len() <= MAX_FOLDERS && f.iter().all(|(_, v)| v.cols.len() <= MAX_COLS));
        let out = format_folders(&f, &extra);
        assert_eq!(format_folders(&parse_folders(&out).0, &extra), out);
    }
}

#[test]
fn fuzz_folders_file_keeps_its_caps() {
    let mut parsed = 0;
    for seed in 0..500 {
        // Pure junk, plus valid lines with one field swapped for junk so the number checks and caps are reached.
        let mut lines = vec![junk(seed, 120)];
        for l in 0..8 {
            let k = seed * 8 + l;
            let mut f = [
                "icons".to_string(),
                "3".into(),
                "1".into(),
                "-".into(),
                "0:100,1:99999".into(),
                ["C:\\a", "c:\\A", "C:\\b"][(k % 3) as usize].into(),
            ];
            if let Some(x) = f.get_mut((k % 7) as usize) {
                *x = junk(k, 3);
            }
            lines.push(f.join("\t"));
        }
        let (f, _) = parse_folders(&lines.join("\n"));
        assert!(f.len() <= MAX_FOLDERS, "seed {seed}");
        for (i, (k, v)) in f.iter().enumerate() {
            assert!(
                !k.is_empty()
                    && v.cols.len() <= MAX_COLS
                    && v.cols.iter().all(|c| (0..=4000).contains(&c.1)),
                "seed {seed}"
            );
            assert!(
                f[..i].iter().all(|(o, _)| !o.eq_ignore_ascii_case(k)),
                "seed {seed}: duplicate {k:?}"
            );
        }
        // format_folders drops keys it cannot write (a tab in the key), so compare the written form.
        let out = format_folders(&f, &[]);
        assert_eq!(
            format_folders(&parse_folders(&out).0, &[]),
            out,
            "seed {seed}"
        );
        parsed += f.len();
    }
    assert!(
        parsed > 500,
        "the valid lines must reach the caps: {parsed}"
    );
}

#[test]
fn an_own_column_in_folders_txt_reads_both_ways() {
    use crate::nav::{chosen_columns, extra_wanted};
    let own = crate::own_cols::Own::Sha256.index();
    // This build writes the column's key like a shell column's.
    let mine = [(
        "C:\\x".to_string(),
        fv("details", (0, false), None, &[(0, 300), (own, 480), (3, 0)]),
    )];
    let text = format_folders(&mine, &[]);
    assert_eq!(
        text,
        format!("format={FOLDERS_FORMAT}\ndetails\t0\t0\t-\t0:300,{own}:480,3:0\t\tC:\\x\n")
    );
    // An older build reads it with this same parser: the line and the column's key stay, and it writes them back.
    let (read, extra) = parse_folders(&text);
    assert_eq!((&read[..], extra.len()), (&mine[..], 0));
    assert_eq!(format_folders(&read, &extra), text);
    // Its folder offers no column with that key (asked for it, the shell answers nothing: own_cols' tests), so
    // its header leaves the column out and keeps the rest in order.
    let shell = [0, 1, 2, 3];
    assert_eq!(extra_wanted(&shell, &read[0].1.cols), [own]);
    assert_eq!(chosen_columns(&shell, &read[0].1.cols), [0, 3]);
    // This build offers it in a file system folder, at its place.
    let offered: Vec<u32> = shell
        .iter()
        .copied()
        .chain(crate::own_cols::offered("C:\\x").iter().map(|c| c.index))
        .collect();
    assert_eq!(chosen_columns(&offered, &read[0].1.cols), [0, own, 3]);
    assert_eq!(
        extra_wanted(&offered, &read[0].1.cols),
        Vec::<u32>::new(),
        "never asked of the shell"
    );
    // An older build's file, with no own column, reads in this build as it always did.
    let old = format!("format={FORMAT}\nicons\t3\t1\t2\t0:300,3:0\tD:\\y\n");
    assert_eq!(
        parse_folders(&old).0,
        [(
            "D:\\y".to_string(),
            fv("icons", (3, true), Some(2), &[(0, 300), (3, 0)])
        )]
    );
}

#[test]
fn split_round_trips() {
    let s = Session {
        tabs: vec!["C:\\a".into(), "C:\\b".into(), "C:\\c".into()],
        active: 2,
        split: Some(0),
        split_focus_second: true,
        split_ratio: 650,
        ..Session::default()
    };
    let back = parse(&format(&s));
    assert_eq!(
        (
            back.active,
            back.split,
            back.split_focus_second,
            back.split_ratio
        ),
        (2, Some(0), true, 650)
    );
    assert!(back.extra.is_empty());
    // One pane writes no split, and keeps the ratio for the next time.
    let one = parse(&format(&Session { split: None, ..s }));
    assert_eq!((one.split, one.split_ratio), (None, 650));
}

#[test]
fn compare_content_round_trips() {
    let on = parse(&format(&Session {
        compare_content: true,
        ..Session::default()
    }));
    assert!(on.compare_content && on.extra.is_empty());
    assert!(!parse(&format(&Session::default())).compare_content);
    assert!(
        !format(&Session::default()).contains("compare_rules"),
        "nothing written for the default"
    );
    assert!(parse("compare_rules=subfolders=1;content=1;tolerance=2\n").compare_content);
}

#[test]
fn split_out_of_range_is_single() {
    let s = parse("tab=a\ntab=b\nactive=1\nsplit=5\nsplit_ratio=5000\n");
    assert_eq!((s.split, s.split_ratio), (None, 900));
    assert_eq!(
        parse("tab=a\ntab=b\nactive=1\nsplit=1\n").split,
        None,
        "the active tab is no other pane"
    );
    assert_eq!(parse("tab=a\ntab=b\nactive=1\nsplit=x\n").split, None);
    assert_eq!(parse("tab=a\ntab=b\nactive=1\nsplit=0\n").split, Some(0));
}

#[test]
fn older_build_keeps_split_as_extra() {
    // An older build reads the split keys as unknown lines and writes them back: this build finds the split again.
    let old = Session {
        tabs: vec!["a".into(), "b".into()],
        active: 1,
        extra: vec![
            ("split".into(), "0".into()),
            ("split_focus".into(), "second".into()),
            ("split_ratio".into(), "300".into()),
        ],
        ..Session::default()
    };
    let text = format(&old);
    let back = parse(&text);
    assert_eq!(
        (back.split, back.split_focus_second, back.split_ratio),
        (Some(0), true, 300)
    );
}

#[test]
fn density_schema_migrations_keep_v1_and_refuse_future_writes() {
    let fixture =
        crate::test_temp::TestDir::new_in(&std::env::temp_dir(), "folder-format").unwrap();
    let dir = fixture.path();
    let path = dir.join("folders.txt");
    let original = "format=1\ndetails\t0\t0\t-\t0:300\tC:\\old\n";
    std::fs::write(&path, original).unwrap();
    let mut session = Session::default();
    session.remember(
        "C:\\new",
        FolderView {
            density: "gallery".into(),
            ..fv("icons", (0, false), None, &[])
        },
    );
    save_fixture_folders(&path, &mut session).unwrap();
    let v2 = std::fs::read_to_string(&path).unwrap();
    assert!(v2.starts_with("format=2\n"));
    assert_eq!(
        std::fs::read_to_string(path.with_extension("txt.v1.bak")).unwrap(),
        original
    );
    let (back, _) = parse_folders(&v2);
    assert!(back.iter().any(|(p, v)| p == "C:\\new" && v.density == "gallery"));
    assert!(back.iter().any(|(p, v)| p == "C:\\old" && v.density.is_empty()));
    let future = v2.replace("format=2", "format=9");
    std::fs::write(&path, &future).unwrap();
    session.remember("C:\\third", fv("list", (0, false), None, &[]));
    let error = save_fixture_folders(&path, &mut session).unwrap_err();
    assert!(matches!(error, FolderSaveError::FutureFormat), "{error:?}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), future);
}

#[test]
fn a_stale_or_damaged_v1_backup_rotates_instead_of_being_trusted() {
    // Rollback, then the old binary edits folders.txt and this build
    // migrates again: the first backup no longer holds the bytes being
    // replaced, so the second copy rotates beside it, neither overwritten.
    let fixture =
        crate::test_temp::TestDir::new_in(&std::env::temp_dir(), "folder-rotate").unwrap();
    let dir = fixture.path();
    let path = dir.join("folders.txt");
    let backup = path.with_extension("txt.v1.bak");
    let rotated = PathBuf::from(format!("{}.1", backup.display()));
    let first = "format=1\ndetails\t0\t0\t-\t0:300\tC:\\first\n";
    std::fs::write(&path, first).unwrap();
    let mut session = Session::default();
    session.remember("C:\\new", fv("icons", (0, false), None, &[]));
    save_fixture_folders(&path, &mut session).unwrap();
    assert!(std::fs::read_to_string(&path).unwrap().starts_with("format=2\n"));
    assert_eq!(std::fs::read_to_string(&backup).unwrap(), first);
    assert!(!rotated.exists(), "a matching backup needs no rotation");
    // The user rolls back to the v1 file; the old binary then remembers
    // another folder in it before this build writes again.
    let second = "format=1\ndetails\t0\t0\t-\t0:300\tC:\\second\n";
    std::fs::write(&path, second).unwrap();
    session.remember("C:\\again", fv("list", (0, false), None, &[]));
    save_fixture_folders(&path, &mut session).unwrap();
    let v2 = std::fs::read_to_string(&path).unwrap();
    assert!(v2.starts_with("format=2\n"), "{v2}");
    assert!(
        v2.contains("C:\\second"),
        "the rolled-back edit migrates: {v2}"
    );
    assert_eq!(
        std::fs::read_to_string(&backup).unwrap(),
        first,
        "kept as it was"
    );
    assert_eq!(
        std::fs::read_to_string(&rotated).unwrap(),
        second,
        "the bytes actually replaced are the new rollback copy"
    );

    // An empty or truncated backup from an interrupted first migration is
    // not a rollback copy either: it is kept, and the real bytes rotate.
    for (tag, damaged) in [("empty", ""), ("truncated", "format=1\ndet")] {
        let fixture =
            crate::test_temp::TestDir::new_in(&std::env::temp_dir(), &format!("folder-{tag}"))
                .unwrap();
        let dir = fixture.path();
        let path = dir.join("folders.txt");
        let backup = path.with_extension("txt.v1.bak");
        let rotated = PathBuf::from(format!("{}.1", backup.display()));
        let original = "format=1\ndetails\t0\t0\t-\t0:300\tC:\\old\n";
        std::fs::write(&path, original).unwrap();
        std::fs::write(&backup, damaged).unwrap();
        let mut session = Session::default();
        session.remember("C:\\new", fv("icons", (0, false), None, &[]));
        save_fixture_folders(&path, &mut session).unwrap();
        assert!(
            std::fs::read_to_string(&path).unwrap().starts_with("format=2\n"),
            "{tag}: migration still happens, with a real backup"
        );
        assert_eq!(
            std::fs::read_to_string(&backup).unwrap(),
            damaged,
            "{tag}: kept"
        );
        assert_eq!(
            std::fs::read_to_string(&rotated).unwrap(),
            original,
            "{tag}: rotated copy holds the replaced bytes"
        );
    }
}

#[test]
fn oversized_session_and_folders_are_not_replaced_by_defaults() {
    let fixture =
        crate::test_temp::TestDir::new_in(&std::env::temp_dir(), "session-budget").unwrap();
    let session_path = fixture.path().join("session.txt");
    let too_many = "tab=C:\\path\n".repeat(MAX_SESSION_TABS + 1);
    std::fs::write(&session_path, &too_many).unwrap();
    assert!(load_from(&session_path).tabs.is_empty());
    let error = save_fixture_session(&session_path, &Session::default()).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData, "{error:?}");
    assert_eq!(std::fs::read_to_string(&session_path).unwrap(), too_many);

    let folder_path = fixture.path().join("folders.txt");
    let file = std::fs::File::create(&folder_path).unwrap();
    file.set_len(MAX_FOLDERS_BYTES as u64 + 1).unwrap();
    drop(file);
    let mut s = Session::default();
    s.remember("C:\\test", fv("icons", (0, false), None, &[]));
    let error = save_fixture_folders(&folder_path, &mut s).unwrap_err();
    assert!(
        matches!(&error, FolderSaveError::Read(e) if e.kind() == std::io::ErrorKind::FileTooLarge),
        "unexpected save error: {error:?}"
    );
    assert_eq!(
        std::fs::metadata(&folder_path).unwrap().len(),
        MAX_FOLDERS_BYTES as u64 + 1
    );
}

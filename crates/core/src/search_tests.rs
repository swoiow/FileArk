use super::*;
use crate::com::ComInit;

fn temp_root(tag: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("rexplorer-search-{tag}-{}", std::process::id()))
}

#[test]
fn walk_finds_nested_file() {
    let _c = ComInit::mta();
    let dir = temp_root("nested");
    std::fs::create_dir_all(dir.join("a").join("b")).unwrap();
    for p in ["a/b/needle-x.txt", "needle-y.txt", "other.txt"] {
        std::fs::write(dir.join(p), b"x").unwrap();
    }
    let root = ShellFolder::parse(dir.to_str().unwrap()).map(|f| f.pidl);
    let want = ShellFolder::parse(dir.join("a").join("b").to_str().unwrap()).unwrap().pidl;
    let mut hits = Vec::new();
    let res = root.and_then(|r| {
        walk(
            &r,
            &Query::parse("needle"),
            Scope::default(),
            &AtomicBool::new(false),
            &mut |h| hits.extend(h),
        )
    });
    std::fs::remove_dir_all(&dir).unwrap();
    res.unwrap();
    // Display names follow the user's "hide extensions for known file types" setting.
    let bare = |s: String| s.trim_end_matches(".txt").to_string();
    let mut names: Vec<String> = hits.iter().map(|h| bare(h.item.display_name())).collect();
    names.sort();
    assert_eq!(names, ["needle-x", "needle-y"]);
    let x = hits.iter().find(|h| bare(h.item.display_name()) == "needle-x").unwrap();
    assert!(x.folder.ends_with('b'), "{}", x.folder);
    assert!(
        unsafe { windows::Win32::UI::Shell::ILIsEqual(want.as_ptr(), x.pidl.as_ptr()) }.as_bool(),
        "the hit carries its folder's PIDL"
    );
}

#[test]
fn a_walk_that_is_not_recursive_stays_in_the_root_folder() {
    let _c = ComInit::mta();
    let dir = temp_root("shallow");
    std::fs::create_dir_all(dir.join("a")).unwrap();
    for p in ["a/needle-deep.txt", "needle-top.txt"] {
        std::fs::write(dir.join(p), b"x").unwrap();
    }
    let root = ShellFolder::parse(dir.to_str().unwrap()).unwrap().pidl;
    let names = |recursive| {
        let mut out = Vec::new();
        let scope = Scope {
            recursive,
            ..Scope::default()
        };
        walk(
            &root,
            &Query::parse("needle"),
            scope,
            &AtomicBool::new(false),
            &mut |h| out.extend(h.iter().map(|h| h.item.file_name())),
        )
        .unwrap();
        out.sort();
        out
    };
    let got = (names(true), names(false));
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!(got.0, ["needle-deep.txt", "needle-top.txt"]);
    assert_eq!(got.1, ["needle-top.txt"]);
}

#[test]
fn a_file_swapped_between_the_two_openings_is_not_read() {
    let dir = temp_root("swap");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.txt"), "magic").unwrap();
    std::fs::write(dir.join("b.txt"), "other").unwrap();
    let plain = read_text_with(&dir.join("a.txt"), &|| {});
    let swapped = read_text_with(&dir.join("a.txt"), &|| {
        std::fs::rename(dir.join("b.txt"), dir.join("a.txt")).unwrap()
    });
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!(plain.as_deref(), Some("magic"));
    assert_eq!(
        swapped, None,
        "another file at the name is not what was checked"
    );
}

#[test]
fn a_walk_lists_protected_files_only_when_both_settings_show_them() {
    use windows::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_HIDDEN,
        FILE_ATTRIBUTE_SYSTEM,
        SetFileAttributesW,
    };
    let _c = ComInit::mta();
    let dir = temp_root("protected");
    std::fs::create_dir_all(&dir).unwrap();
    for n in ["needle.txt", "needle-h.txt", "needle-p.txt"] {
        std::fs::write(dir.join(n), b"x").unwrap();
    }
    let set = |n: &str, a| {
        unsafe { SetFileAttributesW(&windows::core::HSTRING::from(dir.join(n).as_os_str()), a) }
            .unwrap()
    };
    set("needle-h.txt", FILE_ATTRIBUTE_HIDDEN);
    set(
        "needle-p.txt",
        FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM,
    );
    let root = ShellFolder::parse(dir.to_str().unwrap()).unwrap().pidl;
    let names = |hidden, protected| {
        let mut out = Vec::new();
        walk(
            &root,
            &Query::parse("needle"),
            Scope {
                hidden,
                protected,
                ..Scope::default()
            },
            &AtomicBool::new(false),
            &mut |h| out.extend(h.iter().map(|h| h.item.file_name())),
        )
        .unwrap();
        out.sort();
        out
    };
    let got = [names(false, false), names(true, false), names(false, true), names(true, true)];
    std::fs::remove_dir_all(&dir).unwrap();
    // Hidden items are listed whatever the settings, as in 1.0.0.
    for g in &got[..3] {
        assert_eq!(g, &["needle-h.txt", "needle.txt"]);
    }
    assert_eq!(got[3], ["needle-h.txt", "needle-p.txt", "needle.txt"]);
}

#[test]
fn a_walk_enters_both_of_two_folders_that_differ_only_in_case() {
    let _c = ComInit::mta();
    let dir = temp_root("case");
    std::fs::create_dir_all(&dir).unwrap();
    let on = std::process::Command::new("fsutil.exe")
        .args(["file", "setCaseSensitiveInfo"])
        .arg(&dir)
        .arg("enable")
        .output()
        .is_ok_and(|o| o.status.success());
    if !on {
        let _ = std::fs::remove_dir_all(&dir);
        eprintln!("skipped: this volume has no case-sensitive folders");
        return;
    }
    // env: fsutil can report success on volumes that still fold case (redirected
    // TEMP, non-NTFS); verify the twins are really two folders before asserting.
    let made = ["Sub", "sub"].iter().all(|d| {
        std::fs::create_dir_all(dir.join(d)).is_ok()
            && std::fs::write(dir.join(d).join("needle.txt"), b"x").is_ok()
    }) && std::fs::read_dir(&dir).is_ok_and(|mut e| e.by_ref().count() == 2);
    if !made {
        let _ = std::fs::remove_dir_all(&dir);
        eprintln!("skipped: this volume folds folder case despite fsutil");
        return;
    }
    let root = ShellFolder::parse(dir.to_str().unwrap()).unwrap().pidl;
    let mut folders = Vec::new();
    walk(
        &root,
        &Query::parse("needle"),
        Scope::default(),
        &AtomicBool::new(false),
        &mut |h| folders.extend(h.into_iter().map(|h| h.folder)),
    )
    .unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    folders.sort();
    // By name: %TEMP% may be spelled with 8.3 names (hosted runners).
    let names: Vec<&str> = folders.iter().filter_map(|f| f.rsplit('\\').next()).collect();
    assert_eq!(names, ["Sub", "sub"]);
}

#[test]
fn walk_stops_when_cancelled() {
    let _c = ComInit::mta();
    let dir = temp_root("cancel");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("needle.txt"), b"x").unwrap();
    let root = ShellFolder::parse(dir.to_str().unwrap()).unwrap().pidl;
    let mut calls = 0;
    let res = walk(
        &root,
        &Query::parse("needle"),
        Scope::default(),
        &AtomicBool::new(true),
        &mut |_| calls += 1,
    );
    std::fs::remove_dir_all(&dir).unwrap();
    assert!(res.is_ok());
    assert_eq!(calls, 0);
}

#[test]
fn walk_applies_filters() {
    let _c = ComInit::mta();
    let dir = temp_root("filters");
    std::fs::create_dir_all(dir.join("photos")).unwrap();
    std::fs::write(dir.join("photos").join("trip.jpg"), vec![0u8; 3000]).unwrap();
    std::fs::write(dir.join("trip.txt"), b"x").unwrap();
    std::fs::write(dir.join("Tamaño.txt"), b"").unwrap();
    let root = ShellFolder::parse(dir.to_str().unwrap()).unwrap().pidl;
    let names = |q: &str| {
        let mut out = Vec::new();
        walk(
            &root,
            &Query::parse(q),
            Scope::default(),
            &AtomicBool::new(false),
            &mut |h| out.extend(h.iter().map(|h| h.item.file_name())),
        )
        .unwrap();
        out.sort();
        out
    };
    let got = [
        names("trip"),
        names("kind:picture"),
        names("kind:folder"),
        names("trip size:>2kb"),
        names("maÑ size:empty"),
        names("ext:txt date:today"),
    ];
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!(got[0], ["trip.jpg", "trip.txt"]);
    assert_eq!(got[1], ["trip.jpg"]);
    assert_eq!(got[2], ["photos"]);
    assert_eq!(got[3], ["trip.jpg"]);
    assert_eq!(got[4], ["Tamaño.txt"]);
    assert_eq!(got[5], ["Tamaño.txt", "trip.txt"]);
}

#[test]
fn decode_reads_ansi_text_that_is_not_utf8() {
    use windows::Win32::Globalization::GetACP;
    let cp1252 = b"Caf\xE9 cr\xE8me na\xEFve";
    // The system code page decides; on a Western system it is Windows-1252.
    if unsafe { GetACP() } == 1252 {
        assert_eq!(decode(cp1252).unwrap(), "Café crème naïve");
    }
    assert_eq!(
        decode("Café".as_bytes()).unwrap(),
        "Café",
        "valid UTF-8 stays UTF-8"
    );
    assert_eq!(decode(b"\xEF\xBB\xBFCaf\xC3\xA9").unwrap(), "Café");
    assert_eq!(decode(b"\xFF\xFEC\0a\0f\0\xE9\0").unwrap(), "Café");
    assert_eq!(decode(b"Caf\xE9\0"), None, "binary");
    assert_eq!(decode(b"").unwrap(), "");
}

#[test]
fn content_search_reads_text_files_only() {
    let _c = ComInit::mta();
    let dir = temp_root("contents");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("utf8.txt"), "The Magic WORD here").unwrap();
    let utf16: Vec<u8> = [0xFEFFu16]
        .into_iter()
        .chain("the magic word again".encode_utf16())
        .flat_map(u16::to_le_bytes)
        .collect();
    std::fs::write(dir.join("utf16.txt"), utf16).unwrap();
    std::fs::write(dir.join("binary.bin"), b"magic word\0\0\x01").unwrap();
    let mut big = b"magic word ".to_vec();
    big.resize(READ_LIMIT as usize + 1, b'x');
    std::fs::write(dir.join("big.txt"), big).unwrap();
    std::fs::write(dir.join("other.txt"), "nothing").unwrap();
    std::fs::write(dir.join("cp1252.txt"), b"un caf\xE9 fuerte").unwrap();
    let root = ShellFolder::parse(dir.to_str().unwrap()).unwrap().pidl;
    let names = |q: &Query| {
        let mut out = Vec::new();
        walk(
            &root,
            q,
            Scope::default(),
            &AtomicBool::new(false),
            &mut |h| out.extend(h.iter().map(|h| h.item.file_name())),
        )
        .unwrap();
        out.sort();
        out
    };
    let got = [
        names(&Query::parse("content:magic")),
        names(&Query::parse("content:\"magic word\" -name:utf16*")),
        names(&Query::parse("magic")),
        names(&Query::parse("magic").with_deep(true)),
        names(&Query::parse("content:café")),
    ];
    let over = read_text(&dir.join("big.txt"));
    // Making a link needs a privilege or developer mode: without it there is nothing to check.
    let linked = std::os::windows::fs::symlink_file(dir.join("utf8.txt"), dir.join("link.txt"))
        .is_ok()
        && read_text(&dir.join("link.txt")).is_some();
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!(got[0], ["utf16.txt", "utf8.txt"]);
    assert_eq!(got[1], ["utf8.txt"]);
    assert!(
        got[2].is_empty(),
        "plain words are names unless the option is on"
    );
    assert_eq!(got[3], got[0]);
    assert!(over.is_none(), "over the limit");
    assert!(!linked, "a link is not followed");
    if unsafe { windows::Win32::Globalization::GetACP() } == 1252 {
        assert_eq!(got[4], ["cp1252.txt"], "Windows-1252 text");
    }
}

#[test]
fn names_only_walk_delivers_bounded_batches_and_stops_in_a_large_directory() {
    let _com = ComInit::mta();
    let dir = temp_root("bounded-batches");
    std::fs::create_dir_all(&dir).unwrap();
    for i in 0..600 {
        std::fs::write(dir.join(format!("needle-{i:04}.txt")), []).unwrap();
    }
    let root = ShellFolder::parse(dir.to_str().unwrap()).unwrap().pidl;
    let cancel = AtomicBool::new(false);
    let mut batches = Vec::new();
    walk(
        &root,
        &Query::parse("needle").with_deep(false),
        Scope::default(),
        &cancel,
        &mut |hits| {
            batches.push(hits.len());
            cancel.store(true, Ordering::Relaxed);
        },
    )
    .unwrap();
    std::fs::remove_dir_all(dir).unwrap();
    assert_eq!(batches, [256]);
}

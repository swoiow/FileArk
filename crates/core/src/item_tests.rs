use super::*;

#[test]
fn a_private_dir_is_made_fresh_and_its_copies_are_never_written_over() {
    let dir = std::env::temp_dir().join(format!("rexplorer-private-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    private_dir(&dir).unwrap();
    assert!(
        private_dir(&dir).is_err(),
        "one that is there already is never taken"
    );
    // Its list: the user and the system, nothing inherited (icacls marks a protected list with no (I) entries).
    let out = std::process::Command::new("icacls").arg(&dir).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    let entries: Vec<&str> = text.lines().filter(|l| l.contains("(F)")).collect();
    assert_eq!(entries.len(), 2, "{text}");
    assert!(!text.contains("(I)"), "{text}");
    let _com = crate::com::ComInit::sta();
    let src = dir.with_extension("src.txt");
    std::fs::write(&src, "new").unwrap();
    let mut abs = std::ptr::null_mut();
    unsafe {
        windows::Win32::UI::Shell::SHParseDisplayName(
            &HSTRING::from(src.as_os_str()),
            None,
            &mut abs,
            0,
            None,
        )
    }
    .unwrap();
    let pidl = unsafe { Pidl::from_raw(abs) };
    let file = dir.join("1.txt");
    std::fs::write(&file, "planted").unwrap();
    assert!(
        copy_stream(&pidl, 10, &file, &|| false).is_err(),
        "a file already there is not written over"
    );
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "planted");
    assert_eq!(
        copy_stream(&pidl, 10, &dir.join("2.txt"), &|| false).unwrap(),
        3
    );
    assert_eq!(std::fs::read_to_string(dir.join("2.txt")).unwrap(), "new");
    assert_eq!(
        copy_stream(&pidl, 3, &dir.join("3.txt"), &|| false).unwrap(),
        3,
        "exactly the limit"
    );
    let over = copy_stream(&pidl, 2, &dir.join("4.txt"), &|| false);
    assert_eq!(
        over.map_err(|e| e.code()),
        Err(ERROR_FILE_TOO_LARGE.to_hresult()),
        "more than the limit is no copy"
    );
    let _ = std::fs::remove_file(&src);
    let _ = std::fs::remove_dir_all(&dir);
}
use crate::com::ComInit;
use crate::folder::ShellFolder;

#[test]
fn shows_over_the_eight_cases() {
    // (hidden, protected, show_hidden, show_protected) -> shown; a protected item is always hidden too.
    let cases = [
        (false, false, false, false, true),
        (false, false, true, true, true),
        (true, false, false, false, false),
        (true, false, true, false, true),
        (true, true, false, true, false),
        (true, true, true, false, false),
        (true, true, true, true, true),
        (false, false, false, true, true),
    ];
    for (h, p, sh, sp, want) in cases {
        assert_eq!(
            shows(h, p, sh, sp),
            want,
            "hidden={h} protected={p} show_hidden={sh} show_protected={sp}"
        );
    }
}

#[test]
fn verbatim_paths_for_drives_and_shares() {
    use std::path::Path;
    assert_eq!(verbatim(Path::new(r"C:\a\b.txt")), r"\\?\C:\a\b.txt");
    assert_eq!(
        verbatim(Path::new(r"\\srv\share\b.txt")),
        r"\\?\UNC\srv\share\b.txt"
    );
    assert_eq!(verbatim(Path::new(r"\\?\C:\a")), r"\\?\C:\a");
}

#[test]
fn is_file_name_takes_only_a_plain_name() {
    for ok in ["a.txt", "new (1).jpg", "..a", "a..", ".hidden", "a b", "ñ.md"] {
        assert!(is_file_name(ok), "{ok:?}");
    }
    for bad in [
        "",
        ".",
        "..",
        r"..\x.jpg",
        r"sub\y.jpg",
        "a/b",
        "a:b",
        r"C:\x",
        "a*b",
        "a?b",
        "a\"b",
        "a<b",
        "a>b",
        "a|b",
        "a\tb",
        "a\0b",
    ] {
        assert!(!is_file_name(bad), "{bad:?}");
    }
}

#[test]
fn split_icon_round_trip() {
    assert_eq!(split_icon(5 | (2 << 24)), (5, 2));
    assert_eq!(split_icon(0x00FF_FFFF), (0xFF_FFFF, 0));
    assert!((15u32 << 24) as i32 > 0);
}

#[test]
fn cloud_states_from_attributes_and_their_packing() {
    // FILE_ATTRIBUTE_ARCHIVE alone, a pinned file, online-only placeholders (data access, open, offline), and
    // pinned winning over a recall bit while it downloads.
    assert_eq!(cloud_state(0x20), 0);
    assert_eq!(cloud_state(0x20 | 0x0008_0000), CLOUD_PINNED);
    assert_eq!(cloud_state(0x20 | 0x0040_0000), CLOUD_ONLINE);
    assert_eq!(cloud_state(0x10 | 0x0004_0000), CLOUD_ONLINE);
    assert_eq!(cloud_state(0x1000), CLOUD_ONLINE);
    assert_eq!(cloud_state(0x0008_0000 | 0x0040_0000), CLOUD_PINNED);
    // An unpinned (being freed) file with its data still local: no mark.
    assert_eq!(cloud_state(0x0010_0000), 0);
    // Bits 28-29 carry it next to the index and overlay; bit 31 stays clear.
    let packed = 0x00AB_CDEF | (3 << 24) | (CLOUD_PINNED << 28) as i32;
    assert_eq!(
        (split_icon(packed), cloud_of(packed)),
        ((0xAB_CDEF, 3), CLOUD_PINNED)
    );
    assert!(packed > 0 && cloud_of(5) == 0);
}

#[test]
fn shortcut_has_an_overlay_and_a_text_file_not() {
    let _c = ComInit::sta();
    let dir = std::env::temp_dir().join(format!("rexplorer-overlay-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("t.txt"), b"x").unwrap();
    make_shortcut(&dir.join("t.txt"), &dir.join("t.lnk"));
    let f = ShellFolder::parse(dir.to_str().unwrap()).unwrap();
    let items = f.enumerate().unwrap();
    let overlay = |name: &str| {
        items
            .iter()
            .find(|i| i.file_name() == name)
            .map(|i| split_icon(i.icon_index(&f.pidl).1).1)
    };
    let (lnk, txt) = (overlay("t.lnk"), overlay("t.txt"));
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        lnk.unwrap() > 0,
        "the shortcut arrow overlay (absent if the Shell Icons 29 override removed it)"
    );
    assert_eq!(txt, Some(0));
}

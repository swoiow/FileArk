use super::*;

fn crc32(data: &[u8]) -> u32 {
    let mut c = !0u32;
    for &b in data {
        c ^= b as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 {
                (c >> 1) ^ 0xEDB88320
            } else {
                c >> 1
            };
        }
    }
    !c
}

fn vint(mut v: u64) -> Vec<u8> {
    let mut o = Vec::new();
    loop {
        let b = (v & 0x7F) as u8;
        v >>= 7;
        if v == 0 {
            o.push(b);
            return o;
        }
        o.push(b | 0x80);
    }
}

fn header(body: &[u8]) -> Vec<u8> {
    let mut after = vint(body.len() as u64);
    after.extend_from_slice(body);
    let mut h = crc32(&after).to_le_bytes().to_vec();
    h.extend(after);
    h
}

fn fixture(dir: &Path) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    let name = b"docs/a.txt";
    let mut f = vec![2, 0x02];
    for v in [5, 0, 5, 0x20, 0, 0, name.len() as u64] {
        f.extend(vint(v));
    }
    f.extend_from_slice(name);
    let mut rar = vec![0x52, 0x61, 0x72, 0x21, 0x1A, 0x07, 0x01, 0x00];
    rar.extend(header(&[1, 0, 0]));
    rar.extend(header(&f));
    rar.extend_from_slice(b"hello");
    rar.extend(header(&[5, 0, 0]));
    let p = dir.join("t.rar");
    std::fs::write(&p, rar).unwrap();
    p
}

fn entry(name: &str, is_dir: bool, size: u64, dos_time: u32) -> Entry {
    Entry {
        path: name.into(),
        name: name.into(),
        parent: String::new(),
        is_dir,
        size,
        packed: 0,
        dos_time,
    }
}

#[test]
fn split_table() {
    let s = |t: &str| split_archive_path(t).map(|(a, d)| (a.to_string_lossy().into_owned(), d));
    assert_eq!(
        s("C:\\a\\b.rar\\docs\\x"),
        Some(("C:\\a\\b.rar".into(), "docs\\x".into()))
    );
    assert_eq!(
        s("C:/a/B.RAR/docs/x/"),
        Some(("C:/a/B.RAR".into(), "docs\\x".into()))
    );
    assert_eq!(
        s("C:\\a\\b.rar"),
        Some(("C:\\a\\b.rar".into(), String::new()))
    );
    assert_eq!(s("C:\\a\\b.txt"), None);
    assert_eq!(s("C:\\a.rarx\\b"), None);
}

#[test]
fn split_non_ascii_components() {
    let s = |t: &str| split_archive_path(t).map(|(a, d)| (a.to_string_lossy().into_owned(), d));
    assert_eq!(
        s("E:\\写真\\x.rar\\a"),
        Some(("E:\\写真\\x.rar".into(), "a".into()))
    );
    assert_eq!(s("E:\\写真\\b"), None);
}

#[test]
fn detail_formatting() {
    let dos = ((2024 - 1980) << 25) | (3 << 21) | (5 << 16) | (14 << 11) | (30 << 5);
    let f = entry("Photo.jpg", false, 1536 * 1024, dos);
    assert_eq!(ArchiveListing::detail(&f, 0), "Photo.jpg");
    assert_eq!(ArchiveListing::detail(&f, 1), "2024-03-05 14:30");
    assert_eq!(ArchiveListing::detail(&f, 2), "JPG file");
    assert_eq!(ArchiveListing::detail(&f, 3), "1.5 MB");
    let d = entry("docs", true, 0, 0);
    assert_eq!(ArchiveListing::detail(&d, 1), "");
    assert_eq!(ArchiveListing::detail(&d, 2), "File folder");
    assert_eq!(ArchiveListing::detail(&d, 3), "");
    assert_eq!(
        ArchiveListing::detail(&entry("README", false, 10, 0), 2),
        "File"
    );
    assert_eq!(
        ArchiveListing::detail(&entry("README", false, 10, 0), 3),
        "10 B"
    );
}

#[test]
fn showable_members_and_their_folder() {
    assert!(showable(&entry("a.JPG", false, 10, 0), false));
    assert!(
        !showable(&entry("a.jpg", false, MEMBER_MAX + 1, 0), false),
        "over the cap"
    );
    assert!(!showable(&entry("a.jpg", true, 0, 0), false), "a directory");
    assert!(
        !showable(&entry("a.txt", false, 10, 0), false),
        "text only for the preview"
    );
    assert!(showable(&entry("a.txt", false, 10, 0), true));
    assert!(!showable(&entry("a.exe", false, 10, 0), true));
    // A view's thumbnails stop extracting at VIEW_MAX, and a solid archive's never start.
    assert!(thumbnail_fits(false, 0, MEMBER_MAX) && thumbnail_fits(false, VIEW_MAX - 10, 10));
    assert!(
        !thumbnail_fits(false, VIEW_MAX - 9, 10),
        "past the view's budget"
    );
    assert!(!thumbnail_fits(false, u64::MAX, 10), "no overflow");
    assert!(!thumbnail_fits(true, 0, 10), "a solid archive");
    let (a, b) = (
        show_dir(Path::new("C:\\x\\a.rar")),
        show_dir(Path::new("C:\\x\\b.rar")),
    );
    assert!(a.starts_with(session_dir()) && b.starts_with(session_dir()) && a != b);
    assert_eq!(a, show_dir(Path::new("C:\\x\\a.rar")));
}

#[test]
fn extract_into_reuses_and_stays_inside() {
    let dir = std::env::temp_dir().join(format!(
        "rexplorer-archive_view-into-{}",
        std::process::id()
    ));
    let rar = fixture(&dir);
    let e = open(&rar, "").unwrap().entries.iter().find(|e| !e.is_dir).cloned().unwrap();
    let root = dir.join("show");
    let p1 = extract_into(&rar, &e, &root).unwrap();
    let p2 = extract_into(&rar, &e, &root).unwrap();
    let inside = p1.starts_with(&root);
    let text = std::fs::read_to_string(&p1);
    // The member alone: its scratch folder is gone.
    let beside = p1.parent().and_then(|d| std::fs::read_dir(d).ok()).map_or(0, |d| d.count());
    let _ = std::fs::remove_dir_all(&dir);
    assert!(inside && p1 == p2);
    assert_eq!(beside, 1);
    assert_eq!(text.unwrap(), "hello");
}

#[test]
fn drag_out_extracts_files_and_folders_under_the_show_dir() {
    let dir = std::env::temp_dir().join(format!(
        "rexplorer-archive_view-drag-{}",
        std::process::id()
    ));
    let rar = fixture(&dir);
    let l = open(&rar, "").unwrap();
    let docs = l.rows()[0].clone();
    let file = l.entries.iter().find(|e| !e.is_dir).cloned().unwrap();
    let paths = l.extract_for_drag(&[docs, file]);
    let root = show_dir(&rar);
    let text = paths.as_ref().ok().map(|p| {
        (
            std::fs::read_to_string(p[0].join("a.txt")).ok(),
            std::fs::read_to_string(&p[1]).ok(),
        )
    });
    let _ = std::fs::remove_dir_all(&root);
    // The app removes the per-process folder at exit; the test process must too.
    let _ = std::fs::remove_dir(session_dir());
    let _ = std::fs::remove_dir_all(&dir);
    let paths = paths.unwrap();
    assert_eq!(paths, [root.join("docs"), root.join("docs").join("a.txt")]);
    assert_eq!(text, Some((Some("hello".into()), Some("hello".into()))));
}

#[test]
fn browse_and_extract() {
    let dir = std::env::temp_dir().join(format!("rexplorer-archive_view-{}", std::process::id()));
    let rar = fixture(&dir);
    let root = open(&rar, "").unwrap();
    assert_eq!(root.title(), "t.rar");
    assert_eq!(root.rows().len(), 1);
    assert!(open(&rar, "nope").unwrap().rows().is_empty());
    assert_eq!(open(&rar, "DOCS").unwrap().rows().len(), 1);
    // The actual navigation route opens the directory selected from the
    // root listing, not a second in-place enter/up state machine.
    let l = open(&rar, &root.rows()[0].path).unwrap();
    assert_eq!(l.title(), "docs");
    assert!(l.editing_name().ends_with("t.rar\\docs"));
    let e = l.rows()[0].clone();
    assert_eq!(e.name, "a.txt");
    let p1 = l.extract_for_open(&e).unwrap();
    let text = std::fs::read_to_string(&p1).unwrap();
    let p2 = l.extract_for_open(&e).unwrap();
    let all = dir.join("all");
    let all_ok = archive::extract_all(&rar, &all, &|| false).is_ok()
        && all.join("docs").join("a.txt").exists();
    assert_eq!(open(&rar, "").unwrap().title(), "t.rar");
    let _ = std::fs::remove_dir_all(&dir);
    if let Some(p) = p1.parent().and_then(|p| p.parent()) {
        let _ = std::fs::remove_dir_all(p);
    }
    assert_eq!(text, "hello");
    assert_eq!(p1, p2);
    assert!(all_ok);
}

#[test]
fn extract_into_refuses_existing_unsafe_cache_leaf() {
    let dir = std::env::temp_dir().join(format!(
        "rexplorer-archive_view-cache-link-{}",
        std::process::id()
    ));
    let rar = fixture(&dir);
    let e = open(&rar, "").unwrap().entries.into_iter().find(|e| !e.is_dir).unwrap();
    let root = dir.join("show");
    let target = root.join(&e.path);
    std::fs::create_dir_all(target.parent().unwrap()).unwrap();
    let outside = dir.join("outside.txt");
    std::fs::write(&outside, b"hello").unwrap();
    std::fs::hard_link(&outside, &target).unwrap();
    assert!(cached_member(&root, &e).is_none());
    assert!(extract_into(&rar, &e, &root).is_err());
    assert_eq!(std::fs::read(&outside).unwrap(), b"hello");
    std::fs::remove_file(&target).unwrap();
    std::fs::write(&target, b"bad").unwrap();
    assert!(cached_member(&root, &e).is_none());
    assert!(extract_into(&rar, &e, &root).is_err());
    assert_eq!(std::fs::read(&target).unwrap(), b"bad");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_same_size_replacement_is_another_cache_revision() {
    let dir =
        std::env::temp_dir().join(format!("rexplorer-archive_view-rev-{}", std::process::id()));
    let rar = fixture(&dir);
    let before = show_dir(&rar);
    assert_eq!(before, show_dir(&rar), "unchanged archive, same cache");
    // Replace in place with different bytes of exactly the same size.
    let mut bytes = std::fs::read(&rar).unwrap();
    let n = bytes.len();
    bytes[n - 10] ^= 0xFF;
    let next = dir.join("next.rar");
    std::fs::write(&next, &bytes).unwrap();
    std::fs::rename(&next, &rar).unwrap();
    assert_eq!(std::fs::metadata(&rar).unwrap().len(), n as u64);
    assert_ne!(before, show_dir(&rar), "same name and size, new revision");
    let _ = std::fs::remove_dir_all(&dir);
}

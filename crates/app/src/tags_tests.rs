use super::*;

fn temp(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("filebox-tags-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d.join("tags.txt")
}

fn set(path: &str, tag: &str) -> Change {
    Change::Set {
        path: path.into(),
        tags: vec![tag.into()],
        note: String::new(),
    }
}

#[test]
fn two_windows_keep_each_others_changes() {
    let p = temp("two");
    let (mut a, mut b) = (Store::default(), Store::default());
    a.fresh_at(&p);
    b.fresh_at(&p);
    assert_eq!(a.commit_at(&p, vec![set("C:\\a.txt", "from-a")]), Ok(true));
    // B has not read A's write: its own change goes over the file read again, A's stays.
    assert_eq!(b.commit_at(&p, vec![set("C:\\b.txt", "from-b")]), Ok(true));
    let disk = match Tags::parse(&std::fs::read(&p).unwrap()) {
        Parsed::Items(t) => t,
        Parsed::Newer(_) | Parsed::TooLarge => panic!(),
    };
    assert!(disk.get("C:\\a.txt").is_some() && disk.get("C:\\b.txt").is_some());
    // A sees B's at its next look, not before.
    assert!(a.get("C:\\b.txt").is_none());
    std::thread::sleep(std::time::Duration::from_millis(20));
    assert!(a.fresh_at(&p));
    assert!(a.get("C:\\b.txt").is_some());
    assert!(!a.fresh_at(&p), "unchanged since: not read again");
    // The same move seen twice (filebox's own rename, then the shell's notification): one write.
    let mv = || {
        vec![Change::Move {
            from: "C:\\a.txt".into(),
            to: "C:\\c.txt".into(),
        }]
    };
    assert_eq!(a.commit_at(&p, mv()), Ok(true));
    let after = std::fs::read(&p).unwrap();
    assert_eq!(b.commit_at(&p, mv()), Ok(false));
    assert_eq!(std::fs::read(&p).unwrap(), after);
    let _ = std::fs::remove_dir_all(p.parent().unwrap());
}

#[test]
fn a_save_by_replacement_preserves_the_original_tag() {
    let p = temp("save");
    let original = p.with_file_name("doc.txt").display().to_string();
    let backup = p.with_file_name("backup.tmp").display().to_string();
    let mut s = Store::default();
    std::fs::write(&backup, b"prior").unwrap();
    s.commit_at(&p, vec![set(&backup, "kept")]).unwrap();
    s.recent.push((
        std::time::Instant::now(),
        original.clone(),
        backup.clone(),
        s.get(&backup).unwrap().clone(),
    ));
    assert!(!s.recover_saves(&p));
    std::fs::write(&original, b"saved").unwrap();
    std::fs::remove_file(&backup).unwrap();
    assert!(s.recover_saves(&p));
    assert_eq!(s.get(&original).unwrap().tags, ["kept"]);
    assert!(s.get(&backup).is_none());
    let _ = std::fs::remove_dir_all(p.parent().unwrap());
}

#[test]
fn a_newer_file_is_left_alone() {
    let p = temp("newer");
    let text = "format=9\nwhatever a newer build writes\n";
    std::fs::write(&p, text).unwrap();
    let mut s = Store::default();
    s.fresh_at(&p);
    assert!(s.newer && s.tags.is_empty());
    assert_eq!(
        s.commit_at(&p, vec![set("C:\\a.txt", "x")]),
        Err(Refused::Newer)
    );
    assert_eq!(std::fs::read_to_string(&p).unwrap(), text);
    let _ = std::fs::remove_dir_all(p.parent().unwrap());
}

#[test]
fn moves_come_from_renames_and_moves_undone() {
    let id = (1, [0; 16]);
    let ops = [
        Op::Rename {
            from: "C:\\a".into(),
            to: "C:\\b".into(),
            id,
        },
        Op::Moved(vec![("C:\\x".into(), "D:\\x".into(), id)]),
        Op::Created(vec![]),
    ];
    assert_eq!(
        moves_of(&ops),
        [
            ("C:\\a".to_string(), "C:\\b".to_string()),
            ("C:\\x".to_string(), "D:\\x".to_string())
        ]
    );
}

#[test]
fn color_and_text_from_different_windows_merge_without_losing_other_fields() {
    let p = temp("color-text");
    let (mut a, mut b) = (Store::default(), Store::default());
    a.fresh_at(&p);
    b.fresh_at(&p);
    let path = "C:\\a.txt";
    assert_eq!(
        a.commit_at(
            &p,
            vec![Change::SetColor {
                path: path.into(),
                color: Some(tags::ColorLabel::Green),
            }]
        ),
        Ok(true)
    );
    assert_eq!(b.commit_at(&p, vec![set(path, "work")]), Ok(true));
    assert!(b.has_colors);
    let entry = b.get(path).unwrap();
    assert_eq!(entry.color, Some(tags::ColorLabel::Green));
    assert_eq!(entry.tags, ["work"]);
    let clear = Change::SetColor {
        path: path.into(),
        color: None,
    };
    let undo = b.tags.saved_changes(std::slice::from_ref(&clear));
    assert_eq!(b.commit_at(&p, vec![clear]), Ok(true));
    assert!(!b.has_colors);
    assert_eq!(a.commit_at(&p, vec![set(path, "later")]), Ok(true));
    assert_eq!(b.commit_at(&p, undo.changes()), Ok(true));
    assert_eq!(b.get(path).unwrap().tags, ["later"]);
    assert_eq!(b.get(path).unwrap().color, Some(tags::ColorLabel::Green));
    let _ = std::fs::remove_dir_all(p.parent().unwrap());
}

#[test]
fn oversized_store_is_not_replaced_or_added_to_pending() {
    let p = temp("oversized");
    let file = std::fs::File::create(&p).unwrap();
    file.set_len(tags::MAX_STORE_BYTES as u64 + 1).unwrap();
    drop(file);
    let mut s = Store::default();
    assert!(!s.fresh_at(&p));
    assert_eq!(
        s.commit_at(&p, vec![set(r"C:\a", "x")]),
        Err(Refused::Limit)
    );
    assert!(s.tags.is_empty() && s.pending.is_empty());
    assert_eq!(
        std::fs::metadata(&p).unwrap().len(),
        tags::MAX_STORE_BYTES as u64 + 1
    );
    let _ = std::fs::remove_dir_all(p.parent().unwrap());
}

#[test]
fn a_full_unsaved_queue_refuses_new_changes_without_mutating_the_store() {
    let mut s = Store {
        pending: (0..tags::MAX_ITEMS).map(|i| set(&format!(r"C:\f{i}"), "x")).collect(),
        ..Store::default()
    };
    assert_eq!(s.defer(vec![set(r"C:\new", "x")], 1), Err(Refused::Limit));
    assert_eq!(s.pending.len(), tags::MAX_ITEMS);
    assert!(s.tags.is_empty());
}

#[test]
fn color_dot_is_symmetric_premultiplied_and_preserves_rim_only_for_badges() {
    for side in [8, 10, 12, 16, 24] {
        let stride = side as usize * 4 + 16;
        let mut plain = vec![0xCD; stride * side as usize];
        let mut badge = plain.clone();
        assert!(raster_color_dot(
            &mut plain, stride, side, 0, 0x0000FF, 0xFFFFFF
        ));
        assert!(raster_color_dot(
            &mut badge, stride, side, 6, 0x0000FF, 0xFFFFFF
        ));
        let alpha =
            |pixels: &[u8], x: i32, y: i32| pixels[y as usize * stride + x as usize * 4 + 3];
        assert_eq!(alpha(&plain, 0, 0), 0);
        assert_eq!(alpha(&plain, side / 2, side / 2), 255);
        let mut rim_seen = false;
        let mut smooth = false;
        for y in 0..side {
            for x in 0..side {
                let a = alpha(&plain, x, y);
                assert_eq!(a, alpha(&plain, side - x - 1, y));
                assert_eq!(a, alpha(&badge, x, y));
                let p = y as usize * stride + x as usize * 4;
                assert!(plain[p..p + 3].iter().all(|&v| v <= a));
                assert!(badge[p..p + 3].iter().all(|&v| v <= a));
                rim_seen |= badge[p] > plain[p];
                smooth |= a > 0 && a < 255;
            }
            assert!(
                plain[y as usize * stride + side as usize * 4..(y + 1) as usize * stride]
                    .iter()
                    .all(|&v| v == 0xCD)
            );
        }
        assert!(rim_seen && smooth);
    }
}

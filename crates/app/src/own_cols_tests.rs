use super::*;

fn temp(tag: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("rexplorer-own-cols-{tag}-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn hex_of(v: &Value) -> String {
    match v {
        Value::Digest(d) => hash::hex(d),
        Value::Unreadable(k) => format!("{k:?}"),
    }
}

#[test]
fn keys_are_past_every_shell_column_and_within_16_bits() {
    assert_eq!(Own::of(Own::Sha256.index()), Some(Own::Sha256));
    assert_eq!((Own::Tags.index(), Own::Note.index()), (0xF001, 0xF002));
    assert!(Own::ALL.iter().all(|o| is_own(o.index())
        && o.index() > 1000
        && 1 + (o.index() as usize) < 0x10001
        && Own::of(o.index()) == Some(*o)));
    assert_eq!(Own::Compare.index(), 0xF003);
    assert!(
        !is_own(0) && !is_own(999) && !is_own(0x10000) && is_own(0xF004),
        "a newer build's own column is still own"
    );
    assert_eq!(Own::of(0xF004), None);
    assert_eq!(
        offered("C:\\x").iter().map(|c| c.index).collect::<Vec<_>>(),
        [BASE, BASE + 1, BASE + 2]
    );
    assert!(
        offered("::{20D04FE0-3AEA-1069-A2D8-08002B30309D}").is_empty()
            && offered("ftp://h/").is_empty()
    );
    assert_eq!(offered("\\\\server\\share").len(), 3);
}

#[test]
fn no_shell_folder_answers_an_own_columns_key() {
    // What an older build does with the key it reads in folders.txt: asks the folder, gets nothing, leaves it out.
    let _com = rexplorer_core::com::ComInit::sta();
    let d = temp("shell");
    std::fs::write(d.join("a.txt"), "x").unwrap();
    let zip = d.join("z.zip");
    // The smallest valid zip: an empty end-of-central-directory record.
    std::fs::write(
        &zip,
        [0x50, 0x4b, 5, 6, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
    )
    .unwrap();
    for f in [
        d.display().to_string(),
        zip.display().to_string(),
        "::{20D04FE0-3AEA-1069-A2D8-08002B30309D}".to_string(),
    ] {
        let folder = rexplorer_core::folder::ShellFolder::parse(&f).unwrap();
        assert!(
            folder.columns_at(&[Own::Sha256.index(), LAST]).is_empty(),
            "{f}"
        );
        assert!(folder.all_columns().iter().all(|c| !is_own(c.index)), "{f}");
    }
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_value_shows_for_its_pidl_and_is_asked_once_for_a_row_near_the_screen() {
    let mut h = Hashes::idle(0, Arc::default(), Arc::default());
    assert_eq!(h.show("C:\\A.txt", b"p1", false), None);
    assert!(
        h.queue.0.lock().unwrap().is_empty(),
        "a row far from the screen asks nothing"
    );
    assert_eq!(h.show("C:\\A.txt", b"p1", true), None);
    assert_eq!(h.show("C:\\A.txt", b"p1", true), None);
    assert_eq!(
        h.queue.0.lock().unwrap().len(),
        1,
        "asked once until answered"
    );
    let v = Value::Digest([7; 32]);
    h.answered(Found {
        path: "C:\\A.txt".into(),
        pidl: b"p1".to_vec(),
        stamp: Some((1, 2)),
        value: v.clone(),
    });
    assert_eq!(h.show("C:\\A.txt", b"p1", true), Some(v.clone()));
    assert_eq!(h.fresh("C:\\A.txt", b"p1"), Some(v.clone()));
    assert_eq!(
        h.fresh("C:\\a.txt", b"p1"),
        None,
        "case-sensitive directories can hold both names"
    );
    // Reloaded with another PIDL (size or time changed, or not): the old value shows while it is checked.
    h.queue.0.lock().unwrap().clear();
    assert_eq!(h.show("C:\\A.txt", b"p2", true), Some(v.clone()));
    assert_eq!(h.fresh("C:\\A.txt", b"p2"), None);
    let asks = std::mem::take(&mut *h.queue.0.lock().unwrap());
    assert_eq!(
        asks[0].prev,
        Some(((1, 2), v)),
        "the check carries the size and time it was read at"
    );
    // Gone to another folder: nothing asked stays queued or asked.
    h.show("c:\\b.txt", b"q", true);
    let cancel = h.cancel.clone();
    h.cancel_all();
    assert!(
        cancel.load(Ordering::SeqCst) && h.queue.0.lock().unwrap().is_empty() && h.asked.is_empty()
    );
    assert!(
        !h.cancel.load(Ordering::SeqCst),
        "new work is not cancelled"
    );
}

#[test]
fn a_value_is_reused_while_size_and_time_hold_and_read_again_when_they_change() {
    let d = temp("stamp");
    let p = d.join("f.bin").to_string_lossy().to_lowercase();
    std::fs::write(&p, "abc").unwrap();
    let ask = |prev| Ask {
        path: p.clone(),
        pidl: Vec::new(),
        prev,
        cancel: Arc::default(),
    };
    let (first, read) = compute(&ask(None)).unwrap();
    assert!(read);
    assert_eq!(
        hex_of(&first.value),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    let was = first.stamp.unwrap();
    // Same size and time: the value known, no read (a wrong one here, to show it was not read).
    let wrong = Value::Digest([0; 32]);
    let (same, read) = compute(&ask(Some((was, wrong.clone())))).unwrap();
    assert_eq!((same.value, read), (wrong.clone(), false));
    // Another size: read again.
    std::fs::write(&p, "abcd").unwrap();
    let (changed, read) = compute(&ask(Some((was, wrong.clone())))).unwrap();
    assert!(read);
    assert_eq!(
        hex_of(&changed.value),
        "88d4266fd4e6338d13b845fcf289579d209c897823b9217da3e161936f031589"
    );
    // Same size, a later last write: read again.
    std::fs::write(&p, "abce").unwrap();
    let f = std::fs::OpenOptions::new().write(true).open(&p).unwrap();
    f.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(5))
        .unwrap();
    drop(f);
    let (later, read) =
        compute(&ask(Some((changed.stamp.unwrap(), changed.value.clone())))).unwrap();
    assert!(read && later.value != changed.value);
    // A cancelled read gives nothing; a file gone is unreadable.
    let stop = Ask {
        cancel: Arc::new(AtomicBool::new(true)),
        ..ask(None)
    };
    assert!(compute(&stop).is_none());
    std::fs::remove_dir_all(&d).unwrap();
    let (gone, _) = compute(&ask(None)).unwrap();
    assert_eq!(gone.value, Value::Unreadable(io::ErrorKind::NotFound));
}

#[test]
fn copy_text_is_the_digest_alone_or_one_line_per_file() {
    assert_eq!(copy_text(&[("a".into(), [0xab; 32])]), "ab".repeat(32));
    assert_eq!(
        copy_text(&[("a".into(), [1; 32]), ("b c".into(), [2; 32])]),
        format!("{}  a\r\n{}  b c\r\n", "01".repeat(32), "02".repeat(32))
    );
    assert_eq!(copy_text(&[]), "");
}

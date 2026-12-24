use super::*;

fn test_stamp(bytes: u64, modified: u64) -> Stamp {
    Stamp {
        bytes,
        modified,
        identity: Some((7, 9)),
    }
}

fn temp(tag: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("filebox-own-cols-{tag}-{}", std::process::id()));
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
    assert_eq!(Own::Color.index(), 0xF004);
    assert!(
        !is_own(0) && !is_own(999) && !is_own(0x10000) && is_own(0xF005),
        "a newer build's own column is still own"
    );
    assert_eq!(Own::of(0xF005), None);
    assert!(sortable(Own::Color.index()) && sortable(0));
    assert!(Own::ALL.iter().filter(|o| **o != Own::Color).all(|o| !sortable(o.index())));
    assert_eq!(
        offered("C:\\x").iter().map(|c| c.index).collect::<Vec<_>>(),
        [BASE, BASE + 1, BASE + 2, BASE + 4]
    );
    assert!(
        offered("::{20D04FE0-3AEA-1069-A2D8-08002B30309D}").is_empty()
            && offered("ftp://h/").is_empty()
    );
    assert_eq!(offered("\\\\server\\share").len(), 4);
}

#[test]
fn no_shell_folder_answers_an_own_columns_key() {
    // What an older build does with the key it reads in folders.txt: asks the folder, gets nothing, leaves it out.
    let _com = fm_core::com::ComInit::sta();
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
        let folder = fm_core::folder::ShellFolder::parse(&f).unwrap();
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
        h.queue.0.lock().unwrap().columns.is_empty(),
        "a row far from the screen asks nothing"
    );
    assert_eq!(h.show("C:\\A.txt", b"p1", true), None);
    assert_eq!(h.show("C:\\A.txt", b"p1", true), None);
    assert_eq!(
        h.queue.0.lock().unwrap().columns.len(),
        1,
        "asked once until answered"
    );
    let v = Value::Digest([7; 32]);
    h.answered(Found {
        path: "C:\\A.txt".into(),
        pidl: b"p1".to_vec(),
        stamp: Some(test_stamp(1, 2)),
        value: v.clone(),
        generation: h.cancel.clone(),
    });
    assert_eq!(h.show("C:\\A.txt", b"p1", true), Some(v.clone()));
    assert_eq!(h.fresh("C:\\A.txt", b"p1"), Some(v.clone()));
    assert_eq!(
        h.fresh("C:\\a.txt", b"p1"),
        None,
        "case-sensitive directories can hold both names"
    );
    // Reloaded with another PIDL (size or time changed, or not): pending until checked.
    h.queue.0.lock().unwrap().columns.clear();
    assert_eq!(h.show("C:\\A.txt", b"p2", true), None);
    assert_eq!(h.fresh("C:\\A.txt", b"p2"), None);
    let asks = std::mem::take(&mut h.queue.0.lock().unwrap().columns);
    assert_eq!(
        asks[0].prev,
        Some((test_stamp(1, 2), v)),
        "the check carries the size and time it was read at"
    );
    // Gone to another folder: nothing asked stays queued or asked.
    h.show("c:\\b.txt", b"q", true);
    let cancel = h.cancel.clone();
    h.cancel_all();
    assert!(
        cancel.load(Ordering::SeqCst)
            && h.queue.0.lock().unwrap().columns.is_empty()
            && h.asked.is_empty()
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

#[test]
fn column_admission_bounds_queued_and_in_flight_requests() {
    let mut h = Hashes::idle(1, Arc::default(), Arc::default());
    for i in 0..MAX_ASKED * 3 {
        h.show(&format!("C:\\file-{i}"), b"p", true);
    }
    assert_eq!(h.asked.len(), MAX_ASKED);
    assert_eq!(h.queue.0.lock().unwrap().columns.len(), MAX_ASKED);
    let ask = h.queue.0.lock().unwrap().columns.pop().unwrap();
    h.show("C:\\another", b"p", true);
    assert_eq!(
        h.asked.len(),
        MAX_ASKED,
        "worker owns popped reservation until reply"
    );
    let retired = ask.cancel.clone();
    h.cancel_all();
    h.show(&ask.path, b"new", true);
    h.answered(Found {
        path: ask.path.clone(),
        pidl: ask.pidl,
        stamp: None,
        value: Value::Digest([1; 32]),
        generation: retired,
    });
    assert!(
        h.asked.contains_key(&ask.path),
        "old generation must not remove new reservation"
    );
    assert!(h.known.is_empty());
    assert_eq!(h.asked.len(), 1);
    h.cancel_all();
    h.show("C:\\large", &vec![0; MAX_ASKED_BYTES + 1], true);
    assert!(
        h.asked.is_empty(),
        "byte guard independently limits admission"
    );
}

#[test]
fn copy_owner_cancels_old_result_and_cannot_be_confused_by_reused_window() {
    let mut s = CopyState::default();
    let old = s.begin(1, 111);
    assert_eq!(s.publish(&old, 1, vec![("old".into(), [1; 32])]), Some(1));
    let new = s.begin(2, 222);
    assert!(old.load(Ordering::SeqCst));
    assert!(s.take(1).is_none());
    assert!(s.publish(&old, 1, Vec::new()).is_none());
    assert!(!s.cancel(1));
    assert_eq!(s.publish(&new, 1, vec![("new".into(), [2; 32])]), Some(2));
    let result = s.take(2).unwrap();
    assert_eq!(result.sequence, 222);
    assert_eq!(result.digests[0].0, "new");
    assert!(s.take(2).is_none());
    let reused = s.begin(2, 333);
    assert!(s.publish(&new, 1, Vec::new()).is_none());
    assert!(s.cancel(2));
    assert!(reused.load(Ordering::SeqCst));
}

#[test]
fn copy_work_is_prioritized_and_batch_partial_result_names_the_file() {
    let mut h = Hashes::idle(0, Arc::default(), Arc::default());
    h.show("C:\\column", b"p", true);
    let ticket = Arc::new(AtomicBool::new(false));
    h.submit_copy(CopyJob {
        ticket: ticket.clone(),
        files: Vec::new(),
    });
    h.show("C:\\another", b"p", true);
    assert!(
        matches!(next(&h.queue, &h.stop), Some(Work::Copy(job)) if Arc::ptr_eq(&job.ticket, &ticket))
    );
    assert!(matches!(next(&h.queue, &h.stop), Some(Work::Column(_))));
    assert_eq!(
        batch_text(&[("one".into(), [1; 32])], 2),
        format!("{}  one\r\n", "01".repeat(32))
    );
}

#[test]
fn digest_of_a_changed_file_is_not_published() {
    let value = Value::Digest([8; 32]);
    assert_eq!(
        checked_value(
            value.clone(),
            Some(test_stamp(1, 1)),
            Some(test_stamp(1, 2))
        ),
        (Value::Unreadable(io::ErrorKind::InvalidData), None)
    );
    let replaced = Stamp {
        identity: Some((7, 10)),
        ..test_stamp(1, 1)
    };
    assert_eq!(
        checked_value(value.clone(), Some(test_stamp(1, 1)), Some(replaced)),
        (Value::Unreadable(io::ErrorKind::InvalidData), None)
    );
    assert_eq!(
        checked_value(value.clone(), Some(test_stamp(1, 1)), None),
        (Value::Unreadable(io::ErrorKind::InvalidData), None)
    );
    assert_eq!(
        checked_value(
            value.clone(),
            Some(test_stamp(1, 1)),
            Some(test_stamp(1, 1))
        ),
        (value, Some(test_stamp(1, 1)))
    );
}

#[test]
fn pausing_a_hidden_pane_retires_column_work_but_not_an_explicit_copy() {
    let mut h = Hashes::idle(0, Arc::default(), Arc::default());
    h.show("C:\\column", b"p", true);
    let ticket = Arc::new(AtomicBool::new(false));
    h.submit_copy(CopyJob {
        ticket: ticket.clone(),
        files: Vec::new(),
    });
    h.show("C:\\another", b"p", true);
    // What State::pause does to the worker when its pane hides.
    h.cancel_all();
    assert!(
        !ticket.load(Ordering::SeqCst),
        "the copy ticket is untouched"
    );
    assert!(
        matches!(next(&h.queue, &h.stop), Some(Work::Copy(job)) if Arc::ptr_eq(&job.ticket, &ticket)),
        "the explicit copy still runs"
    );
    h.stop.store(true, Ordering::SeqCst);
    assert!(next(&h.queue, &h.stop).is_none(), "no column work remains");
}

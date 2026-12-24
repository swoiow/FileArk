use super::*;

fn rec(frn: u64, parent: u64, name: &str) -> Vec<u8> {
    let n: Vec<u8> = name.encode_utf16().flat_map(|c| c.to_le_bytes()).collect();
    let len = (60 + n.len() + 7) & !7;
    let mut b = vec![0u8; len];
    b[0..4].copy_from_slice(&(len as u32).to_le_bytes());
    b[4..6].copy_from_slice(&2u16.to_le_bytes());
    b[8..16].copy_from_slice(&frn.to_le_bytes());
    b[16..24].copy_from_slice(&parent.to_le_bytes());
    b[56..58].copy_from_slice(&(n.len() as u16).to_le_bytes());
    b[58..60].copy_from_slice(&60u16.to_le_bytes());
    b[60..60 + n.len()].copy_from_slice(&n);
    b
}

#[test]
fn parse_records_reads_hand_built_buffer() {
    let mut buf = rec(0x0003_0000_0000_000A, 5, "Users");
    buf.extend(rec(11, 0x0001_0000_0000_000A, "user"));
    let mut m = HashMap::new();
    parse_records(&buf, &mut m, &mut 0, CACHE_BUDGET, &AtomicBool::new(false)).unwrap();
    assert_eq!(m.len(), 2);
    assert_eq!((m[&10].parent, m[&10].name.as_str()), (5, "Users"));
    assert_eq!((m[&11].parent, m[&11].name.as_str()), (10, "user"));
}

#[test]
fn path_of_resolves_chain() {
    let e = |parent, name: &str| Entry {
        parent,
        name: name.into(),
    };
    let entries = HashMap::from([
        (5, e(5, "")),
        (10, e(5, "Users")),
        (11, e(10, "user")),
        (20, e(21, "a")),
        (21, e(20, "b")),
    ]);
    let idx = VolumeIndex {
        drive: 'C',
        entries,
        bytes: 0,
        stamp: Stamp {
            journal: 0,
            next: 0,
        },
    };
    assert_eq!(idx.path_of(11), Some(PathBuf::from("C:\\Users\\user")));
    assert_eq!(idx.path_of(20), None);
}

#[test]
fn build_real_volume_when_elevated() {
    if !is_elevated() {
        eprintln!("skipped: not elevated");
        return;
    }
    let idx = match build('C') {
        Ok(index) => index,
        Err(e) if e.code() == E_OUTOFMEMORY || e.code() == ERROR_RETRY.to_hresult() => {
            // A live volume may exceed admission or change during the MFT snapshot.
            // These are explicit misses rather than a silently partial index.
            eprintln!("USN index unavailable under resource/snapshot policy: {e}");
            return;
        }
        Err(e) => panic!("USN build: {e}"),
    };
    assert!(idx.len() > 10_000);
    assert!(!idx.search(&Query::parse("notepad.exe"), 5, &AtomicBool::new(false)).is_empty());
}

#[test]
fn search_stops_when_cancelled() {
    let entries = HashMap::from([
        (
            5,
            Entry {
                parent: 5,
                name: String::new(),
            },
        ),
        (
            10,
            Entry {
                parent: 5,
                name: "a".into(),
            },
        ),
    ]);
    let idx = VolumeIndex {
        drive: 'C',
        entries,
        bytes: 0,
        stamp: Stamp {
            journal: 0,
            next: 0,
        },
    };
    let a = Query::parse("A");
    assert_eq!(
        idx.search(&a, 5, &AtomicBool::new(false)),
        vec![PathBuf::from("C:\\a")]
    );
    assert!(idx.search(&a, 5, &AtomicBool::new(true)).is_empty());
}

#[test]
fn search_takes_wildcards_and_operators() {
    let e = |name: &str| Entry {
        parent: 5,
        name: name.into(),
    };
    let entries =
        HashMap::from([(5, e("")), (10, e("a.txt")), (11, e("b.pdf")), (12, e("c.txt.bak"))]);
    let idx = VolumeIndex {
        drive: 'C',
        entries,
        bytes: 0,
        stamp: Stamp {
            journal: 0,
            next: 0,
        },
    };
    let found = |q: &str| {
        let mut v = idx.search(&Query::parse(q), 9, &AtomicBool::new(false));
        v.sort();
        v
    };
    assert_eq!(found("*.txt"), [PathBuf::from("C:\\a.txt")]);
    assert_eq!(
        found("*.txt OR *.pdf"),
        [PathBuf::from("C:\\a.txt"), PathBuf::from("C:\\b.pdf")]
    );
    assert_eq!(found("txt -bak"), [PathBuf::from("C:\\a.txt")]);
}

#[test]
fn budget_cancel_and_bad_record_are_explicit_misses() {
    let mut raw = rec(10, 5, "a");
    raw.extend(rec(11, 5, "b"));
    let mut map = HashMap::new();
    let mut bytes = 0;
    let cancel = AtomicBool::new(false);
    assert_eq!(
        parse_records(&raw, &mut map, &mut bytes, RECORD_OVERHEAD + 8, &cancel)
            .unwrap_err()
            .code(),
        E_OUTOFMEMORY
    );
    assert_eq!(map.len(), 1);
    cancel.store(true, Ordering::Relaxed);
    assert_eq!(
        parse_records(&raw, &mut map, &mut bytes, CACHE_BUDGET, &cancel)
            .unwrap_err()
            .code(),
        E_ABORT
    );
    cancel.store(false, Ordering::Relaxed);
    assert_eq!(
        parse_records(&raw[..59], &mut map, &mut bytes, CACHE_BUDGET, &cancel)
            .unwrap_err()
            .code(),
        E_FAIL
    );
}

fn fake_index(drive: char, bytes: usize, stamp: Stamp) -> VolumeIndex {
    VolumeIndex {
        drive,
        entries: HashMap::new(),
        bytes,
        stamp,
    }
}

#[test]
fn cache_never_evicts_pinned_bytes_and_never_reuses_changed_journal() {
    let a = Stamp {
        journal: 1,
        next: 1,
    };
    let b = Stamp {
        journal: 1,
        next: 2,
    };
    let cancel = AtomicBool::new(false);
    let cache = IndexCache::default();
    let held = cache
        .get_with('C', a, &cancel, |budget| Ok(fake_index('C', budget, a)))
        .unwrap();
    let same = cache.get_with('C', a, &cancel, |_| panic!("fresh snapshot rebuilt")).unwrap();
    assert!(Arc::ptr_eq(&held, &same));
    assert!(
        cache
            .get_with('C', b, &cancel, |_| panic!("stale pinned snapshot rebuilt"))
            .is_err()
    );
    assert!(cache.get_with('D', b, &cancel, |_| panic!("admitted over budget")).is_err());
    drop(held);
    drop(same);
    let fresh = cache
        .get_with('C', b, &cancel, |budget| Ok(fake_index('C', budget, b)))
        .unwrap();
    assert_eq!(fresh.stamp, b);
}

#[test]
fn failed_build_releases_admission_and_parallel_miss_does_not_wait() {
    let stamp = Stamp {
        journal: 1,
        next: 1,
    };
    let cancel = AtomicBool::new(false);
    let cache = IndexCache::default();
    assert!(
        cache
            .get_with('C', stamp, &cancel, |_| {
                assert!(cache.get_with('D', stamp, &cancel, |_| panic!("parallel build")).is_err());
                Err(E_ABORT.into())
            })
            .is_err()
    );
    assert!(
        cache
            .get_with('C', stamp, &cancel, |budget| Ok(fake_index(
                'C', budget, stamp
            )))
            .is_ok()
    );
}

#[test]
fn expired_snapshot_cannot_be_reused_even_with_same_journal() {
    let stamp = Stamp {
        journal: 1,
        next: 1,
    };
    let cancel = AtomicBool::new(false);
    let cache = IndexCache::default();
    cache
        .get_with('C', stamp, &cancel, |_| {
            Ok(fake_index('C', BUILD_OVERHEAD, stamp))
        })
        .unwrap();
    cache.0.lock().unwrap().ready.get_mut(&'C').unwrap().1 = Instant::now() - FRESH_FOR;
    let mut rebuilt = false;
    cache
        .get_with('C', stamp, &cancel, |_| {
            rebuilt = true;
            Ok(fake_index('C', BUILD_OVERHEAD, stamp))
        })
        .unwrap();
    assert!(rebuilt);
}

#[test]
fn idle_prune_releases_only_expired_unpinned_snapshots() {
    let stamp = Stamp {
        journal: 1,
        next: 1,
    };
    let cache = IndexCache::default();
    let pinned = Arc::new(fake_index('C', 1024, stamp));
    let then = Instant::now();
    let now = then + FRESH_FOR;
    {
        let mut state = cache.0.lock().unwrap();
        state.ready.insert('C', (pinned.clone(), then));
        state.ready.insert('D', (Arc::new(fake_index('D', 1024, stamp)), then));
        state.ready.insert('E', (Arc::new(fake_index('E', 1024, stamp)), now));
    }
    assert!(cache.prune_at(now));
    {
        let state = cache.0.lock().unwrap();
        assert!(state.ready.contains_key(&'C') && state.ready.contains_key(&'E'));
        assert!(!state.ready.contains_key(&'D'));
    }
    drop(pinned);
    assert!(!cache.prune_at(now + FRESH_FOR));
    assert!(cache.0.lock().unwrap().ready.is_empty());
    // An active builder needs a retry even with no retained entries.
    cache.0.lock().unwrap().building = true;
    assert!(cache.prune_expired());
}

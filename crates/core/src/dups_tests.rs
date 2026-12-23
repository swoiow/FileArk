use super::*;

/// Files in memory: path -> (contents, id).
struct Disk(HashMap<PathBuf, (Vec<u8>, u128)>);

impl Disk {
    fn new(files: &[(&str, &[u8], u128)]) -> Disk {
        Disk(files.iter().map(|(p, c, i)| (PathBuf::from(p), (c.to_vec(), *i))).collect())
    }

    fn files(&self) -> Vec<File> {
        let mut v: Vec<File> = self
            .0
            .iter()
            .map(|(p, (c, _))| File {
                path: p.clone(),
                size: c.len() as u64,
            })
            .collect();
        v.sort_by(|a, b| a.path.cmp(&b.path));
        v
    }
}

/// `find` over `disk` on `workers` threads; `gone` vanish before they are read, `stop_after` reads set the cancel.
/// Returns the sets as path lists and every (path, limit) read; checks that `found` got each set once.
fn run_on(
    disk: &Disk,
    gone: &[&str],
    stop_after: Option<usize>,
    workers: usize,
) -> (Vec<Vec<String>>, Vec<(String, u64)>) {
    let cancel = AtomicBool::new(false);
    let reads = std::sync::Mutex::new(Vec::new());
    let mut posted = Vec::new();
    let names = |s: &Set| s.paths.iter().map(|p| p.display().to_string()).collect::<Vec<String>>();
    let sets = find(
        disk.files(),
        &mut |p| disk.0.get(p).map(|f| (1, f.1)),
        &|p, limit| {
            let n = {
                let mut r = reads.lock().unwrap();
                r.push((p.display().to_string(), limit));
                r.len()
            };
            if stop_after == Some(n) {
                cancel.store(true, Ordering::Relaxed);
            }
            let c = disk.0.get(p).filter(|_| !gone.iter().any(|g| Path::new(g) == p))?;
            crate::update::sha256(&c.0[..c.0.len().min(limit as usize)])
        },
        &cancel,
        &mut |_, _| {},
        &mut |sets| posted.extend(sets.iter().map(names)),
        workers,
    );
    let sets: Vec<Vec<String>> = sets.iter().map(names).collect();
    posted.sort();
    let mut all = sets.clone();
    all.sort();
    assert_eq!(
        posted, all,
        "every set is posted once, as soon as it is confirmed"
    );
    (sets, reads.into_inner().unwrap())
}

/// `run_on` one thread, checked against four: the same sets whatever order the workers finish in.
fn run(
    disk: &Disk,
    gone: &[&str],
    stop_after: Option<usize>,
) -> (Vec<Vec<String>>, Vec<(String, u64)>) {
    let serial = run_on(disk, gone, stop_after, 1);
    if stop_after.is_none() {
        assert_eq!(
            run_on(disk, gone, None, 4).0,
            serial.0,
            "parallel and serial agree"
        );
    }
    serial
}

fn big(fill: u8, tail: u8) -> Vec<u8> {
    let mut v = vec![fill; FIRST as usize + 10];
    *v.last_mut().unwrap() = tail;
    v
}

#[test]
fn duplicates_are_grouped_by_contents_the_most_wasted_first() {
    let (a, b) = (big(1, 1), big(1, 2));
    let disk = Disk::new(&[
        (r"C:\t\x\one.txt", b"same", 1),
        (r"C:\t\one.txt", b"same", 2),
        (r"C:\t\two.txt", b"same", 3),
        // Same size, other contents.
        (r"C:\t\diff.txt", b"diff", 4),
        // Same first 64 KB, other tail: not duplicates; two copies of `a`: duplicates.
        (r"C:\t\big1", &a, 5),
        (r"C:\t\big2", &a, 6),
        (r"C:\t\big3", &b, 7),
        // Alone at their size; empty files.
        (r"C:\t\alone", b"12345", 8),
        (r"C:\t\e1", b"", 9),
        (r"C:\t\e2", b"", 10),
    ]);
    let (sets, reads) = run(&disk, &[], None);
    assert_eq!(
        sets,
        [
            vec![r"C:\t\big1", r"C:\t\big2"],
            vec![r"C:\t\one.txt", r"C:\t\two.txt", r"C:\t\x\one.txt"]
        ]
    );
    assert!(
        !reads.iter().any(|r| r.0.contains("alone") || r.0.contains(r"\e")),
        "files alone at their size and empty files are never read"
    );
    // The small files are read once, to their end; the big ones whole only after a match.
    let whole: Vec<&str> = reads
        .iter()
        .filter(|r| r.1 == u64::MAX && r.0.contains("big"))
        .map(|r| r.0.as_str())
        .collect();
    assert_eq!(whole.len(), 3, "{whole:?}");
    assert!(
        reads.iter().filter(|r| !r.0.contains("big")).all(|r| r.1 == u64::MAX),
        "{reads:?}"
    );
    assert_eq!(reads.iter().filter(|r| r.0.ends_with("one.txt")).count(), 2);
}

#[test]
fn hard_links_count_once_and_a_vanished_file_is_left_out() {
    let big = big(3, 3);
    let disk = Disk::new(&[
        // Two names of one file (same id), and one real copy; over the first block, so read whole.
        (r"C:\t\a", &big, 7),
        (r"C:\t\b", &big, 7),
        (r"C:\t\c", &big, 8),
        // A link pair with nothing else: no set at all.
        (r"C:\t\l1", b"other", 9),
        (r"C:\t\l2", b"other", 9),
        // Three copies, one of which disappears before it is read.
        (r"C:\t\g1", b"gone!!", 10),
        (r"C:\t\g2", b"gone!!", 11),
        (r"C:\t\g3", b"gone!!", 12),
    ]);
    let (sets, reads) = run(&disk, &[r"C:\t\g2"], None);
    assert_eq!(
        sets,
        [vec![r"C:\t\a", r"C:\t\c"], vec![r"C:\t\g1", r"C:\t\g3"]]
    );
    assert!(
        !reads.contains(&(r"C:\t\b".to_string(), u64::MAX)),
        "a hard link is never read whole: {reads:?}"
    );
}

#[test]
fn cancel_stops_reading_and_keeps_what_was_confirmed() {
    let disk = Disk::new(&[
        (r"C:\t\a1", b"aaaaaaa", 1),
        (r"C:\t\a2", b"aaaaaaa", 2),
        (r"C:\t\b1", b"bbbbbbbb", 3),
        (r"C:\t\b2", b"bbbbbbbb", 4),
    ]);
    let (all, _) = run(&disk, &[], None);
    assert_eq!(all.len(), 2);
    // Stopped at the first read: nothing more is read, no set is confirmed.
    let (none, reads) = run(&disk, &[], Some(1));
    assert!(none.is_empty());
    assert_eq!(reads.len(), 1);
    // Stopped after one size is done: its set stays.
    let (some, reads) = run(&disk, &[], Some(2));
    assert_eq!(some.len(), 1);
    assert_eq!(reads.len(), 2);
}

/// `find` over `disk` (sizes of three copies each) on four threads, stopped inside the read of `trigger` to its
/// end: that read sets the cancel once the other three workers have each taken the next file in order (sizes up,
/// then paths) and wait in their own read to the end; those reads then finish. So exactly the files up to three
/// past `trigger` are read to the end, whatever the scheduling. Returns the sets (sorted) and every read.
fn stopped_inside(disk: &Disk, trigger: &str) -> (Vec<Vec<String>>, Vec<(String, u64)>) {
    let limit = u64::MAX;
    use std::sync::{Condvar, Mutex};
    let (cancel, trigger) = (AtomicBool::new(false), Path::new(trigger));
    let key = |p: &Path| (disk.0[p].0.len(), p.to_path_buf());
    let (waiting, wake) = (Mutex::new(0), Condvar::new());
    // A guard against a hang if `find` changes, not a synchroniser: the gate opens on its own condition.
    let guard = std::time::Duration::from_secs(10);
    let reads = Mutex::new(Vec::new());
    let mut posted = Vec::new();
    let names = |s: &Set| s.paths.iter().map(|p| p.display().to_string()).collect::<Vec<String>>();
    let sets = find(
        disk.files(),
        &mut |p| disk.0.get(p).map(|f| (1, f.1)),
        &|p, l| {
            if l == limit && p == trigger {
                let n =
                    wake.wait_timeout_while(waiting.lock().unwrap(), guard, |n| *n < 3).unwrap().0;
                assert_eq!(*n, 3, "three workers wait past the trigger");
                cancel.store(true, Ordering::Relaxed);
                wake.notify_all();
            } else if l == limit && key(p) > key(trigger) {
                let mut n = waiting.lock().unwrap();
                *n += 1;
                wake.notify_all();
                let _ =
                    wake.wait_timeout_while(n, guard, |_| !cancel.load(Ordering::Relaxed)).unwrap();
            }
            let c = &disk.0[p].0;
            let d = crate::update::sha256(&c[..c.len().min(l as usize)]);
            reads.lock().unwrap().push((p.display().to_string(), l));
            d
        },
        &cancel,
        &mut |_, _| {},
        &mut |sets| posted.extend(sets.iter().map(names)),
        4,
    );
    let mut sets: Vec<Vec<String>> = sets.iter().map(names).collect();
    sets.sort();
    posted.sort();
    assert_eq!(posted, sets, "every set is posted once");
    (sets, reads.into_inner().unwrap())
}

#[test]
fn a_parallel_run_stopped_midway_shows_only_copies_read_to_their_end() {
    // Three copies each of sizes 1 to 8 (read once, to the end), then of the first block plus 1 to 8 (first block,
    // then whole: the stop falls in the whole pass).
    for (x, extra) in [("s", 0), ("b", FIRST as usize)] {
        let bodies: Vec<Vec<u8>> = (1..=8u8).map(|k| vec![k; extra + k as usize]).collect();
        let names: Vec<String> =
            (0..24).map(|i| format!(r"C:\t\{x}{}-{}", i / 3 + 1, i % 3)).collect();
        let disk = Disk::new(
            &names
                .iter()
                .enumerate()
                .map(|(i, p)| (p.as_str(), bodies[i / 3].as_slice(), i as u128))
                .collect::<Vec<_>>(),
        );
        // Stopped inside the second copy of size 3: what is read to the end is sizes 1 to 3 and two of the three
        // of size 4. Those two are a set (both read to their end, one digest); the third is in none.
        let (sets, reads) = stopped_inside(&disk, &format!(r"C:\t\{x}3-1"));
        let copies = |k: usize, n: usize| names[(k - 1) * 3..(k - 1) * 3 + n].to_vec();
        assert_eq!(
            sets,
            [copies(1, 3), copies(2, 3), copies(3, 3), copies(4, 2)],
            "{reads:?}"
        );
        let whole: Vec<&String> = reads.iter().filter(|r| r.1 == u64::MAX).map(|r| &r.0).collect();
        assert_eq!(whole.len(), 11, "{whole:?}");
        assert!(
            sets.iter().flatten().all(|p| whole.contains(&p)),
            "every copy shown was read to its end: {reads:?}"
        );
    }
}

#[test]
fn a_file_grown_past_the_first_block_since_the_walk_is_read_whole() {
    // Listed at 10 bytes; by the time they are read both have the same first block and other tails.
    let disk = Disk::new(&[(r"C:\t\g1", &big(4, 1), 1), (r"C:\t\g2", &big(4, 2), 2)]);
    let files = disk
        .0
        .keys()
        .map(|p| File {
            path: p.clone(),
            size: 10,
        })
        .collect();
    let hash = |p: &Path, limit: u64| {
        disk.0
            .get(p)
            .and_then(|c| crate::update::sha256(&c.0[..c.0.len().min(limit as usize)]))
    };
    let sets = find(
        files,
        &mut |_| None,
        &hash,
        &AtomicBool::new(false),
        &mut |_, _| {},
        &mut |_| {},
        2,
    );
    assert!(sets.is_empty(), "{sets:?}");
}

#[test]
fn a_walk_skips_links_cloud_less_and_protected_files_and_finds_hard_links_by_id() {
    use windows::Win32::Storage::FileSystem::SetFileAttributesW;
    let dir = std::env::temp_dir().join(format!("rexplorer-dups-walk-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    std::fs::write(dir.join("a.txt"), b"x").unwrap();
    std::fs::write(dir.join("sub").join("b.txt"), b"xy").unwrap();
    std::fs::write(dir.join("p.txt"), b"p").unwrap();
    unsafe {
        SetFileAttributesW(
            &windows::core::HSTRING::from(dir.join("p.txt").as_os_str()),
            FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM,
        )
    }
    .unwrap();
    std::fs::hard_link(dir.join("a.txt"), dir.join("link.txt")).unwrap();
    // Marked as a cloud file whose data is not on this PC: counted, never listed nor read.
    std::fs::write(dir.join("cloud.txt"), b"x").unwrap();
    let offline = |a| {
        unsafe {
            SetFileAttributesW(
                &windows::core::HSTRING::from(dir.join("cloud.txt").as_os_str()),
                a,
            )
        }
        .unwrap()
    };
    offline(windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_OFFLINE);
    // A junction back to the root: never walked (a loop otherwise). mklink /J needs no privilege.
    let junction = std::process::Command::new("cmd")
        .args(["/c", "mklink", "/J"])
        .arg(dir.join("loop"))
        .arg(&dir)
        .output()
        .is_ok_and(|o| o.status.success());
    let names = |hidden, protected| {
        let l = list(
            &dir,
            Scope {
                hidden,
                protected,
                ..Scope::default()
            },
            &AtomicBool::new(false),
            &mut |_| {},
        )
        .unwrap();
        let mut n: Vec<String> = l
            .files
            .iter()
            .map(|f| f.path.strip_prefix(&dir).unwrap().display().to_string())
            .collect();
        n.sort();
        n
    };
    let got = (names(false, false), names(true, true));
    let ids = (
        file_id(&dir.join("a.txt")),
        file_id(&dir.join("link.txt")),
        file_id(&dir.join("sub").join("b.txt")),
    );
    let stopped = list(&dir, Scope::default(), &AtomicBool::new(true), &mut |_| {})
        .unwrap()
        .files
        .len();
    let cloud = (
        list(&dir, Scope::default(), &AtomicBool::new(false), &mut |_| {})
            .unwrap()
            .cloud,
        hash::file(&dir.join("cloud.txt"), u64::MAX, &AtomicBool::new(false)).map_err(|e| e.kind()),
    );
    offline(windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_NORMAL);
    if junction {
        let _ = std::fs::remove_dir(dir.join("loop"));
    }
    unsafe {
        SetFileAttributesW(
            &windows::core::HSTRING::from(dir.join("p.txt").as_os_str()),
            windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_NORMAL,
        )
    }
    .unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    assert!(junction, "mklink /J failed");
    assert_eq!(got.0, ["a.txt", "link.txt", r"sub\b.txt"]);
    assert_eq!(got.1, ["a.txt", "link.txt", "p.txt", r"sub\b.txt"]);
    assert!(
        ids.0.is_some() && ids.0 == ids.1 && ids.0 != ids.2,
        "{ids:?}"
    );
    assert_eq!(stopped, 0);
    assert_eq!(cloud, (1, Err(std::io::ErrorKind::Unsupported)));
}

#[test]
fn same_size_groups_cross_digest_block_boundaries() {
    let make = |i| PathBuf::from(format!("{i:05}"));
    let files = (0..CHUNK * 3 + 1)
        .map(|i| File {
            path: make(i),
            size: FIRST + 1,
        })
        .collect();
    // Every prefix matches. The only whole-file match is between the first
    // and last paths, well beyond one digest block; all others are unique.
    let results = find(
        files,
        &mut |_| None,
        &|p, limit| {
            let i: usize = p.to_str().unwrap().parse().unwrap();
            let key = if limit == FIRST || i == CHUNK * 3 {
                0
            } else {
                i
            };
            let mut digest = [0; 32];
            digest[..size_of::<usize>()].copy_from_slice(&key.to_le_bytes());
            Some(digest)
        },
        &AtomicBool::new(false),
        &mut |_, _| {},
        &mut |_| {},
        4,
    );
    assert_eq!(
        results,
        [Set {
            size: FIRST + 1,
            paths: vec![make(0), make(CHUNK * 3)]
        }]
    );
}

#[test]
fn scan_budget_and_missing_root_are_distinct() {
    let dir = std::env::temp_dir().join(format!("rex-dups-budget-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a"), b"x").unwrap();
    std::fs::write(dir.join("b"), b"x").unwrap();
    let bounded = list_bounded(
        &dir,
        Scope::default(),
        &AtomicBool::new(false),
        &mut |_| {},
        path_cost(&dir.join("a")),
    )
    .unwrap();
    assert!(bounded.limited);
    assert_eq!(bounded.files.len(), 1);
    std::fs::remove_dir_all(&dir).unwrap();
    assert!(list(&dir, Scope::default(), &AtomicBool::new(false), &mut |_| {}).is_err());
}

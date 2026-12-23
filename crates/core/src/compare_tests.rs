use std::cell::Cell;
use std::path::PathBuf;

use super::*;

fn file(name: &str, size: u64, secs: u64) -> Entry {
    Entry {
        name: name.into(),
        dir: false,
        size,
        modified: secs * TICKS_PER_SECOND,
    }
}

fn dir(name: &str) -> Entry {
    Entry {
        name: name.into(),
        dir: true,
        size: 0,
        modified: 0,
    }
}

fn states(v: &[(String, Option<Entry>, Option<Entry>, State)]) -> Vec<(&str, State)> {
    v.iter().map(|(n, _, _, s)| (n.as_str(), *s)).collect()
}

/// A fresh scratch folder under %TEMP%, removed on drop.
struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Scratch {
        let p =
            std::env::temp_dir().join(format!("rexplorer-compare-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(p.join("a")).unwrap();
        std::fs::create_dir_all(p.join("b")).unwrap();
        Scratch(p)
    }
    fn put(&self, rel: &str, bytes: &[u8]) {
        let p = self.0.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, bytes).unwrap();
        // One fixed time for every file, so only what a test changes differs.
        let f = std::fs::File::options().write(true).open(&p).unwrap();
        f.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000))
            .unwrap();
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn matches_case_insensitive() {
    let r = Rules::default();
    let got = match_level(
        &[file("Read.ME", 1, 10), file("x", 1, 10), file("X", 1, 10)],
        &[file("read.me", 1, 10), file("x", 1, 10)],
        &r,
    );
    // One pair for the names that differ only in case; the two `x` of a case-sensitive first folder clash.
    assert_eq!(
        states(&got),
        vec![
            ("Read.ME", State::Same),
            ("X", State::Clash),
            ("x", State::Clash),
            ("x", State::Clash)
        ]
    );
    let (_, a, b, _) = &got[0];
    assert_eq!(
        (
            a.as_ref().unwrap().name.as_str(),
            b.as_ref().unwrap().name.as_str()
        ),
        ("Read.ME", "read.me")
    );
}

#[test]
fn two_second_tolerance() {
    let r = Rules::default();
    assert_eq!(
        file_state(&file("a", 5, 100), &file("a", 5, 102), &r, None),
        State::Same
    );
    assert_eq!(
        file_state(&file("a", 5, 100), &file("a", 5, 103), &r, None),
        State::NewerSecond
    );
    assert_eq!(
        file_state(&file("a", 5, 104), &file("a", 5, 100), &r, None),
        State::NewerFirst
    );
}

#[test]
fn newer_wins_over_size() {
    let r = Rules::default();
    assert_eq!(
        file_state(&file("a", 1, 200), &file("a", 9_999, 100), &r, None),
        State::NewerFirst
    );
    assert_eq!(
        file_state(&file("a", 9_999, 100), &file("a", 1, 200), &r, Some(false)),
        State::NewerSecond
    );
}

#[test]
fn same_time_other_size_is_different() {
    let r = Rules::default();
    assert_eq!(
        file_state(&file("a", 1, 100), &file("a", 2, 101), &r, None),
        State::Different
    );
    assert_eq!(
        file_state(&file("a", 2, 100), &file("a", 2, 100), &r, Some(false)),
        State::Different
    );
}

#[test]
fn file_vs_folder_is_clash() {
    let got = match_level(
        &[file("x", 1, 1), dir("only")],
        &[dir("X"), file("y", 1, 1)],
        &Rules::default(),
    );
    assert_eq!(
        states(&got),
        vec![("only", State::OnlyFirst), ("x", State::Clash), ("y", State::OnlySecond)]
    );
}

#[test]
fn folder_rolls_up_difference() {
    let s = Scratch::new("rollup");
    s.put("a\\same\\f.txt", b"1");
    s.put("b\\same\\f.txt", b"1");
    s.put("a\\diff\\deep\\g.txt", b"1");
    s.put("b\\diff\\deep\\g.txt", b"22");
    s.put("a\\top.txt", b"1");
    s.put("b\\top.txt", b"1");
    let out = compare(&s.0.join("a"), &s.0.join("b"), &Rules::default(), &|| false).unwrap();
    let got: Vec<(&str, State)> = out.pairs.iter().map(|p| (p.rel.as_str(), p.state)).collect();
    assert_eq!(
        got,
        vec![
            ("diff", State::Different),
            ("diff\\deep", State::Different),
            ("diff\\deep\\g.txt", State::Different),
            ("same", State::Same),
            ("same\\f.txt", State::Same),
            ("top.txt", State::Same),
        ]
    );
    assert_eq!(out.counts[State::Same as usize], 3);
    assert_eq!(out.counts[State::Different as usize], 3);
    // One level only: a folder pair is Same and nothing below it is listed.
    let one = compare(
        &s.0.join("a"),
        &s.0.join("b"),
        &Rules {
            subfolders: false,
            ..Rules::default()
        },
        &|| false,
    )
    .unwrap();
    assert_eq!(
        one.pairs.iter().map(|p| (p.rel.as_str(), p.state)).collect::<Vec<_>>(),
        vec![("diff", State::Same), ("same", State::Same), ("top.txt", State::Same)]
    );
}

#[test]
fn stop_ends_walk() {
    let s = Scratch::new("stop");
    for n in 0..5 {
        s.put(&format!("a\\{n}.txt"), b"1");
    }
    let asked = Cell::new(0);
    let stop = || {
        asked.set(asked.get() + 1);
        asked.get() > 2
    };
    assert!(compare(&s.0.join("a"), &s.0.join("b"), &Rules::default(), &stop).is_none());
    // The directory reader now asks before its own blocking work. A final
    // status check after interruption is permitted, but no more work follows.
    assert!((3..=4).contains(&asked.get()));
}

#[test]
fn content_hash_only_for_equal_sizes() {
    let s = Scratch::new("hash");
    s.put("a\\same.txt", b"abc");
    s.put("b\\same.txt", b"abc");
    s.put("a\\other.txt", b"abc");
    s.put("b\\other.txt", b"abd");
    s.put("a\\size.txt", b"abc");
    s.put("b\\size.txt", b"abcd");
    s.put("a\\only.txt", b"abc");
    let hashed = Cell::new(Vec::<String>::new());
    let hash = |p: &Path| {
        let mut v = hashed.take();
        v.push(p.file_name().unwrap().to_string_lossy().into_owned());
        hashed.set(v);
        let never = std::sync::atomic::AtomicBool::new(false);
        crate::hash::file(p, u64::MAX, &never)
    };
    let rules = Rules {
        by_content: true,
        ..Rules::default()
    };
    let out = compare_with(
        &s.0.join("a"),
        &s.0.join("b"),
        &rules,
        &|| false,
        &read_level,
        &hash,
    )
    .unwrap();
    let got: Vec<(&str, State)> = out.pairs.iter().map(|p| (p.rel.as_str(), p.state)).collect();
    assert_eq!(
        got,
        vec![
            ("only.txt", State::OnlyFirst),
            ("other.txt", State::Different),
            ("same.txt", State::Same),
            ("size.txt", State::Different)
        ]
    );
    let mut h = hashed.take();
    h.sort();
    assert_eq!(h, vec!["other.txt", "other.txt", "same.txt", "same.txt"]);
}

#[test]
fn unreadable_entry_listed_not_synced() {
    let s = Scratch::new("unread");
    s.put("a\\locked\\x.txt", b"1");
    s.put("b\\locked\\x.txt", b"1");
    s.put("a\\fine.txt", b"1");
    let read = |p: &Path| {
        if p.ends_with("locked") && p.starts_with(s.0.join("b")) {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied));
        }
        read_level(p)
    };
    let out = compare_with(
        &s.0.join("a"),
        &s.0.join("b"),
        &Rules::default(),
        &|| false,
        &read,
        &|_: &Path| unreachable!(),
    )
    .unwrap();
    assert_eq!(out.unread.len(), 1);
    assert_eq!(out.unread[0].0, "locked");
    // Nothing below the folder is listed (so nothing there can be planned), and the folder is not Same.
    let got: Vec<(&str, State)> = out.pairs.iter().map(|p| (p.rel.as_str(), p.state)).collect();
    assert_eq!(
        got,
        vec![("fine.txt", State::OnlyFirst), ("locked", State::Different)]
    );
    // A folder that cannot be read at all gives an outcome with only that.
    let gone = compare(
        &s.0.join("missing"),
        &s.0.join("b"),
        &Rules::default(),
        &|| false,
    )
    .unwrap();
    assert!(gone.pairs.is_empty());
    assert_eq!(gone.unread.len(), 1);
}

#[test]
fn content_hash_marks_different() {
    let s = Scratch::new("content");
    // Same size and the same time (Scratch::put), other bytes.
    s.put("a\\x.bin", b"abcd");
    s.put("b\\x.bin", b"abce");
    let by_size = compare(&s.0.join("a"), &s.0.join("b"), &Rules::default(), &|| false).unwrap();
    assert_eq!(
        by_size.pairs[0].state,
        State::Same,
        "size and time alone cannot tell"
    );
    let by_content = compare(
        &s.0.join("a"),
        &s.0.join("b"),
        &Rules {
            by_content: true,
            ..Rules::default()
        },
        &|| false,
    )
    .unwrap();
    assert_eq!(by_content.pairs[0].state, State::Different);
    assert_eq!(by_content.counts[State::Different as usize], 1);
}

fn pair(rel: &str, a: Option<Entry>, b: Option<Entry>, state: State) -> Pair {
    Pair {
        rel: rel.into(),
        first: a,
        second: b,
        state,
    }
}

fn steps(p: &Plan) -> Vec<String> {
    p.steps
        .iter()
        .map(|st| match st {
            Step::Copy { from, into } => format!("copy {from} > {into}"),
            Step::Replace { from, old, into } => format!("replace {old} with {from} > {into}"),
            Step::Move { from, into } => format!("move {from} > {into}"),
        })
        .collect()
}

#[test]
fn plan_only_first_copies_whole_folder() {
    let s = Scratch::new("planwhole");
    for n in 0..50 {
        s.put(&format!("a\\new\\deep\\{n}.txt"), b"1");
    }
    s.put("a\\top.txt", b"12");
    s.put("b\\mine.txt", b"1");
    let out = compare(&s.0.join("a"), &s.0.join("b"), &Rules::default(), &|| false).unwrap();
    let (a, b) = (s.0.join("a"), s.0.join("b"));
    let p = plan(&out, &a, &b, Direction::FirstToSecond);
    let (a, b) = (a.display(), b.display());
    // One step for the folder, whatever it holds; nothing for what is only in the second (it is never deleted).
    assert_eq!(
        steps(&p),
        [format!("copy {a}\\new > {b}"), format!("copy {a}\\top.txt > {b}")]
    );
    assert!(p.skipped.is_empty() && p.unread.is_empty());
    assert_eq!(p.bytes, 2);
    // The other way: only mine.txt goes, into the first.
    let back = plan(
        &out,
        &s.0.join("a"),
        &s.0.join("b"),
        Direction::SecondToFirst,
    );
    assert_eq!(steps(&back), [format!("copy {b}\\mine.txt > {a}")]);
}

#[test]
fn plan_both_ways() {
    let f = |n: &str, t: u64| Some(file(n, 5, t));
    let out = Outcome {
        pairs: vec![
            pair("a.txt", f("a.txt", 1), None, State::OnlyFirst),
            pair("b.txt", None, f("B.txt", 1), State::OnlySecond),
            pair("d", Some(dir("d")), Some(dir("D")), State::Different),
            pair(
                "d\\n1.txt",
                f("n1.txt", 9),
                f("n1.txt", 1),
                State::NewerFirst,
            ),
            pair(
                "d\\n2.txt",
                f("n2.txt", 1),
                f("N2.txt", 9),
                State::NewerSecond,
            ),
        ],
        ..Outcome::default()
    };
    let p = plan(
        &out,
        Path::new("C:\\one"),
        Path::new("C:\\two"),
        Direction::Both,
    );
    // Ordered by the folder written to.
    assert_eq!(
        steps(&p),
        [
            "copy C:\\two\\B.txt > C:\\one",
            "replace C:\\one\\d\\n2.txt with C:\\two\\d\\N2.txt > C:\\one\\d",
            "copy C:\\one\\a.txt > C:\\two",
            "replace C:\\two\\d\\n1.txt with C:\\one\\d\\n1.txt > C:\\two\\d",
        ]
    );
    assert!(
        p.skipped.is_empty(),
        "the folder only rolls up: {:?}",
        p.skipped
    );
    assert_eq!(p.bytes, 20);
    // One way: the newer file on the side written to is skipped, never overwritten by the older one.
    let one = plan(
        &out,
        Path::new("C:\\one"),
        Path::new("C:\\two"),
        Direction::FirstToSecond,
    );
    assert_eq!(
        steps(&one),
        [
            "copy C:\\one\\a.txt > C:\\two",
            "replace C:\\two\\d\\n1.txt with C:\\one\\d\\n1.txt > C:\\two\\d"
        ]
    );
    assert_eq!(one.skipped, [("d\\n2.txt".to_string(), State::NewerSecond)]);
}

#[test]
fn plan_skips_different_and_clash() {
    let out = Outcome {
        pairs: vec![
            pair(
                "diff.txt",
                Some(file("diff.txt", 1, 5)),
                Some(file("diff.txt", 2, 5)),
                State::Different,
            ),
            pair("x", Some(file("x", 1, 5)), Some(dir("x")), State::Clash),
            pair("y", Some(file("y", 1, 5)), None, State::Clash),
            pair("Y", Some(file("Y", 1, 5)), None, State::Clash),
            pair(
                "same.txt",
                Some(file("same.txt", 1, 5)),
                Some(file("same.txt", 1, 5)),
                State::Same,
            ),
        ],
        unread: vec![("locked".into(), "Access is denied.".into())],
        ..Outcome::default()
    };
    for d in [Direction::FirstToSecond, Direction::SecondToFirst, Direction::Both] {
        let p = plan(&out, Path::new("C:\\one"), Path::new("C:\\two"), d);
        assert!(p.steps.is_empty(), "{d:?}: {:?}", p.steps);
        let why: Vec<(&str, State)> = p.skipped.iter().map(|(r, s)| (r.as_str(), *s)).collect();
        assert_eq!(
            why,
            [
                ("diff.txt", State::Different),
                ("x", State::Clash),
                ("y", State::Clash),
                ("Y", State::Clash)
            ],
            "{d:?}"
        );
        assert_eq!(p.unread, out.unread);
    }
}

#[test]
fn match_level_hundred_thousand_is_fast() {
    let a: Vec<Entry> = (0..100_000).map(|i| file(&format!("File {i:06}.txt"), i, 1_000)).collect();
    let b: Vec<Entry> = (0..100_000)
        .map(|i| file(&format!("file {:06}.TXT", i + 500), i + 500, 1_000))
        .collect();
    let t = std::time::Instant::now();
    let got = match_level(&a, &b, &Rules::default());
    let took = t.elapsed();
    assert_eq!(got.len(), 100_500);
    assert_eq!(got.iter().filter(|g| g.3 == State::Same).count(), 99_500);
    // Linear, not quadratic (which would take minutes): about 50 ms on an idle machine, so the release budget
    // leaves room for a loaded one (a parallel test run); a debug build is several times slower.
    let budget = if cfg!(debug_assertions) { 5_000 } else { 1_000 };
    assert!(took.as_millis() < budget, "matched in {took:?}");
}

/// `str::to_lowercase` folds letters the file system keeps apart (KELVIN SIGN U+212A and "k"). Paired, a sync
/// would send `k.txt` to the Recycle Bin to "replace" it with a file that is not its namesake.
#[test]
fn two_names_the_file_system_keeps_apart_are_not_one_pair() {
    let s = Scratch::new("review-c1");
    s.put("a/k.txt", b"1");
    s.put("a/\u{212A}.txt", b"2");
    let on_disk = std::fs::read_dir(s.0.join("a")).unwrap().count();
    assert_eq!(on_disk, 2, "the file system holds both names in one folder");
    let got = match_level(
        &[file("\u{212A}.txt", 1, 100)],
        &[file("k.txt", 1, 10)],
        &Rules::default(),
    );
    assert_eq!(
        states(&got),
        vec![("k.txt", State::OnlySecond), ("\u{212A}.txt", State::OnlyFirst)]
    );
}

/// Review of the fixes, S3: every scalar value `fold` changes, against the disk (the volume %TEMP% is on) and
/// against `CompareStringOrdinal` with ignore case. A name `fold` joins with another must be the same file there.
#[test]
fn fold_joins_only_what_the_file_system_joins() {
    use windows::Win32::Globalization::CompareStringOrdinal;
    let s = Scratch::new("review2-fold");
    let dir = s.0.join("a");
    let (mut changed, mut apart_disk, mut apart_ordinal, mut beyond_bmp) =
        (0, Vec::new(), Vec::new(), 0);
    for c in (0x80..=0x10FFFFu32).filter_map(char::from_u32) {
        if (c as u32).is_multiple_of(0x20000) {
            eprintln!("at U+{:04X}, {changed} changed so far", c as u32);
        }
        let (name, lone) = (format!("{c}1"), c.to_string());
        let folded = fold(&name);
        assert_eq!(
            fold(&lone),
            folded[..folded.len() - 1],
            "the fold of U+{:04X} depends on what follows it",
            c as u32
        );
        if folded == name {
            continue;
        }
        changed += 1;
        beyond_bmp += (c as u32 > 0xFFFF) as usize;
        let (a, b): (Vec<u16>, Vec<u16>) = (
            name.encode_utf16().collect(),
            folded.encode_utf16().collect(),
        );
        if unsafe { CompareStringOrdinal(&a, &b, true) }.0 != 2 {
            apart_ordinal.push(format!("U+{:04X}", c as u32));
        }
        // Folders, which no scanner opens: the folded name must be that same one, so making it must be refused.
        std::fs::create_dir(dir.join(&name)).unwrap();
        match std::fs::create_dir(dir.join(&folded)) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            r => apart_disk.push(format!("U+{:04X} ({r:?})", c as u32)),
        }
        let _ = std::fs::remove_dir(dir.join(&name));
        let _ = std::fs::remove_dir(dir.join(&folded));
    }
    println!(
        "fold changes {changed} scalar values, {beyond_bmp} beyond the BMP; apart on disk {}: {:?}; apart by ordinal {}: {:?}",
        apart_disk.len(),
        &apart_disk[..apart_disk.len().min(40)],
        apart_ordinal.len(),
        &apart_ordinal[..apart_ordinal.len().min(40)]
    );
    assert!(apart_disk.is_empty() && apart_ordinal.is_empty());
}

#[test]
fn cancelled_first_content_hash_never_reads_the_second_or_produces_a_plan() {
    use std::cell::Cell;
    let stopped = Cell::new(false);
    let calls = Cell::new(0usize);
    let entry = Entry {
        name: "x.bin".into(),
        dir: false,
        size: 4,
        modified: 0,
    };
    let read = |_: &Path| Ok(vec![entry.clone()]);
    let hash = |_: &Path| {
        calls.set(calls.get() + 1);
        stopped.set(true);
        Err(crate::hash::HashError::from(io::Error::from(
            io::ErrorKind::Interrupted,
        )))
    };
    let rules = Rules {
        by_content: true,
        ..Rules::default()
    };
    assert!(
        compare_with(
            Path::new("a"),
            Path::new("b"),
            &rules,
            &|| stopped.get(),
            &read,
            &hash
        )
        .is_none()
    );
    assert_eq!(calls.get(), 1);
}

#[test]
fn cancellation_while_reading_first_directory_does_not_open_second() {
    use std::cell::Cell;
    let stopped = Cell::new(false);
    let calls = Cell::new(0usize);
    let read = |_: &Path| {
        calls.set(calls.get() + 1);
        stopped.set(true);
        Ok(Vec::new())
    };
    assert!(
        compare_with(
            Path::new("a"),
            Path::new("b"),
            &Rules::default(),
            &|| stopped.get(),
            &read,
            &|_| unreachable!()
        )
        .is_none()
    );
    assert_eq!(calls.get(), 1);
}

#[test]
fn plan_construction_honors_generation_cancellation() {
    let stopped = std::cell::Cell::new(0usize);
    let outcome = Outcome {
        pairs: (0..8)
            .map(|i| {
                let name = format!("{i}.txt");
                Pair {
                    rel: name.clone(),
                    first: Some(Entry {
                        name,
                        dir: false,
                        size: 1,
                        modified: 0,
                    }),
                    second: None,
                    state: State::OnlyFirst,
                }
            })
            .collect(),
        ..Outcome::default()
    };
    assert!(
        plan_cancellable(
            &outcome,
            Path::new("a"),
            Path::new("b"),
            Direction::Both,
            &|| {
                stopped.set(stopped.get() + 1);
                stopped.get() > 3
            }
        )
        .is_none()
    );
    assert_eq!(
        plan(&outcome, Path::new("a"), Path::new("b"), Direction::Both).steps.len(),
        8
    );
}

#[test]
fn comparison_budget_refuses_the_entire_result_not_a_partial_plan() {
    let s = Scratch::new("compare-budget");
    s.put("a\\first.txt", b"1");
    s.put("b\\second.txt", b"2");
    let a = s.0.join("a");
    let b = s.0.join("b");
    for budget in [Budget::new(1, usize::MAX), Budget::new(10, 1)] {
        assert_eq!(
            compare_budgeted(&a, &b, &Rules::default(), &|| false, &budget).err(),
            Some(CompareLimit),
            "no Outcome means no partial plan"
        );
    }
    let enough = compare_budgeted(
        &a,
        &b,
        &Rules::default(),
        &|| false,
        &Budget::new(2, 100_000),
    )
    .unwrap()
    .unwrap();
    assert_eq!(enough.pairs.len(), 2);
}

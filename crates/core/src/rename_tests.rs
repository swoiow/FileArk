use super::*;

fn items(names: &[&str]) -> Vec<Item> {
    names
        .iter()
        .map(|n| Item {
            path: format!("C:\\d\\{n}"),
            folder: !n.contains('.'),
            date: "2026-12-21".into(),
        })
        .collect()
}

fn taken(names: &[&str]) -> HashMap<String, HashSet<String>> {
    HashMap::from([(
        "c:\\d".to_string(),
        names.iter().map(|n| n.to_lowercase()).collect(),
    )])
}

fn news(p: &Preview) -> Vec<&str> {
    p.rows.iter().map(|r| r.new.as_str()).collect()
}

fn rules(pattern: &str) -> Rules {
    Rules {
        pattern: pattern.into(),
        ..Default::default()
    }
}

fn pairs(v: &[(&str, &str)]) -> Vec<(String, String)> {
    v.iter().map(|(p, n)| (format!("C:\\d\\{p}"), n.to_string())).collect()
}

#[test]
fn tokens_counter_and_padding() {
    let it = items(&["a.txt", "b.jpg", "sub", "c"]);
    let r = Rules {
        pattern: "{parent}-{n}-{name}".into(),
        start: 8,
        step: 2,
        digits: 3,
        ..Default::default()
    };
    let p = preview(&it, &r, &taken(&["a.txt", "b.jpg", "sub", "c"]));
    assert_eq!(
        news(&p),
        ["d-008-a.txt", "d-010-b.jpg", "d-012-sub", "d-014-c"]
    );
    assert!(p.ok());
    // Naming {ext} takes the extension in hand; a negative step counts down.
    let r = Rules {
        pattern: "{n}.{ext}.{date}".into(),
        start: 1,
        step: -1,
        digits: 2,
        ..Default::default()
    };
    assert_eq!(
        news(&preview(&items(&["a.txt", "b.jpg"]), &r, &HashMap::new())),
        ["01.txt.2026-12-21", "00.jpg.2026-12-21"]
    );
    // Only tokens; an unknown token kept as typed; a name that starts with its only dot has no extension.
    assert_eq!(
        news(&preview(
            &items(&[".gitignore", "x.tar.gz"]),
            &rules("{n}{name}{x}"),
            &HashMap::new()
        )),
        ["1.gitignore{x}", "2x.tar{x}.gz"]
    );
}

#[test]
fn unchanged_rows_are_not_renamed_and_ok_needs_a_change() {
    let p = preview(
        &items(&["a.txt", "b.txt"]),
        &Rules::default(),
        &taken(&["a.txt", "b.txt"]),
    );
    assert!(p.rows.iter().all(|r| !r.changed && r.problem.is_none()));
    assert!(!p.ok());
}

#[test]
fn find_replace_plain_and_regex_with_case() {
    let it = items(&["Été photo.JPG", "été Photo.jpg"]);
    let t = taken(&["Été photo.JPG", "été Photo.jpg"]);
    let mut r = Rules {
        find: "été".into(),
        replace: "summer".into(),
        ..Default::default()
    };
    // Plain text compares any script's letters without case; the kept extension is not searched.
    assert_eq!(
        news(&preview(&it, &r, &t)),
        ["summer photo.JPG", "summer Photo.jpg"]
    );
    r.match_case = true;
    assert_eq!(
        news(&preview(&it, &r, &t)),
        ["Été photo.JPG", "summer Photo.jpg"]
    );
    let r = Rules {
        find: r"(\w+) (\w+)".into(),
        replace: "${2}_$1".into(),
        regex: true,
        ..Default::default()
    };
    assert_eq!(
        news(&preview(&items(&["ab cd.txt"]), &r, &HashMap::new())),
        ["cd_ab.txt"]
    );
    let r = Rules {
        find: "AB".into(),
        replace: "x".into(),
        regex: true,
        ..Default::default()
    };
    assert_eq!(
        news(&preview(&items(&["ab.txt"]), &r, &HashMap::new())),
        ["x.txt"]
    );
    let r = Rules {
        case: Case::Title,
        ..rules("{name} again")
    };
    assert_eq!(
        news(&preview(&items(&["élan vital-x.txt"]), &r, &HashMap::new())),
        ["Élan Vital-X Again.txt"]
    );
    let r = Rules {
        case: Case::Upper,
        ..Default::default()
    };
    assert_eq!(
        news(&preview(&items(&["straße.txt"]), &r, &HashMap::new())),
        ["STRASSE.txt"]
    );
    let r = Rules {
        case: Case::Lower,
        ..Default::default()
    };
    assert_eq!(
        news(&preview(&items(&["ÀB.TXT"]), &r, &HashMap::new())),
        ["àb.TXT"]
    );
}

#[test]
fn a_bad_or_huge_regex_is_an_error_never_a_crash() {
    let it = items(&["a.txt"]);
    for find in ["(", "[z-a]", "(a{1000}){1000}", &"a".repeat(MAX_FIND + 1)] {
        let r = Rules {
            find: find.into(),
            regex: true,
            ..rules("{name}x")
        };
        let p = preview(&it, &r, &HashMap::new());
        assert!(p.bad_regex.is_some() && !p.ok(), "{find:.20}");
        assert_eq!(news(&p), ["ax.txt"]);
    }
    // A pattern that backtracks exponentially in other engines is linear here.
    let r = Rules {
        find: "(a+)+$".into(),
        replace: "x".into(),
        regex: true,
        ..Default::default()
    };
    let long = format!("{}!.txt", "a".repeat(250));
    let t = std::time::Instant::now();
    let _ = preview(&items(&[&long]), &r, &HashMap::new());
    assert!(t.elapsed().as_millis() < 500);
}

#[test]
fn every_problem_is_found() {
    let it = items(&["a.txt", "b.txt"]);
    let t = taken(&["a.txt", "b.txt", "kept.txt"]);
    let one = |pattern: &str| preview(&it[..1], &rules(pattern), &t).rows[0].problem;
    assert_eq!(
        preview(&items(&["sub"]), &rules(""), &HashMap::new()).rows[0].problem,
        Some(Problem::Empty)
    );
    for bad in ["a?b", "a\\b", "a/b", "a:b", "a\u{1}b", "a|b"] {
        assert_eq!(one(bad), Some(Problem::BadChar), "{bad}");
    }
    assert_eq!(one("{name}.{ext}."), Some(Problem::TrailingDotOrSpace));
    assert_eq!(one("x.{ext} "), Some(Problem::TrailingDotOrSpace));
    for d in ["CON", "nul", "com1", "LPT9", "aux.x"] {
        assert_eq!(one(d), Some(Problem::Device), "{d}");
    }
    assert_eq!(
        one(&"n".repeat(252)),
        Some(Problem::TooLong),
        "256 units with its extension"
    );
    assert_eq!(one(&"n".repeat(250)), None, "C:\\d\\ and 254 units: 259");
    assert_eq!(one("kept"), Some(Problem::Exists));
    // Same name for two, whatever the case.
    let p = preview(&items(&["a.txt", "B.txt"]), &rules("x"), &t);
    assert_eq!(
        p.rows.iter().map(|r| r.problem).collect::<Vec<_>>(),
        [Some(Problem::Duplicate); 2]
    );
    assert!(!p.ok());
    // A name another item keeps (b.txt is unchanged here) is taken.
    let p = preview(
        &it,
        &Rules {
            find: "a".into(),
            replace: "b".into(),
            ..Default::default()
        },
        &t,
    );
    assert_eq!(p.rows[0].problem, Some(Problem::Exists));
    // A path growing past MAX_PATH; one already past it may stay there.
    let deep = Item {
        path: format!("C:\\{}\\a.txt", "d".repeat(240)),
        ..Default::default()
    };
    assert_eq!(
        preview(
            std::slice::from_ref(&deep),
            &rules("{name}{name}"),
            &HashMap::new()
        )
        .rows[0]
            .problem,
        None
    );
    assert_eq!(
        preview(
            std::slice::from_ref(&deep),
            &rules(&"x".repeat(20)),
            &HashMap::new()
        )
        .rows[0]
            .problem,
        Some(Problem::TooLong)
    );
}

#[test]
fn whatever_the_preview_allows_rename_batch_takes() {
    // rename_batch renames nothing when a name fails its own checks: the preview must stop every such name first.
    let it = items(&["a.txt"]);
    for pattern in ["", "a?", "..", ".", "con", "a.", &"n".repeat(300), "x\\y", "\u{7f}"] {
        let p = preview(&it, &rules(pattern), &HashMap::new());
        let n = &p.rows[0].new;
        let fine = crate::item::is_file_name(n)
            && !crate::archive::is_device_name(n)
            && n.encode_utf16().count() <= 255;
        assert!(fine || !p.ok(), "{pattern:.10} -> {n:.10}");
    }
}

#[test]
fn a_swap_a_cycle_and_a_chain_go_through_temporary_names() {
    // Numbering 2.txt and 1.txt in that order swaps them: the preview allows it, as both names are left.
    let p = preview(
        &items(&["2.txt", "1.txt"]),
        &rules("{n}"),
        &taken(&["1.txt", "2.txt"]),
    );
    assert_eq!(news(&p), ["1.txt", "2.txt"]);
    assert!(p.ok());
    // A cycle of three: every item first to a free temporary name (rename-1 is taken on disk).
    let cycle = pairs(&[("a.txt", "b.txt"), ("b.txt", "c.txt"), ("c.txt", "a.txt")]);
    let (first, then) = steps(&cycle, |p| p.ends_with("rename-1.tmp"));
    assert_eq!(
        first.iter().map(|(_, n)| n.as_str()).collect::<Vec<_>>(),
        ["~rexplorer-rename-2.tmp", "~rexplorer-rename-3.tmp", "~rexplorer-rename-4.tmp"]
    );
    assert_eq!(then, cycle);
    let (first, then) = steps(&pairs(&[("a.txt", "B.TXT"), ("b.txt", "a.txt")]), |_| false);
    assert!(first.iter().all(|(_, n)| n.starts_with("~rexplorer-rename-")) && then.len() == 2);
    // A chain with a free end: the end goes straight there.
    let chain = pairs(&[("a.txt", "b.txt"), ("b.txt", "z.txt")]);
    let (first, then) = steps(&chain, |_| false);
    assert_eq!(first[1], chain[1]);
    assert_eq!(then, [chain[0].clone()]);
    // A change of case only is no clash with itself; nor a name no item holds.
    let plain = pairs(&[("a.txt", "A.txt"), ("b.txt", "q.txt")]);
    assert_eq!(steps(&plain, |_| false), (plain.clone(), vec![]));
    // Distinct entries in a case-sensitive directory: neither case-only
    // target can be treated as the source itself. Stage both names.
    let distinct = pairs(&[("A.txt", "a.txt"), ("a.txt", "A.txt")]);
    let (first, then) = steps(&distinct, |_| false);
    assert_eq!(then, distinct);
    assert_eq!(first.len(), 2);
    assert!(first.iter().all(|(_, n)| n.starts_with(TEMP_PREFIX)));
    assert_ne!(first[0].1, first[1].1);
}

fn ten_thousand_item_workload() -> std::time::Duration {
    let names: Vec<String> = (0..10_000).map(|i| format!("photo {i}.jpg")).collect();
    let it: Vec<Item> = names
        .iter()
        .map(|n| Item {
            path: format!("C:\\d\\{n}"),
            folder: false,
            date: "2026-12-21".into(),
        })
        .collect();
    let t = taken(&names.iter().map(String::as_str).collect::<Vec<_>>());
    let r = Rules {
        pattern: "{date} {n}".into(),
        digits: 5,
        find: "2026".into(),
        replace: "y".into(),
        case: Case::Title,
        ..Default::default()
    };
    let at = std::time::Instant::now();
    let p = preview(&it, &r, &t);
    let plan: Vec<(String, String)> =
        it.iter().zip(&p.rows).map(|(i, r)| (i.path.clone(), r.new.clone())).collect();
    let (first, then) = steps(&plan, |_| false);
    let elapsed = at.elapsed();
    assert!(p.ok(), "preview must complete: {elapsed:?}");
    assert_eq!(p.rows.len(), it.len());
    for (i, row) in p.rows.iter().enumerate() {
        assert!(row.changed && row.problem.is_none());
        // Find/Replace also applies to the counter: 02026 becomes 0y.
        let counter = format!("{:05}", i + 1).replace("2026", "y");
        assert_eq!(row.new, format!("Y-12-21 {counter}.jpg"));
    }
    assert_eq!(first, plan);
    assert!(then.is_empty(), "free destinations need no temporary names");
    elapsed
}

#[test]
fn ten_thousand_items_are_planned_correctly() {
    ten_thousand_item_workload();
}

/// Run separately in a release build on an idle machine. The 300 ms target
/// is a performance budget, not a correctness assertion for parallel debug tests.
#[test]
#[ignore = "performance check: run in release with --test-threads=1"]
fn ten_thousand_items_in_well_under_a_second() {
    let elapsed = ten_thousand_item_workload();
    println!("10,000 rename items: {elapsed:?}");
    assert!(
        elapsed < std::time::Duration::from_millis(300),
        "{elapsed:?}"
    );
}

/// A regular expression that matches the empty text puts the replacement between every two characters: one
/// 200-character name would become megabytes, kept per row, and a selection of thousands would take the memory.
#[test]
fn a_preview_row_is_bounded_whatever_is_typed() {
    let it = items(&[&format!("{}.txt", "a".repeat(200))]);
    // What a single-line edit box holds by default: 30,000 characters.
    let r = Rules {
        find: "x*".into(),
        replace: "y".repeat(30_000),
        regex: true,
        ..Default::default()
    };
    let p = preview(&it, &r, &HashMap::new());
    assert_eq!(p.rows[0].problem, Some(Problem::TooLong));
    assert!(
        p.rows[0].new.len() <= 64 * 1024,
        "one row's new name is {} bytes",
        p.rows[0].new.len()
    );
}

/// The size limit refuses no expression a rename is written with (letters ignore case by default, which doubles
/// each one).
#[test]
fn ordinary_expressions_are_inside_the_size_limit() {
    let it = items(&["IMG_2026-12-21 (1).jpg"]);
    let long =
        "The quick brown fox jumps over the lazy dog, twice over, in one long file name, 2026";
    for find in [
        r"^(\d{4})-(\d{2})-(\d{2})[ _-]+(.+?)(?:\s*\(\d+\))?$",
        r"^(?:IMG|DSC|PXL|VID)[_-]?(\d{4})-?(\d{2})-?(\d{2})[ _T-]*(\d{2})?[.:-]?(\d{2})?.{0,60}$",
        r"[\s_.-]{1,40}(?:copy|copia|kopie|final|draft|v\d{1,3})(?:\s*\(\d{1,4}\))?",
        r"[A-Za-z0-9]{1,64}@[A-Za-z0-9.-]{1,64}",
        long,
    ] {
        let r = Rules {
            find: find.into(),
            replace: "$1".into(),
            regex: true,
            ..Default::default()
        };
        assert_eq!(preview(&it, &r, &HashMap::new()).bad_regex, None, "{find}");
    }
}

/// The preview runs on the window's thread at every keystroke: an expression is either refused for its compiled
/// size or cheap enough per name.
#[test]
fn a_regex_inside_the_limits_keeps_the_preview_fast() {
    let names: Vec<String> = (0..200).map(|i| format!("{}{i}.txt", "a".repeat(200))).collect();
    let it = items(&names.iter().map(String::as_str).collect::<Vec<_>>());
    // The three that cost a second or more when 1 MiB was let through, then the same shape at every size: the
    // largest one still taken is the worst case.
    let sized: Vec<String> = (1..=18).map(|n| format!("(?:a?){{{}}}b", n * 50)).collect();
    for find in ["(?:a{0,40}){0,40}b", "(?:a?){900}b", "(?:(?:a|b|c|d|e|f|g|h){0,30}){0,30}z"]
        .into_iter()
        .chain(sized.iter().map(String::as_str))
    {
        let r = Rules {
            find: find.into(),
            replace: "y".into(),
            regex: true,
            ..Default::default()
        };
        let at = std::time::Instant::now();
        let p = preview(&it, &r, &HashMap::new());
        let took = at.elapsed();
        // About 70 ms for the largest one taken on an idle machine; a debug build is several times slower.
        let budget = if cfg!(debug_assertions) { 5_000 } else { 1_000 };
        assert!(
            p.bad_regex.is_some() || took.as_millis() < budget,
            "{find}: {took:?} for 200 names"
        );
    }
}

/// A row is cut to its bound, and the memory it keeps is cut with it: the preview holds every row until the next
/// keystroke. Pattern and Replace are within the dialog's 255 characters.
#[test]
fn a_cut_row_keeps_no_more_memory_than_its_bound() {
    let it = items(&[&format!("{}.txt", "a".repeat(100))]);
    for r in [
        Rules {
            pattern: "{name}".repeat(42),
            ..Default::default()
        },
        Rules {
            find: "(.*)".into(),
            replace: "$1".repeat(127),
            regex: true,
            ..Default::default()
        },
    ] {
        let p = preview(&it, &r, &HashMap::new());
        assert_eq!(p.rows[0].problem, Some(Problem::TooLong));
        assert!(
            p.rows[0].new.capacity() <= 2 * 1024,
            "a row of {} bytes keeps {} bytes",
            p.rows[0].new.len(),
            p.rows[0].new.capacity()
        );
    }
}

/// The budget is for input built to be slow: 100,000 ordinary names with a plain Find (ignoring case, the default)
/// and with an everyday expression come nowhere near it.
#[test]
fn a_hundred_thousand_ordinary_names_are_never_cut_short() {
    // A debug build is several times slower: the budget is the release build's.
    if cfg!(debug_assertions) {
        return;
    }
    let names: Vec<String> = (0..100_000).map(|i| format!("Holiday in the mountains with the whole family, summer 2026, camera roll, picture number {i:06}.jpg")).collect();
    let it = items(&names.iter().map(String::as_str).collect::<Vec<_>>());
    for r in [
        Rules {
            find: "holiday".into(),
            replace: "Trip".into(),
            ..Default::default()
        },
        Rules {
            find: r"^(.+?), summer (\d{4}), .*?(\d+)$".into(),
            replace: "$2 $1 $3".into(),
            regex: true,
            ..Default::default()
        },
    ] {
        let at = std::time::Instant::now();
        let p = preview(&it, &r, &HashMap::new());
        println!("{:?} for 100,000 names, find {:?}", at.elapsed(), r.find);
        assert!(!p.slow && p.ok(), "{:?} for {:?}", at.elapsed(), r.find);
    }
}

/// One keystroke for 10,000 selected names with the worst the dialog still accepts (Pattern and Replace 255
/// characters, Find 1,000, a regular expression 16 KiB compiled): the preview gives up at its budget, says so and
/// lets nothing be renamed. Without the budget the slowest of these took 59 s.
#[test]
fn a_keystroke_for_10000_names_is_bounded_and_a_preview_cut_short_renames_nothing() {
    let biggest = (1..=40)
        .rev()
        .map(|n| format!("(?:a?){{{}}}b", n * 50))
        .find(|f| {
            compile(&Rules {
                find: f.clone(),
                regex: true,
                ..Default::default()
            })
            .is_ok()
        })
        .unwrap();
    let ascii: Vec<String> =
        (0..10_000).map(|i| format!("{}{i:05}.txt", "a".repeat(245))).collect();
    let cjk: Vec<String> =
        (0..10_000).map(|i| format!("{}{i:05}.txt", "\u{4e2d}".repeat(245))).collect();
    let name4 = "{name}{name}{name}{name}".to_string();
    let cases: Vec<(&str, &Vec<String>, Rules)> = vec![
        (
            "regex, biggest taken, rows of 1,000 characters",
            &ascii,
            Rules {
                find: biggest.clone(),
                replace: "y".into(),
                regex: true,
                pattern: name4.clone(),
                ..Default::default()
            },
        ),
        (
            "plain, ignore case, Find 999 a + b, rows of 1,000 characters",
            &ascii,
            Rules {
                find: format!("{}b", "a".repeat(999)),
                replace: "y".into(),
                pattern: name4.clone(),
                ..Default::default()
            },
        ),
        (
            "regex (.*) with Replace of 127 $1, title case, CJK names",
            &cjk,
            Rules {
                find: "(.*)".into(),
                replace: "$1".repeat(127),
                regex: true,
                case: Case::Title,
                ..Default::default()
            },
        ),
    ];
    let (mut worst, mut cut_short) = (0, 0);
    for (what, names, r) in cases {
        let it = items(&names.iter().map(String::as_str).collect::<Vec<_>>());
        let at = std::time::Instant::now();
        let p = preview(&it, &r, &HashMap::new());
        let took = at.elapsed().as_millis();
        assert_eq!(p.rows.len(), it.len(), "{what}");
        assert!(!p.slow || !p.ok(), "{what}");
        cut_short += usize::from(p.slow);
        worst = worst.max(took);
        assert!(
            took < BUDGET.as_millis() + 1_500,
            "{what}: {took} ms for 10,000 names"
        );
    }
    // A debug build is slow enough to cut every case short; a release build cuts the contrived ones.
    assert!(
        cut_short >= 1,
        "the slowest keystroke took {worst} ms and none was cut short"
    );
}

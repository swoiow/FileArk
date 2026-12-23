use super::*;

fn file(name: &str, secs: u64) -> Option<Entry> {
    Some(Entry {
        name: name.into(),
        dir: false,
        size: 1,
        modified: secs * compare::TICKS_PER_SECOND,
    })
}

#[test]
fn marks_found_by_name_after_resort() {
    let pair = |rel: &str, a, b, state| compare::Pair {
        rel: rel.into(),
        first: a,
        second: b,
        state,
    };
    let outcome = Outcome {
        pairs: vec![
            pair("a.txt", file("a.txt", 1), None, State::OnlyFirst),
            pair(
                "B.txt",
                file("B.txt", 1),
                file("b.TXT", 9),
                State::NewerSecond,
            ),
            pair("c.txt", file("c.txt", 1), file("c.txt", 1), State::Same),
            pair("d.txt", None, file("d.txt", 1), State::OnlySecond),
            pair(
                "sub",
                Some(Entry {
                    name: "sub".into(),
                    dir: true,
                    size: 0,
                    modified: 0,
                }),
                None,
                State::OnlyFirst,
            ),
            // Below the compared level: never a row of either pane.
            pair("deep\\c.txt", file("c.txt", 1), None, State::OnlyFirst),
        ],
        ..Outcome::default()
    };
    let f = Found::new(
        outcome,
        std::path::Path::new("C:\\one"),
        std::path::Path::new("C:\\two"),
        &|| false,
    )
    .unwrap();
    let first = [
        ("a.txt", Some(Mark::OnlyHere)),
        ("B.txt", Some(Mark::OlderHere)),
        ("c.txt", Some(Mark::Same)),
        ("sub", Some(Mark::OnlyHere)),
        ("zzz", None),
    ];
    let second = [
        ("b.TXT", Some(Mark::NewerHere)),
        ("c.txt", Some(Mark::Same)),
        ("d.txt", Some(Mark::OnlyHere)),
        ("a.txt", None),
    ];
    // Whatever order the rows are in (a sort by size, a reverse sort, a reload), each finds its own mark by name.
    for order in [vec![0, 1, 2, 3, 4], vec![4, 3, 2, 1, 0], vec![2, 4, 0, 3, 1]] {
        for &i in &order {
            let (n, m) = first[i];
            assert_eq!(f.mark(Side::First, n), m, "first pane, {n}");
            assert_eq!(f.mark(Side::First, &n.to_uppercase()), m, "any case");
        }
        for &i in order.iter().filter(|&&i| i < second.len()) {
            let (n, m) = second[i];
            assert_eq!(f.mark(Side::Second, n), m, "second pane, {n}");
        }
    }
    assert_eq!(*f.same(Side::First), HashSet::from(["c.txt".to_string()]));
}

#[test]
fn folders_apart() {
    assert!(apart("C:\\a", "C:\\b") && apart("C:\\ab", "C:\\a"));
    assert!(
        !apart("C:\\a", "c:\\A\\") && !apart("C:\\a", "C:\\a\\b") && !apart("C:\\a\\b", "C:\\A")
    );
}

#[test]
fn a_plan_is_current_only_for_both_original_listings() {
    let roots = ["C:\\one".to_string(), "C:\\two".to_string()];
    let ids = [10, 20];
    let valid = [Some(("c:\\ONE".into(), 10)), Some(("C:\\two".into(), 20))];
    assert!(matching_listings(&valid, &roots, &ids));
    for invalid in [
        [Some((roots[0].clone(), 11)), Some((roots[1].clone(), 20))],
        [Some((roots[0].clone(), 10)), Some(("C:\\elsewhere".into(), 20))],
        [Some((roots[0].clone(), 10)), None],
    ] {
        assert!(!matching_listings(&invalid, &roots, &ids));
    }
}

#[test]
fn cancelled_presentation_cannot_create_sync_plans() {
    assert!(
        Found::new(
            Outcome::default(),
            std::path::Path::new("C:\\one"),
            std::path::Path::new("C:\\two"),
            &|| true,
        )
        .is_none()
    );
}

#[test]
fn sync_approval_rejects_new_generation_and_distinct_compare_owner() {
    let owner = Arc::new(AtomicU64::new(12));
    let approval = PlanToken {
        owner: owner.clone(),
        generation: 12,
    };
    assert!(approval.matches(&owner));
    assert!(!approval.matches(&Arc::new(AtomicU64::new(12))));
    owner.store(13, Ordering::SeqCst);
    assert!(!approval.matches(&owner));
}

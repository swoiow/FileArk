use windows::Win32::Foundation::E_FAIL;
use windows::Win32::UI::Shell::{COPYENGINE_S_MERGE, COPYENGINE_S_USER_IGNORED};

use super::*;

fn s(p: &str) -> String {
    p.to_string()
}

#[test]
fn plan_keeps_each_file_with_its_real_copy_and_never_a_skipped_one() {
    let dirs = ["c:\\s\\sub", "c:\\s\\skipped", "c:\\s\\merged"];
    let reported = vec![
        (s("c:\\s\\a.txt"), Some(s("c:\\d\\a.txt")), S_OK),
        // Keep both, or a copy into its own folder: the name the copy really got.
        (s("c:\\s\\b.txt"), Some(s("c:\\d\\b (2).txt")), S_OK),
        (
            s("c:\\s\\c.txt"),
            Some(s("c:\\d\\c (2).txt")),
            COPYENGINE_S_KEEP_BOTH,
        ),
        // Skip in the conflict dialog: the engine may name the existing file, which is no copy.
        (
            s("c:\\s\\d.txt"),
            Some(s("c:\\d\\d.txt")),
            COPYENGINE_S_USER_IGNORED,
        ),
        (s("c:\\s\\e.txt"), None, E_FAIL),
        // A copied folder: its files come one by one, the folder itself is no entry.
        (s("c:\\s\\sub"), Some(s("c:\\d\\sub - Copy")), S_OK),
        (
            s("c:\\s\\sub\\f.txt"),
            Some(s("c:\\d\\sub - Copy\\f.txt")),
            S_OK,
        ),
        // A folder merged into one of the same name: its files come one by one too.
        (
            s("c:\\s\\merged"),
            Some(s("c:\\d\\merged")),
            COPYENGINE_S_MERGE,
        ),
        // A skipped folder: none of its files ran.
        (s("c:\\s\\skipped"), None, COPYENGINE_S_USER_IGNORED),
        // A retried item: the last report counts.
        (s("c:\\s\\g.txt"), None, E_FAIL),
        (s("C:\\s\\G.txt"), Some(s("c:\\d\\g.txt")), S_OK),
    ];
    let got = plan(&reported, |p| dirs.contains(&p));
    let want = [
        ("c:\\s\\a.txt", Some("c:\\d\\a.txt")),
        ("c:\\s\\b.txt", Some("c:\\d\\b (2).txt")),
        ("c:\\s\\c.txt", Some("c:\\d\\c (2).txt")),
        ("c:\\s\\d.txt", None),
        ("c:\\s\\e.txt", None),
        ("c:\\s\\sub\\f.txt", Some("c:\\d\\sub - Copy\\f.txt")),
        ("c:\\s\\skipped", None),
        ("C:\\s\\G.txt", Some("c:\\d\\g.txt")),
    ];
    assert_eq!(
        got,
        want.map(|(f, t)| Pair {
            from: s(f),
            to: t.map(s)
        })
    );
}

#[test]
fn run_names_what_differs_what_could_not_be_read_and_what_was_not_copied() {
    let dir = std::env::temp_dir().join(format!("rexplorer-verify-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let f = |n: &str| dir.join(n).to_string_lossy().into_owned();
    for (n, t) in [("a", "same"), ("a2", "same"), ("b", "one"), ("b2", "two")] {
        std::fs::write(f(n), t).unwrap();
    }
    let pairs = [
        Pair {
            from: f("a"),
            to: Some(f("a2")),
        },
        Pair {
            from: f("b"),
            to: Some(f("b2")),
        },
        Pair {
            from: f("a"),
            to: Some(f("missing")),
        },
        Pair {
            from: f("skipped"),
            to: None,
        },
    ];
    let mut seen = Vec::new();
    let got = run(&pairs, &AtomicBool::new(false), |d, t| seen.push((d, t))).unwrap();
    let stopped = run(&pairs, &AtomicBool::new(true), |_, _| {});
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!(
        (got.verified, got.differ, got.unverified),
        (1, vec![f("b2")], vec![f("skipped")])
    );
    assert_eq!(
        got.unreadable.iter().map(|u| u.0.clone()).collect::<Vec<_>>(),
        [f("missing")]
    );
    assert_eq!(
        seen,
        [(1, 4), (2, 4), (3, 4)],
        "a pair with no copy reads nothing"
    );
    assert_eq!(stopped, None, "a cancel reports nothing as verified");
}

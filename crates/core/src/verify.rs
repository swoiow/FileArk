//! "Verify copies": after a copy rexplorer ran itself (`undo::copy_into`), each file's copy is read back and compared
//! with its source by SHA-256 (`hash`). Only what the copy engine reported as copied is compared; a file it skipped,
//! or a folder it made no copy of, is "not verified", never verified. A move is never verified (its source is gone).
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use windows::Win32::Foundation::S_OK;
use windows::Win32::UI::Shell::{
    COPYENGINE_S_COLLISIONRESOLVED,
    COPYENGINE_S_KEEP_BOTH,
    COPYENGINE_S_YES,
};
use windows::core::HRESULT;

use crate::hash;
use crate::undo::Copied;

/// One file to compare: its source and the copy the engine made of it, or None when it made none.
#[derive(Clone, Debug, PartialEq)]
pub struct Pair {
    pub from: String,
    pub to: Option<String>,
}

/// What `run` found.
#[derive(Debug, Default, PartialEq)]
pub struct Summary {
    /// Files whose copy holds the same bytes.
    pub verified: usize,
    /// Copies (their paths) whose bytes differ from their source's.
    pub differ: Vec<String>,
    /// Copies (their paths) where the source or the copy could not be read, and why.
    pub unreadable: Vec<(String, String)>,
    /// Sources the engine made no copy of (skipped, failed, cancelled).
    pub unverified: Vec<String>,
}

/// The engine's results that mean the copy was made, under the name it reports (Keep both, a resolved collision,
/// Replace). A skip (`COPYENGINE_S_USER_IGNORED`) and the other success codes are no copy.
pub(crate) fn made(hr: HRESULT) -> bool {
    [S_OK, COPYENGINE_S_KEEP_BOTH, COPYENGINE_S_COLLISIONRESOLVED, COPYENGINE_S_YES].contains(&hr)
}

/// What to compare, from what the copy engine reported (`undo::copy_into`): (source, its copy, the engine's result).
/// Files only: a copied folder's files are reported one by one. A folder the engine made no copy of is one "not
/// verified" entry, as its files never ran. Each source once; the last report wins (a retried item).
pub fn plan(reported: &[Copied], is_dir: impl Fn(&str) -> bool) -> Vec<Pair> {
    let mut out: Vec<Pair> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for (from, to, hr) in reported.iter().rev() {
        let to = to.clone().filter(|_| made(*hr) || hr.is_ok() && is_dir(from));
        if to.is_some() && is_dir(from) {
            continue;
        }
        if !seen.insert(from.to_ascii_lowercase()) {
            continue;
        }
        out.push(Pair {
            from: from.clone(),
            to,
        });
    }
    out.reverse();
    out
}

/// Compares every pair, reading both files; `progress(done, total)` after each. None when `cancel` was set.
pub fn run(
    pairs: &[Pair],
    cancel: &AtomicBool,
    mut progress: impl FnMut(usize, usize),
) -> Option<Summary> {
    let mut s = Summary::default();
    for (n, p) in pairs.iter().enumerate() {
        let Some(to) = &p.to else {
            s.unverified.push(p.from.clone());
            continue;
        };
        let digest = |f: &str| hash::file(Path::new(f), u64::MAX, cancel);
        match digest(&p.from).and_then(|a| Ok((a, digest(to)?))) {
            Ok((a, b)) if a == b => s.verified += 1,
            Ok(_) => s.differ.push(to.clone()),
            Err(e) if e.kind() == io::ErrorKind::Interrupted || cancel.load(Ordering::Relaxed) => {
                return None;
            }
            Err(e) => s.unreadable.push((to.clone(), e.to_string())),
        }
        progress(n + 1, pairs.len());
    }
    (!cancel.load(Ordering::Relaxed)).then_some(s)
}

#[cfg(test)]
mod tests {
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
}

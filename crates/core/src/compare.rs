//! Folder compare for the dual pane: two folders read with `std::fs::read_dir` (no shell, no window), matched by
//! name, and each pair given a state by size and last-write time (and by content when asked).
use std::collections::HashMap;
use std::io;
use std::os::windows::fs::MetadataExt;
use std::path::Path;

pub use crate::undo::Step;

/// One directory entry as read for a compare.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    /// The name as on disk.
    pub name: String,
    pub dir: bool,
    pub size: u64,
    /// Last write, 100-ns ticks since 1601 (FILETIME), as `read_dir` metadata gives it on Windows.
    pub modified: u64,
}

/// A pair's state. The order is the index into `Outcome::counts`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    OnlyFirst,
    OnlySecond,
    NewerFirst,
    NewerSecond,
    /// Same time (within the tolerance) but different size, or different content when hashed; or a folder whose
    /// contents differ (rolled up), or could not be read.
    Different,
    Same,
    /// A file in one pane and a folder of the same name in the other, or two names on one side that differ only in
    /// case: never synced.
    Clash,
}

#[derive(Clone, Copy, Debug)]
pub struct Rules {
    /// Names match without regard to case (NTFS's default). Always true in v1.
    pub ignore_case: bool,
    /// Times this close count as equal: 2 s, for FAT and exFAT's two-second times and copies between file systems.
    pub tolerance_ticks: u64,
    /// Equal size and time are checked further by content (SHA-256).
    pub by_content: bool,
    pub subfolders: bool,
}

impl Default for Rules {
    fn default() -> Rules {
        Rules {
            ignore_case: true,
            tolerance_ticks: 2 * TICKS_PER_SECOND,
            by_content: false,
            subfolders: true,
        }
    }
}

pub const TICKS_PER_SECOND: u64 = 10_000_000;

#[derive(Clone, Debug, PartialEq)]
pub struct Pair {
    /// Path below the compared folders, `\`-separated; "" is the folder itself.
    pub rel: String,
    pub first: Option<Entry>,
    pub second: Option<Entry>,
    pub state: State,
}

#[derive(Debug, Default)]
pub struct Outcome {
    /// Every pair, folders included, sorted by `rel` (case-folded).
    pub pairs: Vec<Pair>,
    /// Per state (`State as usize`), for the status bar.
    pub counts: [usize; 7],
    /// Entries that could not be read (access denied, a path gone mid-walk), with the error: shown, never synced.
    pub unread: Vec<(String, String)>,
}

/// A name folded the way the file system folds it (upper case, no linguistic rules), so that two names pair only
/// where Windows would call them one file: `str::to_lowercase` also joins KELVIN SIGN with "k", which it keeps apart.
fn fold(name: &str) -> String {
    use windows::Win32::Globalization::{LCMAP_UPPERCASE, LCMapStringEx, LOCALE_NAME_INVARIANT};
    let wide: Vec<u16> = name.encode_utf16().collect();
    let mut out = vec![0u16; wide.len()];
    // Upper-casing without linguistic rules keeps the length; on a failure the name stands as it is (never over-folded).
    let n = unsafe {
        LCMapStringEx(
            LOCALE_NAME_INVARIANT,
            LCMAP_UPPERCASE,
            &wide,
            Some(&mut out),
            None,
            None,
            Default::default(),
        )
    };
    if n as usize != wide.len() || n <= 0 {
        return name.to_string();
    }
    // The file system folds unit by unit and has no rule for half a pair: letters beyond the BMP (Deseret) stay apart.
    for (o, w) in out.iter_mut().zip(&wide) {
        if (0xD800..=0xDFFF).contains(w) {
            *o = *w;
        }
    }
    String::from_utf16_lossy(&out)
}

/// Matches two listings of one folder level. Matching is by name, folded as the file system folds it (`fold`); then
/// size and modified time decide. Two folders are `Same` here: `compare` decides on their contents. Sorted by
/// lower-cased name.
pub fn match_level(
    first: &[Entry],
    second: &[Entry],
    rules: &Rules,
) -> Vec<(String, Option<Entry>, Option<Entry>, State)> {
    let key = |e: &Entry| {
        if rules.ignore_case {
            fold(&e.name)
        } else {
            e.name.clone()
        }
    };
    let mut by: HashMap<String, (Vec<&Entry>, Vec<&Entry>)> =
        HashMap::with_capacity(first.len().max(second.len()));
    for e in first {
        by.entry(key(e)).or_default().0.push(e);
    }
    for e in second {
        by.entry(key(e)).or_default().1.push(e);
    }
    let mut out = Vec::with_capacity(by.len());
    for (a, b) in by.into_values() {
        // Two names on one side that only differ in case (a case-sensitive folder): none of them is matched.
        if a.len() > 1 || b.len() > 1 {
            out.extend(a.iter().map(|e| {
                (
                    e.name.to_lowercase(),
                    e.name.clone(),
                    Some((*e).clone()),
                    None,
                    State::Clash,
                )
            }));
            out.extend(b.iter().map(|e| {
                (
                    e.name.to_lowercase(),
                    e.name.clone(),
                    None,
                    Some((*e).clone()),
                    State::Clash,
                )
            }));
            continue;
        }
        let (a, b) = (a.first().copied(), b.first().copied());
        let state = match (a, b) {
            (Some(_), None) => State::OnlyFirst,
            (None, Some(_)) => State::OnlySecond,
            (Some(x), Some(y)) if x.dir != y.dir => State::Clash,
            (Some(x), Some(_)) if x.dir => State::Same,
            (Some(x), Some(y)) => file_state(x, y, rules, None),
            (None, None) => continue,
        };
        let name = a.or(b).map(|e| e.name.clone()).unwrap_or_default();
        out.push((name.to_lowercase(), name, a.cloned(), b.cloned(), state));
    }
    out.sort_by(|x, y| x.0.cmp(&y.0).then_with(|| x.1.cmp(&y.1)));
    out.into_iter().map(|(_, n, a, b, s)| (n, a, b, s)).collect()
}

/// The state of one file pair, given an optional content verdict: times further apart than the tolerance make the
/// later one newer whatever the sizes; else different sizes, or different content, make them `Different`.
pub fn file_state(a: &Entry, b: &Entry, rules: &Rules, same_content: Option<bool>) -> State {
    if a.modified.abs_diff(b.modified) > rules.tolerance_ticks {
        return if a.modified > b.modified {
            State::NewerFirst
        } else {
            State::NewerSecond
        };
    }
    if a.size != b.size || same_content == Some(false) {
        return State::Different;
    }
    State::Same
}

/// Walks both folders (`std::fs::read_dir`, no shell), level by level when `rules.subfolders`; a folder is `Different`
/// when any pair below it is not `Same`. Checks `stop` between entries and gives None when it says so. Hashing (when
/// `by_content`) only runs for pairs of equal size and time. Reparse points (links, junctions) are not followed.
/// shortcut: a file being hashed is not stopped midway (`stop` is asked between files); pass the caller's AtomicBool
/// to `hash::file` if huge files make a stop slow.
pub fn compare(
    first: &Path,
    second: &Path,
    rules: &Rules,
    stop: &dyn Fn() -> bool,
) -> Option<Outcome> {
    let never = std::sync::atomic::AtomicBool::new(false);
    compare_with(first, second, rules, stop, &read_level, &|p| {
        crate::hash::file(p, u64::MAX, &never)
    })
}

/// `compare` with the directory reader and the hasher given, so tests can count hashes and fail a read.
fn compare_with(
    first: &Path,
    second: &Path,
    rules: &Rules,
    stop: &dyn Fn() -> bool,
    read: &dyn Fn(&Path) -> io::Result<Vec<Entry>>,
    hash: &dyn Fn(&Path) -> io::Result<crate::hash::Digest>,
) -> Option<Outcome> {
    let mut out = Outcome::default();
    let io = Io {
        rules,
        stop,
        read,
        hash,
    };
    io.level(first, second, "", &mut out)?;
    out.pairs.sort_by_cached_key(|p| p.rel.to_lowercase());
    for p in &out.pairs {
        out.counts[p.state as usize] += 1;
    }
    Some(out)
}

struct Io<'a> {
    rules: &'a Rules,
    stop: &'a dyn Fn() -> bool,
    read: &'a dyn Fn(&Path) -> io::Result<Vec<Entry>>,
    hash: &'a dyn Fn(&Path) -> io::Result<crate::hash::Digest>,
}

impl Io<'_> {
    /// Adds the pairs of one level (and below) to `out`; whether all of them are `Same`. None when stopped.
    fn level(&self, first: &Path, second: &Path, rel: &str, out: &mut Outcome) -> Option<bool> {
        let read = |dir: &Path, out: &mut Outcome| match (self.read)(dir) {
            Ok(v) => Some(v),
            Err(e) => {
                out.unread.push((rel.to_string(), e.to_string()));
                None
            }
        };
        let (Some(a), Some(b)) = (read(first, out), read(second, out)) else {
            return Some(false);
        };
        let mut same = true;
        for (name, x, y, mut state) in match_level(&a, &b, self.rules) {
            if (self.stop)() {
                return None;
            }
            let path = if rel.is_empty() {
                name.clone()
            } else {
                format!("{rel}\\{name}")
            };
            match (&x, &y) {
                (Some(x), Some(_)) if x.dir && state == State::Same && self.rules.subfolders => {
                    if !self.level(&first.join(&name), &second.join(&name), &path, out)? {
                        state = State::Different;
                    }
                }
                (Some(x), Some(y)) if !x.dir && state == State::Same && self.rules.by_content => {
                    let (p, q) = (first.join(&x.name), second.join(&y.name));
                    match ((self.hash)(&p), (self.hash)(&q)) {
                        (Ok(h), Ok(k)) => state = file_state(x, y, self.rules, Some(h == k)),
                        (Err(e), _) | (_, Err(e)) => {
                            out.unread.push((path.clone(), e.to_string()));
                            state = State::Different;
                        }
                    }
                }
                _ => {}
            }
            same &= state == State::Same;
            out.pairs.push(Pair {
                rel: path,
                first: x,
                second: y,
                state,
            });
        }
        Some(same)
    }
}

/// Which way a sync copies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    FirstToSecond,
    SecondToFirst,
    Both,
}

/// What a sync would do, worked out from a compare and never touching the disk.
#[derive(Debug, Default, PartialEq)]
pub struct Plan {
    /// In order of destination folder, so each folder's copies come together.
    pub steps: Vec<Step>,
    /// Shown and never run, with why: `Different` (neither side is newer), `Clash`, or newer on the side the sync
    /// would write to (it is never overwritten by an older file).
    pub skipped: Vec<(String, State)>,
    /// What the compare could not read: nothing below it is planned.
    pub unread: Vec<(String, String)>,
    /// Bytes of the files to copy (a whole folder copied counts as 0: its size was not read).
    pub bytes: u64,
}

/// Pure. Only on one side: copied to the other when the direction goes that way, never deleted. Newer on one side:
/// replaces the older file (which goes to the Recycle Bin first, `undo::Step::Replace`) when the direction goes that
/// way, else skipped. `Different` files and `Clash` are skipped; a folder that is `Different` only rolls up what is
/// below it, which is planned on its own. A folder only on one side is one step (its contents are not listed).
pub fn plan(outcome: &Outcome, first: &Path, second: &Path, direction: Direction) -> Plan {
    let (to_second, to_first) = (
        direction != Direction::SecondToFirst,
        direction != Direction::FirstToSecond,
    );
    let mut p = Plan {
        unread: outcome.unread.clone(),
        ..Plan::default()
    };
    let s = |x: &Path| x.to_string_lossy().into_owned();
    for pair in &outcome.pairs {
        let (a, b) = (pair.first.as_ref(), pair.second.as_ref());
        // The folder an entry of this pair is in, below each root.
        let up = |root: &Path| {
            Path::new(&pair.rel)
                .parent()
                .filter(|d| !d.as_os_str().is_empty())
                .map_or_else(|| root.to_path_buf(), |d| root.join(d))
        };
        let (into_first, into_second) = (up(first), up(second));
        let step = match (pair.state, a, b) {
            (State::OnlyFirst, Some(a), _) if to_second => Some((
                Step::Copy {
                    from: s(&into_first.join(&a.name)),
                    into: s(&into_second),
                },
                a,
            )),
            (State::OnlySecond, _, Some(b)) if to_first => Some((
                Step::Copy {
                    from: s(&into_second.join(&b.name)),
                    into: s(&into_first),
                },
                b,
            )),
            (State::NewerFirst, Some(a), Some(b)) if to_second => Some((
                Step::Replace {
                    from: s(&into_first.join(&a.name)),
                    old: s(&into_second.join(&b.name)),
                    into: s(&into_second),
                },
                a,
            )),
            (State::NewerSecond, Some(a), Some(b)) if to_first => Some((
                Step::Replace {
                    from: s(&into_second.join(&b.name)),
                    old: s(&into_first.join(&a.name)),
                    into: s(&into_first),
                },
                b,
            )),
            (State::NewerFirst | State::NewerSecond | State::Clash, ..) => {
                p.skipped.push((pair.rel.clone(), pair.state));
                None
            }
            (State::Different, Some(e), _) | (State::Different, None, Some(e)) if !e.dir => {
                p.skipped.push((pair.rel.clone(), pair.state));
                None
            }
            _ => None,
        };
        if let Some((st, e)) = step {
            p.bytes += if e.dir { 0 } else { e.size };
            p.steps.push(st);
        }
    }
    p.steps.sort_by_cached_key(|st| st.into().to_lowercase());
    p
}

/// One folder's entries; a link or junction is an entry of its own (never a folder to walk into).
fn read_level(dir: &Path) -> io::Result<Vec<Entry>> {
    let mut v = Vec::new();
    for e in std::fs::read_dir(dir)? {
        let e = e?;
        // DirEntry::metadata does not follow a link on Windows.
        let m = e.metadata()?;
        v.push(Entry {
            name: e.file_name().to_string_lossy().into_owned(),
            dir: m.is_dir(),
            size: m.file_size(),
            modified: m.last_write_time(),
        });
    }
    Ok(v)
}

#[cfg(test)]
mod tests {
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
            let p = std::env::temp_dir()
                .join(format!("rexplorer-compare-{tag}-{}", std::process::id()));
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
        assert_eq!(asked.get(), 3);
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
        let by_size =
            compare(&s.0.join("a"), &s.0.join("b"), &Rules::default(), &|| false).unwrap();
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
        let a: Vec<Entry> =
            (0..100_000).map(|i| file(&format!("File {i:06}.txt"), i, 1_000)).collect();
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
}

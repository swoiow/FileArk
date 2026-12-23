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
    match_level_cancellable(first, second, rules, &|| false).unwrap_or_default()
}

type Matched = (String, Option<Entry>, Option<Entry>, State);

fn match_level_cancellable(
    first: &[Entry],
    second: &[Entry],
    rules: &Rules,
    stop: &dyn Fn() -> bool,
) -> Option<Vec<Matched>> {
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
        if stop() {
            return None;
        }
        by.entry(key(e)).or_default().0.push(e);
    }
    for e in second {
        if stop() {
            return None;
        }
        by.entry(key(e)).or_default().1.push(e);
    }
    let mut out = Vec::with_capacity(by.len());
    for (a, b) in by.into_values() {
        if stop() {
            return None;
        }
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
    if stop() {
        return None;
    }
    let mut matched = Vec::with_capacity(out.len());
    for (_, n, a, b, s) in out {
        if stop() {
            return None;
        }
        matched.push((n, a, b, s));
    }
    Some(matched)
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

// Admission estimates retained directory rows, pair clones, paths and the
// three sync plans. It is not an RSS guarantee, but pathological walks cannot
// keep collecting arbitrary metadata. Both input roots share one budget.
const MAX_COMPARE_ENTRIES: usize = 250_000;
const MAX_COMPARE_BYTES: usize = 256 * 1024 * 1024;
const MAX_COMPARE_DEPTH: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CompareLimit;

struct Budget {
    entries_left: std::cell::Cell<usize>,
    bytes_left: std::cell::Cell<usize>,
    exceeded: std::cell::Cell<bool>,
}

impl Budget {
    fn new(entries: usize, bytes: usize) -> Self {
        Self {
            entries_left: std::cell::Cell::new(entries),
            bytes_left: std::cell::Cell::new(bytes),
            exceeded: std::cell::Cell::new(false),
        }
    }

    fn admit(&self, dir_bytes: usize, name_bytes: usize) -> bool {
        // Multiple copies of each name/path may be held by matching, marks and
        // plans. Charge their full current path length, not only the basename.
        let bytes = 512usize.saturating_add(dir_bytes.saturating_add(name_bytes).saturating_mul(8));
        let entries = self.entries_left.get().checked_sub(1);
        let remaining = self.bytes_left.get().checked_sub(bytes);
        if let (Some(entries), Some(remaining)) = (entries, remaining)
            && !self.exceeded.get()
        {
            self.entries_left.set(entries);
            self.bytes_left.set(remaining);
            true
        } else {
            self.exceeded.set(true);
            false
        }
    }
}

/// Walks both folders (`std::fs::read_dir`, no shell), level by level when `rules.subfolders`; a folder is `Different`
/// when any pair below it is not `Same`. Checks `stop` between entries and gives None when it says so. Hashing (when
/// `by_content`) only runs for pairs of equal size and time. Reparse points (links, junctions) are not followed.
/// Directory reads and hashing check the caller's cancellation predicate between entries and blocks.
/// None also means that the comparison exceeded its metadata budget; use `compare_bounded` to distinguish it.
pub fn compare(
    first: &Path,
    second: &Path,
    rules: &Rules,
    stop: &dyn Fn() -> bool,
) -> Option<Outcome> {
    compare_bounded(first, second, rules, stop).ok().flatten()
}

/// The interactive comparison distinguishes cancellation from a metadata
/// admission failure. A failed budget never returns a partial Outcome, so
/// callers cannot construct a partial sync plan.
pub fn compare_bounded(
    first: &Path,
    second: &Path,
    rules: &Rules,
    stop: &dyn Fn() -> bool,
) -> Result<Option<Outcome>, CompareLimit> {
    compare_budgeted(
        first,
        second,
        rules,
        stop,
        &Budget::new(MAX_COMPARE_ENTRIES, MAX_COMPARE_BYTES),
    )
}

fn compare_budgeted(
    first: &Path,
    second: &Path,
    rules: &Rules,
    stop: &dyn Fn() -> bool,
    budget: &Budget,
) -> Result<Option<Outcome>, CompareLimit> {
    let stopped = || budget.exceeded.get() || stop();
    let result = compare_with(
        first,
        second,
        rules,
        &stopped,
        &|p| read_level_cancellable(p, &stopped, Some(budget)),
        &|p| crate::hash::file_cancellable(p, u64::MAX, &stopped),
    );
    if budget.exceeded.get() {
        Err(CompareLimit)
    } else {
        Ok(result)
    }
}

/// `compare` with the directory reader and the hasher given, so tests can count hashes and fail a read.
fn compare_with(
    first: &Path,
    second: &Path,
    rules: &Rules,
    stop: &dyn Fn() -> bool,
    read: &dyn Fn(&Path) -> io::Result<Vec<Entry>>,
    hash: &dyn Fn(&Path) -> Result<crate::hash::Digest, crate::hash::HashError>,
) -> Option<Outcome> {
    let mut out = Outcome::default();
    let io = Io {
        rules,
        stop,
        read,
        hash,
    };
    io.level(first, second, "", &mut out)?;
    if stop() {
        return None;
    }
    out.pairs.sort_by_cached_key(|p| p.rel.to_lowercase());
    for p in &out.pairs {
        if stop() {
            return None;
        }
        out.counts[p.state as usize] += 1;
    }
    (!stop()).then_some(out)
}

struct Io<'a> {
    rules: &'a Rules,
    stop: &'a dyn Fn() -> bool,
    read: &'a dyn Fn(&Path) -> io::Result<Vec<Entry>>,
    hash: &'a dyn Fn(&Path) -> Result<crate::hash::Digest, crate::hash::HashError>,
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
        if (self.stop)() {
            return None;
        }
        let a = read(first, out);
        if (self.stop)() {
            return None;
        }
        let b = read(second, out);
        if (self.stop)() {
            return None;
        }
        let (Some(a), Some(b)) = (a, b) else {
            return Some(false);
        };
        let mut same = true;
        for (name, x, y, mut state) in match_level_cancellable(&a, &b, self.rules, self.stop)? {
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
                    // Cancellation of the first read must never start the second file,
                    // and an interrupted pair must never be published as a sync result.
                    let digest = |path: &Path| {
                        if (self.stop)() {
                            return None;
                        }
                        let value = (self.hash)(path);
                        if (self.stop)() { None } else { Some(value) }
                    };
                    let first = digest(&p)?;
                    let second = digest(&q)?;
                    match (first, second) {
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
        (!(self.stop)()).then_some(same)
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
    plan_cancellable(outcome, first, second, direction, &|| false).unwrap_or_default()
}

/// Builds a plan only while its source comparison is wanted.
pub fn plan_cancellable(
    outcome: &Outcome,
    first: &Path,
    second: &Path,
    direction: Direction,
    stop: &dyn Fn() -> bool,
) -> Option<Plan> {
    if stop() {
        return None;
    }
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
        if stop() {
            return None;
        }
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
    if stop() {
        return None;
    }
    p.steps.sort_by_cached_key(|st| st.into().to_lowercase());
    (!stop()).then_some(p)
}

/// One folder's entries; a link or junction is an entry of its own (never a folder to walk into).
#[cfg(test)]
fn read_level(dir: &Path) -> io::Result<Vec<Entry>> {
    read_level_cancellable(dir, &|| false, None)
}

fn read_level_cancellable(
    dir: &Path,
    stop: &dyn Fn() -> bool,
    budget: Option<&Budget>,
) -> io::Result<Vec<Entry>> {
    if stop() {
        return Err(io::ErrorKind::Interrupted.into());
    }
    if let Some(budget) = budget
        && dir.components().count() > MAX_COMPARE_DEPTH
    {
        budget.exceeded.set(true);
        return Err(io::ErrorKind::OutOfMemory.into());
    }
    let mut v = Vec::new();
    for e in std::fs::read_dir(dir)? {
        if stop() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let e = e?;
        let name = e.file_name().to_string_lossy().into_owned();
        if budget.is_some_and(|budget| !budget.admit(dir.as_os_str().len(), name.len())) {
            return Err(io::ErrorKind::OutOfMemory.into());
        }
        // DirEntry::metadata does not follow a link on Windows.
        let m = e.metadata()?;
        v.push(Entry {
            name,
            dir: m.is_dir(),
            size: m.file_size(),
            modified: m.last_write_time(),
        });
    }
    Ok(v)
}

#[cfg(test)]
#[path = "compare_tests.rs"]
mod tests;

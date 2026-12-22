//! "Find duplicates": the files below the current folder that have the same contents, shown in the tab as search
//! results grouped in sets (`SearchListing::dups`), so open, delete, drag, preview, Escape and "Open file location"
//! are the search's. The work is `rexplorer_core::dups`, on a worker.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use rexplorer_core::i18n::{tr, trf, trn};
use rexplorer_core::{dups, search};

use super::*;
use crate::mailbox::Mailbox;
use crate::nav::{Crumb, Show, source};
use crate::source::{SearchListing, SearchRow, Source, USN_LIMIT, hit_for_path, rows_of};

/// A duplicate search's progress or result is in DUPS.
pub(crate) const WM_DUPS: u32 = WM_APP + 22;
pub(crate) static DUPS: Mailbox<Box<Report>> = Mailbox::new();

/// The palette's entry for "Find duplicates": a `::` name, which the palette shows without its target.
pub(crate) const PALETTE: &str = "::rexplorer-find-duplicates";

/// What a duplicate search adds to its search listing.
pub(crate) struct Dups {
    /// Each set's group label (its size), by `SearchRow::set`.
    pub labels: Vec<String>,
    /// The list's groups (label, first row): one per run of a set in the rows.
    pub groups: Vec<(String, usize)>,
    pub phase: Phase,
    /// Cloud files left out because their data is not on this device.
    pub cloud: usize,
    /// The row limit cut the result short.
    pub capped: bool,
    /// Escape (or a newer search) stopped the reading: the sets are those confirmed until then.
    pub stopped: bool,
}

#[derive(Clone, Copy)]
pub(crate) enum Phase {
    /// Files listed so far.
    Listing(usize),
    /// Files whose sizes are compared.
    Sizes(usize),
    /// Files read, of those to read.
    Reading(usize, usize),
    Done,
}

pub(crate) struct Report {
    generation: u64,
    phase: Option<Phase>,
    found: Option<Found>,
}

/// Sets confirmed since the last report, as rows (their `set` counted from 0 in this batch); `last` ends the run.
struct Found {
    rows: Vec<SearchRow>,
    labels: Vec<String>,
    last: bool,
    cloud: usize,
    capped: bool,
    stopped: bool,
}

/// Whether the active tab shows a file-system folder, the only place "Find duplicates" runs from.
pub(crate) unsafe fn can_start(app: *mut App) -> bool {
    nav::listing(app).is_some_and(|l| ui::is_fs_path(&l.folder.parsing_name))
}

/// Whether the active tab shows duplicates (for "Select all but one in each set").
pub(crate) unsafe fn showing(app: *mut App) -> bool {
    matches!(source(app), Some(Source::Search(s)) if s.dups.is_some() && !s.rows.is_empty())
}

/// Finds the duplicates below tab `t`'s folder (or the folder its duplicates cover: F5) on a worker. `push` records
/// the folder in the history, so Back returns to it.
#[allow(clippy::needless_borrow)] // the explicit borrow of a raw-pointer field silences rustc's dangerous_implicit_autorefs
pub(crate) unsafe fn start(app: *mut App, t: usize, push: bool) {
    if push && t == (*app).active {
        nav::save_view_state(app);
    }
    let Some(tab) = (&mut (*app).tabs).get_mut(t) else {
        return;
    };
    let (root, root_parsing, root_editing, root_crumbs) = match &tab.source {
        Some(Source::Shell(l)) if ui::is_fs_path(&l.folder.parsing_name) => (
            l.folder.pidl.clone(),
            l.folder.parsing_name.clone(),
            l.folder.editing_name.clone(),
            tab.crumbs.clone(),
        ),
        Some(Source::Search(s)) if s.dups.is_some() => (
            s.root.clone(),
            s.root_parsing.clone(),
            s.root_editing.clone(),
            s.root_crumbs.clone(),
        ),
        _ => {
            let _ = MessageBeep(MB_OK);
            return;
        }
    };
    (*app).generation += 1;
    let generation = (*app).generation;
    // As a search: a load in flight, a change reload armed and the folder's watch no longer apply to this tab.
    tab.pending = 0;
    tab.loading = None;
    tab.dirty = false;
    tab.watch = None;
    let old = tab.source.take();
    let sort = match &old {
        Some(Source::Search(s)) if !push && s.dups.is_some() => s.sort,
        _ => None,
    };
    if let (true, Some(o)) = (push, old) {
        let left = tab.leave(o);
        tab.back.push(left);
        tab.forward.clear();
    }
    let cancel = Arc::new(AtomicBool::new(false));
    let title = tr("tabs.dups").to_string();
    tab.crumbs = root_crumbs.clone();
    tab.crumbs.push(Crumb {
        name: title.clone(),
        parsing: String::new(),
        pidl: None,
    });
    tab.name = root_parsing.clone();
    let path = PathBuf::from(&root_parsing);
    let dups = Dups {
        labels: Vec::new(),
        groups: Vec::new(),
        phase: Phase::Listing(0),
        cloud: 0,
        capped: false,
        stopped: false,
    };
    let listing = SearchListing {
        needle: String::new(),
        root,
        root_parsing,
        root_editing,
        root_crumbs,
        rows: Vec::new(),
        icons: Vec::new(),
        sort,
        generation,
        running: true,
        shallow: false,
        dups: Some(dups),
        cancel: cancel.clone(),
    };
    tab.source = Some(Source::Search(listing));
    tabs::set_title((*app).strip, t, &title);
    if t == (*app).active {
        nav::show(app, Show::Fresh(Vec::new()));
        SetTimer(Some((*app).hwnd), TIMER_SKELETON, 120, None);
        ui::update_status(app);
    }
    nav::session_changed(app);

    let hwnd = (*app).hwnd.0 as isize;
    let p = &(*app).profile;
    let scope = search::Scope {
        system: p.search_system,
        archives: false,
        recursive: true,
        hidden: p.show_hidden,
        protected: p.show_protected,
    };
    std::thread::spawn(move || {
        let _com = ComInit::mta();
        let post = |phase: Option<Phase>, found| {
            let _ = DUPS.post(
                hwnd,
                WM_DUPS,
                Box::new(Report {
                    generation,
                    phase,
                    found,
                }),
            );
        };
        // Progress at most every 150 ms: 100,000 files must not flood the window's queue.
        let mut last = std::time::Instant::now();
        let mut due = || {
            let now = std::time::Instant::now();
            (now - last >= std::time::Duration::from_millis(150))
                .then(|| last = now)
                .is_some()
        };
        // A folder that cannot be listed finds nothing.
        let listed = dups::list(&path, scope, &cancel, &mut |n| {
            if due() {
                post(Some(Phase::Listing(n)), None);
            }
        })
        .unwrap_or_default();
        post(Some(Phase::Sizes(listed.files.len())), None);
        // Each set goes to the list as soon as it is confirmed; the row limit ends the run (there is no room left).
        let (mut room, mut capped) = (USN_LIMIT, false);
        dups::find_on_disk(
            listed.files,
            &cancel,
            &mut |read, to_read| {
                if due() {
                    post(Some(Phase::Reading(read, to_read)), None);
                }
            },
            &mut |sets| {
                if capped {
                    return;
                }
                let (rows, labels, cut) = batch(sets, &mut room);
                if cut {
                    capped = true;
                    cancel.store(true, Ordering::Relaxed);
                }
                post(
                    None,
                    Some(Found {
                        rows,
                        labels,
                        last: false,
                        cloud: 0,
                        capped: false,
                        stopped: false,
                    }),
                );
            },
        );
        // Read here, not later from the listing: leaving the results (Back, a navigation) stops a finished run too.
        let stopped = cancel.load(Ordering::Relaxed) && !capped;
        post(
            Some(Phase::Done),
            Some(Found {
                rows: Vec::new(),
                labels: Vec::new(),
                last: true,
                cloud: listed.cloud,
                capped,
                stopped,
            }),
        );
    });
}

/// Worker side: the rows and labels of `sets`, as many as `room` rows allow (the set it falls in is cut there), and
/// whether the limit cut them; a set whose files cannot be named any more is left out.
fn batch(sets: &[dups::Set], room: &mut usize) -> (Vec<SearchRow>, Vec<String>, bool) {
    let (mut rows, mut labels, mut cut) = (Vec::new(), Vec::new(), false);
    for s in sets {
        if s.paths.len() > *room {
            cut = true;
        }
        if *room < 2 {
            break;
        }
        let mut set = rows_of(s.paths.iter().take(*room).filter_map(|p| hit_for_path(p)).collect());
        // A changed size invalidates the grouping made by the walk.
        set.retain_mut(|r| {
            let Ok(m) = std::fs::symlink_metadata(r.item.parsing_name()) else {
                return false;
            };
            r.duplicate_stamp = m.modified().ok();
            r.bytes = Some(m.len());
            m.is_file() && m.len() == s.size && r.duplicate_stamp.is_some()
        });
        if set.len() < 2 {
            continue;
        }
        for r in &mut set {
            r.set = labels.len();
        }
        *room -= set.len();
        labels.push(trf(
            "group.dups",
            &[("size", &statusbar::format_size(s.size))],
        ));
        rows.extend(set);
    }
    (rows, labels, cut)
}

/// WM_DUPS: progress goes to the status bar; confirmed sets join the end of the tab's list as they come, and when the
/// run ends the sets take their final order, the most space wasted first (the selection stays on its files).
#[allow(clippy::boxed_local)] // the Box is the posted message payload
pub(crate) unsafe fn on_report(app: *mut App, report: Box<Report>) {
    let Report {
        generation,
        phase,
        found,
    } = *report;
    let Some(t) = (*app).tabs.iter().position(|t| matches!(&t.source, Some(Source::Search(s)) if s.generation == generation && s.dups.is_some())) else { return };
    if dual::other_tab(app) == Some(t) && t != (*app).active {
        dual::lend(app, |app| report_to_tab(app, t, phase, found));
    } else {
        report_to_tab(app, t, phase, found);
    }
}

#[allow(clippy::needless_borrow)]
unsafe fn report_to_tab(app: *mut App, t: usize, phase: Option<Phase>, found: Option<Found>) {
    let active = t == (*app).active;
    let Some(Source::Search(s)) = &mut (&mut (*app).tabs)[t].source else {
        return;
    };
    let Some(d) = &mut s.dups else { return };
    if let Some(p) = phase {
        d.phase = p;
    }
    if let Some(f) = found {
        let base = d.labels.len();
        d.labels.extend(f.labels);
        if f.last {
            (d.cloud, d.capped, d.stopped) = (f.cloud, f.capped, f.stopped);
            s.running = false;
        }
        let (list, before) = ((*app).list, s.rows.len());
        // The sort moves the rows but not their PIDLs, so a PIDL's address is the row's identity.
        let key = |r: &SearchRow| r.item.pidl.as_ptr() as usize;
        let carry = (active && (f.last || s.sort.is_some()))
            .then(|| list::snapshot(list, before, |i| s.rows.get(i).map(key)));
        s.rows.extend(f.rows.into_iter().map(|r| SearchRow {
            set: r.set + base,
            ..r
        }));
        s.icons = vec![ICON_UNKNOWN; s.rows.len()];
        if f.last {
            order_sets(s);
        }
        if let Some((c, desc)) = s.sort {
            source::sort_rows(s, c, desc);
        }
        if let Some(d) = &mut s.dups {
            d.groups = runs(&s.rows, &d.labels);
        }
        if active {
            let count = s.rows.len();
            nav::stop_skeleton(app);
            // Groups off before the item count changes and on after it.
            list::set_groups(app, false);
            views::reset(app, count);
            SendMessageW(
                list,
                LVM_SETITEMCOUNT,
                Some(WPARAM(count)),
                Some(LPARAM((LVSICF_NOSCROLL | LVSICF_NOINVALIDATEALL) as isize)),
            );
            list::set_groups(app, true);
            match &carry {
                Some(c) => list::restore(list, c, s.rows.iter().map(key)),
                None if before == 0 && count > 0 => {
                    list::set_item_state(list, 0, LVIS_FOCUSED, LVIS_FOCUSED)
                }
                None => {}
            }
            let _ = InvalidateRect(Some(list), None, true);
        }
    }
    if active && !dual::lent(app) {
        ui::update_status(app);
    }
}

/// The run's end: the sets in their final order, the most space wasted first, then by their first path.
fn order_sets(s: &mut SearchListing) {
    let Some(d) = &mut s.dups else { return };
    let paths: Vec<PathBuf> = s.rows.iter().map(|r| PathBuf::from(r.item.parsing_name())).collect();
    let rank = ranks(
        d.labels.len(),
        s.rows
            .iter()
            .zip(&paths)
            .map(|(r, p)| (r.set, r.bytes.unwrap_or(0), p.as_path())),
    );
    let mut labels = vec![String::new(); d.labels.len()];
    for (old, label) in d.labels.drain(..).enumerate() {
        labels[rank[old]] = label;
    }
    d.labels = labels;
    for r in &mut s.rows {
        r.set = rank[r.set];
    }
    // Stable: inside a set the rows keep their path order.
    s.rows.sort_by_key(|r| r.set);
}

/// Each of `n` sets' place in the final order, from its rows (set, size, path): the most wasted space first
/// (size times copies minus one), then the smallest first path.
fn ranks<'a>(n: usize, rows: impl Iterator<Item = (usize, u64, &'a Path)>) -> Vec<usize> {
    let mut sets: Vec<(u64, usize, Option<&Path>)> = vec![(0, 0, None); n];
    for (set, size, path) in rows {
        let Some(e) = sets.get_mut(set) else { continue };
        e.0 = size;
        e.1 += 1;
        e.2 = Some(e.2.map_or(path, |p| p.min(path)));
    }
    let wasted = |i: usize| sets[i].0 * (sets[i].1 as u64).saturating_sub(1);
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|&a, &b| wasted(b).cmp(&wasted(a)).then_with(|| sets[a].2.cmp(&sets[b].2)));
    let mut rank = vec![0; n];
    for (place, set) in order.into_iter().enumerate() {
        rank[set] = place;
    }
    rank
}

/// The groups of `rows`: (label of its set, first row) for each run of one set.
pub(crate) fn runs(rows: &[SearchRow], labels: &[String]) -> Vec<(String, usize)> {
    set_runs(rows.iter().map(|r| r.set), labels)
}

fn set_runs(sets: impl Iterator<Item = usize>, labels: &[String]) -> Vec<(String, usize)> {
    let mut out: Vec<(String, usize)> = Vec::new();
    let mut last = None;
    for (i, set) in sets.enumerate() {
        if last != Some(set) {
            out.push((labels.get(set).cloned().unwrap_or_default(), i));
            last = Some(set);
        }
    }
    out
}

/// (sets, files, bytes a delete of all but one copy frees) over `groups` of rows sized `sizes`; a set down to one
/// file no longer counts.
fn freeable(groups: &[(String, usize)], sizes: &[Option<u64>]) -> (usize, usize, u64) {
    let mut out = (0, 0, 0);
    for (id, (_, first)) in groups.iter().enumerate() {
        let end = groups.get(id + 1).map_or(sizes.len(), |g| g.1);
        let n = end.saturating_sub(*first);
        if n > 1 {
            out.0 += 1;
            out.1 += n;
            out.2 += sizes.get(*first).copied().flatten().unwrap_or(0) * (n as u64 - 1);
        }
    }
    out
}

/// The status bar's text for a duplicate search: `left` (items and selection) once there are rows, then the phase or
/// what was found, and what was stopped, skipped or left out.
pub(crate) fn status(left: &str, s: &SearchListing) -> String {
    let Some(d) = &s.dups else {
        return left.to_string();
    };
    let mut parts = Vec::new();
    if !s.rows.is_empty() {
        parts.push(left.to_string());
    }
    parts.push(match d.phase {
        Phase::Listing(n) => trf("status.dups.listing", &[("n", &n)]),
        Phase::Sizes(n) => trf("status.dups.sizes", &[("n", &n)]),
        Phase::Reading(read, total) => {
            trf("status.dups.reading", &[("read", &read), ("total", &total)])
        }
        Phase::Done if s.rows.is_empty() => tr("status.dups.none").to_string(),
        Phase::Done => {
            let sizes: Vec<Option<u64>> = s.rows.iter().map(|r| r.bytes).collect();
            let (sets, files, bytes) = freeable(&d.groups, &sizes);
            let comma = tr("status.comma");
            format!(
                "{}{comma} {}{comma} {}",
                trn("status.dups.sets", sets as u64),
                trn("status.dups.files", files as u64),
                trf(
                    "status.dups.freed",
                    &[("bytes", &statusbar::format_size(bytes))]
                )
            )
        }
    });
    // A run left before its end (Esc, or another search in the tab and Back) never gets its result.
    if d.stopped || !s.running && !matches!(d.phase, Phase::Done) {
        parts.push(tr("status.dups.stopped").to_string());
    }
    if d.cloud > 0 {
        parts.push(trn("status.dups.cloud", d.cloud as u64));
    }
    if d.capped {
        parts.push(trf("status.dups.limit", &[("n", &USN_LIMIT)]));
    }
    parts.join("  \u{b7}  ")
}

fn unchanged(path: &Path, bytes: Option<u64>, stamp: Option<std::time::SystemTime>) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| {
        m.is_file() && Some(m.len()) == bytes && stamp.is_some() && m.modified().ok() == stamp
    })
}

/// Recheck all members of affected groups, including the copy the user intends to keep.
pub(crate) unsafe fn current(app: *mut App, rows: &[usize]) -> bool {
    let Some(Source::Search(s)) =
        source(app).filter(|src| matches!(src, Source::Search(l) if l.dups.is_some()))
    else {
        return true;
    };
    let selected: std::collections::HashSet<_> =
        rows.iter().filter_map(|&i| s.rows.get(i).map(|r| r.set)).collect();
    s.rows.iter().filter(|r| selected.contains(&r.set)).all(|r| {
        unchanged(
            Path::new(&r.item.parsing_name()),
            r.bytes,
            r.duplicate_stamp,
        )
    })
}

/// For each set, the row that stays: the first by path.
fn keepers<'a>(rows: impl Iterator<Item = (usize, &'a Path)>) -> HashMap<usize, (usize, &'a Path)> {
    let mut keep: HashMap<usize, (usize, &Path)> = HashMap::new();
    for (i, (set, path)) in rows.enumerate() {
        let k = keep.entry(set).or_insert((i, path));
        if path < k.1 {
            *k = (i, path);
        }
    }
    keep
}

/// "Select all but one in each set": selects every row of the duplicates but the first by path of each set. Nothing
/// is deleted; Delete then works on the selection as anywhere else.
pub(crate) unsafe fn select_all_but_one(app: *mut App) {
    let Some(Source::Search(s)) = source(app) else {
        return;
    };
    if s.dups.is_none() {
        return;
    }
    let names: Vec<(usize, PathBuf)> =
        s.rows.iter().map(|r| (r.set, PathBuf::from(r.item.parsing_name()))).collect();
    let keep = keepers(names.iter().map(|(set, p)| (*set, p.as_path())));
    let list = (*app).list;
    list::set_item_state(
        list,
        usize::MAX,
        LIST_VIEW_ITEM_STATE_FLAGS(0),
        LIST_VIEW_ITEM_STATE_FLAGS(LVIS_SELECTED.0 | LVIS_FOCUSED.0),
    );
    let mut first = None;
    for (i, (set, _)) in names.iter().enumerate() {
        if keep.get(set).is_some_and(|k| k.0 != i) {
            list::set_item_state(list, i, LVIS_SELECTED, LVIS_SELECTED);
            first.get_or_insert(i);
        }
    }
    if let Some(i) = first {
        list::set_item_state(list, i, LVIS_FOCUSED, LVIS_FOCUSED);
        SendMessageW(list, LVM_ENSUREVISIBLE, Some(WPARAM(i)), Some(LPARAM(0)));
    }
    ui::update_status(app);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_duplicate_must_not_be_deleted() {
        let p = std::env::temp_dir().join(format!("rex-dups-changed-{}", std::process::id()));
        std::fs::write(&p, b"old").unwrap();
        let stamp = p.metadata().unwrap().modified().ok();
        assert!(unchanged(&p, Some(3), stamp));
        std::fs::write(&p, b"changed").unwrap();
        assert!(!unchanged(&p, Some(3), stamp));
        std::fs::remove_file(&p).unwrap();
        assert!(!unchanged(&p, Some(3), stamp));
    }

    #[test]
    fn duplicate_sets_are_runs_of_rows() {
        let labels = ["1 KB".to_string(), "2 KB".to_string()];
        let runs = set_runs([0, 0, 0, 1, 1].into_iter(), &labels);
        assert_eq!(runs, [("1 KB".to_string(), 0), ("2 KB".to_string(), 3)]);
        assert_eq!(
            freeable(&runs, &[Some(10), Some(10), Some(10), Some(5), Some(5)]),
            (2, 5, 25)
        );
        // After a delete took a set down to one row: the run stays, it no longer counts.
        let runs = set_runs([0, 1, 1].into_iter(), &labels);
        assert_eq!(runs.len(), 2);
        assert_eq!(
            freeable(&runs, &[Some(1024), Some(2048), Some(2048)]),
            (1, 2, 2048)
        );
        assert!(set_runs(std::iter::empty(), &labels).is_empty());
    }

    #[test]
    fn sets_end_in_order_of_wasted_space_then_path() {
        let rows = [
            (0, 10, r"C:\b"),
            (0, 10, r"C:\c"),
            (1, 100, r"C:\x"),
            (1, 100, r"C:\y"),
            (2, 10, r"C:\a"),
            (2, 10, r"C:\d"),
            (3, 5, r"C:\e"),
            (3, 5, r"C:\f"),
            (3, 5, r"C:\g"),
        ];
        let rank = ranks(4, rows.iter().map(|(s, b, p)| (*s, *b, Path::new(*p))));
        // Wasted: set 1 100; sets 0, 2 and 3 10 each, in the order of their first paths C:\a, C:\b, C:\e.
        assert_eq!(rank, [2, 0, 1, 3]);
    }

    #[test]
    fn the_first_path_of_each_set_is_kept() {
        let rows = [
            (0, r"C:\b\x.txt"),
            (0, r"C:\a\x.txt"),
            (0, r"C:\c\x.txt"),
            (1, r"C:\z"),
            (1, r"C:\y"),
        ];
        let keep = keepers(rows.iter().map(|(s, p)| (*s, Path::new(*p))));
        assert_eq!(keep[&0].0, 1);
        assert_eq!(keep[&1].0, 4);
    }
}

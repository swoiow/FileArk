//! Folder compare in dual pane (Shift+F9): the two panes' folders are compared on a worker (`rexplorer_core::compare`,
//! the disk read directly, never the listings), and each pane marks its rows against the other one: an own column
//! (`own_cols::Own::Compare`) with "Only here", "Newer here", "Older here", "Different", "Same" or "Clash", a row tint
//! (none in contrast themes, where the text alone says it) and a line in the info tip. "Differences only" holds the
//! Same rows back in both panes. The result also carries the sync plans (sync_dialog.rs).
//!
//! While a compare is shown both panes are in Details (the column is what a screen reader reads) and get their own
//! view back after; neither the view nor the column goes to folders.txt (`nav::remember_folder`). A reload of either
//! folder compares again, keeping the marks until the new result lands; showing another folder in either pane, swap
//! panes, F9 off or Esc in a list clears it.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use rexplorer_core::compare::{self, Direction, Entry, Outcome, Plan, Rules, State};
use rexplorer_core::i18n::{tr, trf};

use super::*;
use crate::dual::{self, Side};
use crate::mailbox::Mailbox;
use crate::own_cols::Own;
use crate::views::View;

/// A compare's result is in `DONE`.
pub(crate) const WM_COMPARE_DONE: u32 = WM_APP + 25;
/// A list showed a listing (`nav::show`): the compare is cleared or run again, outside any lend.
pub(crate) const WM_COMPARE_CHECK: u32 = WM_APP + 26;
pub(crate) static DONE: Mailbox<Box<Done>> = Mailbox::new();

/// A row's state as its own pane sees it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mark {
    OnlyHere,
    NewerHere,
    OlderHere,
    Different,
    Same,
    Clash,
}

impl Mark {
    const ALL: [Mark; 6] = [
        Mark::OnlyHere,
        Mark::NewerHere,
        Mark::OlderHere,
        Mark::Different,
        Mark::Same,
        Mark::Clash,
    ];

    fn key(self) -> &'static str {
        match self {
            Mark::OnlyHere => "compare.only_here",
            Mark::NewerHere => "compare.newer_here",
            Mark::OlderHere => "compare.older_here",
            Mark::Different => "compare.different",
            Mark::Same => "compare.same",
            Mark::Clash => "compare.clash",
        }
    }

    /// `state` (first against second) as seen from `side`; None for an entry that side does not have.
    fn of(state: State, side: Side) -> Option<Mark> {
        Some(match (state, side) {
            (State::OnlyFirst, Side::First) | (State::OnlySecond, Side::Second) => Mark::OnlyHere,
            (State::OnlyFirst, Side::Second) | (State::OnlySecond, Side::First) => return None,
            (State::NewerFirst, Side::First) | (State::NewerSecond, Side::Second) => {
                Mark::NewerHere
            }
            (State::NewerFirst, Side::Second) | (State::NewerSecond, Side::First) => {
                Mark::OlderHere
            }
            (State::Different, _) => Mark::Different,
            (State::Same, _) => Mark::Same,
            (State::Clash, _) => Mark::Clash,
        })
    }
}

/// What a compare found, made on the worker.
pub(crate) struct Found {
    pub outcome: Outcome,
    /// Per side (first, second): lowercase name of each entry at the compared level to its pair in `outcome.pairs`.
    marks: [HashMap<String, usize>; 2],
    /// The sync plans, by `Direction` (first to second, second to first, both ways).
    pub plans: [Plan; 3],
    /// Per side: lowercase names of the rows that are the same in the other pane (Differences only holds them back);
    /// made here on the worker and shared with the listing, as copying 100,000 names took the UI thread 40 ms.
    same: [Arc<HashSet<String>>; 2],
}

impl Found {
    fn new(
        outcome: Outcome,
        first: &std::path::Path,
        second: &std::path::Path,
        stop: &dyn Fn() -> bool,
    ) -> Option<Found> {
        let marks = marks_of(&outcome, stop)?;
        let plans = [
            compare::plan_cancellable(&outcome, first, second, Direction::FirstToSecond, stop)?,
            compare::plan_cancellable(&outcome, first, second, Direction::SecondToFirst, stop)?,
            compare::plan_cancellable(&outcome, first, second, Direction::Both, stop)?,
        ];
        let mut same = [HashSet::new(), HashSet::new()];
        for side in [Side::First, Side::Second] {
            for (name, &index) in &marks[side as usize] {
                if stop() {
                    return None;
                }
                if outcome.pairs.get(index).is_some_and(|p| p.state == State::Same) {
                    same[side as usize].insert(name.clone());
                }
            }
        }
        if stop() {
            return None;
        }
        Some(Found {
            outcome,
            marks,
            plans,
            same: same.map(Arc::new),
        })
    }

    /// The pair of `side`'s entry named `name` (any case) at the compared level.
    fn pair(&self, side: Side, name: &str) -> Option<&compare::Pair> {
        self.marks[side as usize]
            .get(&name.to_lowercase())
            .and_then(|&i| self.outcome.pairs.get(i))
    }

    fn mark(&self, side: Side, name: &str) -> Option<Mark> {
        self.pair(side, name).and_then(|p| Mark::of(p.state, side))
    }

    /// Lowercase names of `side`'s rows that are the same in the other pane.
    fn same(&self, side: Side) -> Arc<HashSet<String>> {
        self.same[side as usize].clone()
    }
}

/// Each side's entries of the compared level (a `rel` with no `\`) by lowercase name.
fn marks_of(outcome: &Outcome, stop: &dyn Fn() -> bool) -> Option<[HashMap<String, usize>; 2]> {
    let mut m: [HashMap<String, usize>; 2] = Default::default();
    for (i, p) in outcome.pairs.iter().enumerate() {
        if stop() {
            return None;
        }
        if p.rel.contains('\\') {
            continue;
        }
        for (side, e) in [(0, &p.first), (1, &p.second)] {
            if let Some(e) = e {
                m[side].insert(e.name.to_lowercase(), i);
            }
        }
    }
    (!stop()).then_some(m)
}

/// The worker's result, in `DONE`.
pub(crate) struct Done {
    owner: Arc<AtomicU64>,
    generation: u64,
    result: std::result::Result<Found, &'static str>,
}

/// The compare shown in dual pane (`Dual.compare`).
pub(crate) struct Shown {
    /// Bumped to stop the worker; a result with another value is dropped.
    generation: Arc<AtomicU64>,
    rules: Rules,
    /// The compared folders, the first pane's then the second's (parsing names).
    roots: [String; 2],
    /// The listings compared (`Listing::id`), the first pane's then the second's: another one (a reload) compares again.
    ids: [u64; 2],
    /// None until the first result lands; a new compare keeps the last one until it lands.
    pub found: Option<Found>,
    running: bool,
    failure: Option<&'static str>,
}

/// The tab the pane on `side` shows.
unsafe fn tab_on(app: *mut App, side: Side) -> Option<usize> {
    let d = dual::on(app)?;
    Some(if side == d.focused {
        (*app).active
    } else {
        d.other
    })
}

/// The file system folder pane `side` shows, with its listing's id.
unsafe fn folder_on(app: *mut App, side: Side) -> Option<(String, u64)> {
    let l = nav::listing_of(app, tab_on(app, side)?)?;
    let p = &l.folder.parsing_name;
    // The Shell listing already identifies the folder. Never probe the disk
    // here: that can block the window before the compare even reaches its lane.
    ui::is_fs_path(p).then(|| (p.clone(), l.id))
}

pub(crate) unsafe fn shown<'a>(app: *mut App) -> Option<&'a mut Shown> {
    dual::on(app).and_then(|d| d.compare.as_deref_mut())
}

/// Whether a compare is shown (or running) in this window.
pub(crate) unsafe fn showing(app: *mut App) -> bool {
    shown(app).is_some()
}

/// Two folders that can be compared and synced: neither is the other or inside it.
fn apart(a: &str, b: &str) -> bool {
    let (a, b) = (
        a.trim_end_matches('\\').to_lowercase(),
        b.trim_end_matches('\\').to_lowercase(),
    );
    a != b && !a.starts_with(&format!("{b}\\")) && !b.starts_with(&format!("{a}\\"))
}

/// Shift+F9: compares the two panes' folders, or clears the compare shown. False (the caller beeps) when it cannot run;
/// the status bar says why.
pub(crate) unsafe fn toggle(app: *mut App) -> bool {
    if showing(app) {
        clear(app);
        return true;
    }
    match begin(app) {
        Ok(()) => true,
        Err(why) => {
            statusbar::set_text((*app).status, tr(why), &(*app).profile.name);
            false
        }
    }
}

/// Starts a compare of the two panes' folders; Err is the i18n key of why it cannot.
pub(crate) unsafe fn begin(app: *mut App) -> std::result::Result<(), &'static str> {
    if dual::on(app).is_none() {
        return Err("compare.not_folders");
    }
    if dual::syncing() {
        return Err("sync.busy");
    }
    let (Some((a, ida)), Some((b, idb))) =
        (folder_on(app, Side::First), folder_on(app, Side::Second))
    else {
        return Err("compare.not_folders");
    };
    if !panes_settled(app) {
        return Err("compare.not_folders");
    }
    if !apart(&a, &b) {
        return Err("compare.same_folder");
    }
    let rules = Rules {
        by_content: (*app).session.compare_content,
        ..Rules::default()
    };
    let Some(d) = dual::on(app) else {
        return Err("compare.not_folders");
    };
    if let Some(previous) = d.compare.take() {
        previous.generation.fetch_add(1, Ordering::SeqCst);
        DONE.forget_where(|d| Arc::ptr_eq(&d.owner, &previous.generation));
    }
    d.compare_left = false;
    d.compare = Some(Box::new(Shown {
        generation: Arc::default(),
        rules,
        roots: [a, b],
        ids: [ida, idb],
        found: None,
        running: false,
        failure: None,
    }));
    each_pane(app, add_column);
    run(app);
    Ok(())
}

/// The compared folders, first then second, while a compare is shown.
pub(crate) unsafe fn roots(app: *mut App) -> Option<[String; 2]> {
    shown(app).map(|s| s.roots.clone())
}

/// Starts the worker on the compare shown; the marks shown stay until its result lands.
unsafe fn run(app: *mut App) {
    let hwnd = (*app).hwnd.0 as isize;
    let Some(s) = shown(app) else { return };
    let generation = s.generation.clone();
    let mine = generation.fetch_add(1, Ordering::SeqCst) + 1;
    DONE.forget_where(|d| Arc::ptr_eq(&d.owner, &generation) && d.generation != mine);
    s.running = true;
    let (rules, [a, b]) = (s.rules, s.roots.clone());
    s.failure = None;
    let wanted = generation.clone();
    let submitted = crate::jobs::submit_compare(
        move || !crate::jobs::closing() && wanted.load(Ordering::SeqCst) == mine,
        move || {
            ui::background_priority();
            let stop = || crate::jobs::closing() || generation.load(Ordering::SeqCst) != mine;
            let (a, b) = (std::path::PathBuf::from(a), std::path::PathBuf::from(b));
            let result = match compare::compare_bounded(&a, &b, &rules, &stop) {
                Ok(Some(outcome)) => {
                    let Some(found) = Found::new(outcome, &a, &b, &stop) else {
                        return;
                    };
                    Ok(found)
                }
                Ok(None) => return,
                Err(_) => Err("compare.limit"),
            };
            let mut done = Box::new(Done {
                owner: generation.clone(),
                generation: mine,
                result,
            });
            // A full Win32 queue is transient. Never lose the terminal
            // state; keep this one result until it is delivered or retired.
            while !stop() {
                match DONE.post_while(hwnd, WM_COMPARE_DONE, done, || !stop()) {
                    Ok(()) => break,
                    Err(returned) => done = returned,
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        },
    );
    if submitted.is_err() {
        if let Some(s) = shown(app) {
            s.running = false;
            s.failure = Some("compare.failed");
            s.found = None;
        }
        hide_same(app);
        repaint(app);
    }
    // A previously enabled Run must be disabled while a replacement is in flight.
    crate::sync_dialog::compared(app);
    ui::update_status(app);
}

/// WM_COMPARE_DONE: the marks show in both panes.
#[allow(clippy::boxed_local)] // the Box is the posted message payload
pub(crate) unsafe fn on_done(app: *mut App, done: Box<Done>) {
    let Some(s) = shown(app).filter(|s| {
        Arc::ptr_eq(&s.generation, &done.owner)
            && s.generation.load(Ordering::SeqCst) == done.generation
    }) else {
        return;
    };
    if crate::jobs::closing() {
        return;
    }
    s.running = false;
    match done.result {
        Ok(found) => {
            s.failure = None;
            s.found = Some(found);
        }
        Err(why) => {
            s.failure = Some(why);
            s.found = None;
        }
    }
    hide_same(app);
    repaint(app);
    ui::update_status(app);
    crate::sync_dialog::compared(app);
}

/// Both lists draw their rows again (the Compare cells, the tints).
unsafe fn repaint(app: *mut App) {
    if let Some(lists) = dual::lists(app) {
        for l in lists {
            let _ = InvalidateRect(Some(l), None, false);
        }
    }
}

/// Runs `f` for the focused pane, then for the other one with the funnel lent to it.
unsafe fn each_pane(app: *mut App, f: unsafe fn(*mut App)) {
    f(app);
    dual::lend(app, |app| f(app));
}

/// The funnel's side.
unsafe fn side(app: *mut App) -> Option<Side> {
    dual::side_of(app, (*app).list)
}

/// The Compare column in the funnel pane's listing, after Name, and the list in Details.
unsafe fn add_column(app: *mut App) {
    let key = Own::Compare.index();
    if let Some(Source::Shell(l)) = &mut nav::cur(app).source
        && !l.columns.iter().any(|c| c.index == key)
    {
        l.columns.insert(1.min(l.columns.len()), Own::Compare.column());
        if !l.layout.is_empty() {
            l.layout.insert(1.min(l.layout.len()), (key, 0));
        }
        // Rows hold cells sized for the old columns.
        l.cells.fill(Default::default());
    }
    views::show_view(app, View::Details);
    columns_again(app);
}

/// The funnel pane without the Compare column, its rows all shown, in its own view (nothing when it has neither).
unsafe fn remove_column(app: *mut App) {
    let key = Own::Compare.index();
    if !has_column(app) {
        return;
    }
    let mut unhide = false;
    if let Some(Source::Shell(l)) = &mut nav::cur(app).source {
        l.columns.retain(|c| c.index != key);
        l.layout.retain(|c| c.0 != key);
        l.cells.fill(Default::default());
        unhide = !l.hide.is_empty();
    }
    if unhide {
        crate::list::refilter(app, |l| l.hide = Default::default());
    }
    if let Some(l) = nav::listing(app).filter(|l| !nav::is_home(l)) {
        views::show_view(
            app,
            l.presentation.view().unwrap_or_else(|| View::parse(&(*app).profile.view)),
        );
    }
    columns_again(app);
}

/// Whether the funnel pane still shows the Compare column or holds rows back for Differences only.
unsafe fn has_column(app: *mut App) -> bool {
    let key = Own::Compare.index();
    matches!(&nav::cur(app).source, Some(Source::Shell(l)) if l.columns.iter().any(|c| c.index == key) || !l.hide.is_empty())
}

unsafe fn columns_again(app: *mut App) {
    if let Some(s) = nav::source(app) {
        nav::set_columns(app, &s.columns());
        nav::apply_layout(app);
    }
    let _ = InvalidateRect(Some((*app).list), None, true);
    crate::column_layout::apply(app, (*app).list, (*app).active, false, None);
}

/// Ends the compare: the column, the tints and Differences only's hold go from both panes, which get their own views
/// back.
pub(crate) unsafe fn clear(app: *mut App) {
    end(app, true);
}

/// Ends the compare: in both panes now (`both`), or one pane per message (`on_check` 2), as at 100,000 rows with
/// Differences only on, giving a pane its rows back takes the UI thread about 80 ms.
unsafe fn end(app: *mut App, both: bool) {
    let Some(d) = (*app).dual.as_deref_mut() else {
        return remove_column(app);
    };
    let shown = d.compare.take();
    if let Some(s) = &shown {
        s.generation.fetch_add(1, Ordering::SeqCst);
        DONE.forget_where(|d| Arc::ptr_eq(&d.owner, &s.generation));
    } else if !d.compare_left {
        return;
    }
    d.compare_left = !both;
    if both {
        remove_column(app);
        if dual::on(app).is_some() {
            dual::lend(app, |app| remove_column(app));
        }
    } else {
        let _ = PostMessageW(Some((*app).hwnd), WM_COMPARE_CHECK, WPARAM(2), LPARAM(0));
    }
    if shown.is_some() {
        ui::update_status(app);
        crate::sync_dialog::compared(app);
    }
}

/// Esc in a list: a compare shown or running ends. Whether there was one.
pub(crate) unsafe fn escape(app: *mut App) -> bool {
    if !showing(app) {
        return false;
    }
    end(app, false);
    true
}

/// A list has shown a listing (`nav::show`): checked once the call is over, outside any lend.
pub(crate) unsafe fn listing_shown(app: *mut App) {
    if showing(app) {
        let _ = PostMessageW(Some((*app).hwnd), WM_COMPARE_CHECK, WPARAM(0), LPARAM(0));
    }
}

/// WM_COMPARE_CHECK: another folder in either pane clears the compare; a reload of either compares again (not while a
/// sync job runs: it compares again when it ends). `what` 1: Differences only for the other pane (`hide_same`); 2: the
/// end of a compare after Esc (`end`), the focused pane first, then the other.
pub(crate) unsafe fn on_check(app: *mut App, what: usize) {
    match what {
        1 => {
            dual::lend(app, |app| hide_here(app));
            return;
        }
        2 => {
            let Some(d) =
                (*app).dual.as_deref_mut().filter(|d| d.compare_left && d.compare.is_none())
            else {
                return;
            };
            if has_column(app) {
                remove_column(app);
                let _ = PostMessageW(Some((*app).hwnd), WM_COMPARE_CHECK, WPARAM(2), LPARAM(0));
            } else {
                d.compare_left = false;
                dual::lend(app, |app| remove_column(app));
            }
            return;
        }
        _ => {}
    }
    let Some(s) = shown(app) else { return };
    let now = [folder_on(app, Side::First), folder_on(app, Side::Second)];
    let same = now
        .iter()
        .zip(&s.roots)
        .all(|(n, r)| n.as_ref().is_some_and(|(f, _)| f.eq_ignore_ascii_case(r)));
    if !same {
        return clear(app);
    }
    let ids = [now[0].as_ref().map_or(0, |n| n.1), now[1].as_ref().map_or(0, |n| n.1)];
    if ids != s.ids && !dual::syncing() {
        s.ids = ids;
        // A reload carries the column over; one that did not (a Reset Folders reload) gets it back.
        each_pane(app, add_column);
        run(app);
    }
}

/// Compares again now (after a sync).
pub(crate) unsafe fn again(app: *mut App) {
    if showing(app) {
        run(app);
    }
}

/// Differences only: in both panes the rows that are the same in the other are held back (or all come back).
pub(crate) unsafe fn toggle_differences(app: *mut App) -> bool {
    let Some(d) = dual::on(app) else { return false };
    d.differences_only = !d.differences_only;
    hide_same(app);
    ui::update_status(app);
    true
}

/// Puts each pane's hold in step with Differences only and the result shown: the focused pane now, the other in a
/// message of its own (at 100,000 rows each pane's pass takes the UI thread about 65 ms).
unsafe fn hide_same(app: *mut App) {
    hide_here(app);
    if dual::on(app).is_some() {
        let _ = PostMessageW(Some((*app).hwnd), WM_COMPARE_CHECK, WPARAM(1), LPARAM(0));
    }
}

/// The funnel pane's hold, in step with Differences only.
unsafe fn hide_here(app: *mut App) {
    let on = dual::on(app).is_some_and(|d| d.differences_only);
    let want = match (side(app), shown(app).and_then(|s| s.found.as_ref())) {
        (Some(side), Some(f)) if on => f.same(side),
        _ => Default::default(),
    };
    if nav::listing(app)
        .is_some_and(|l| !Arc::ptr_eq(&l.hide, &want) && !(l.hide.is_empty() && want.is_empty()))
    {
        crate::list::refilter(app, |l| l.hide = want);
    }
}

/// Compare file contents: equal sizes and times are read and compared byte for byte (SHA-256). Kept in the session;
/// a compare shown runs again with it.
pub(crate) unsafe fn toggle_content(app: *mut App) -> bool {
    let on = !(*app).session.compare_content;
    (*app).session.compare_content = on;
    nav::session_changed(app);
    if let Some(s) = shown(app) {
        s.rules.by_content = on;
        run(app);
    }
    true
}

/// The Compare cell of row `item` in pane `p`: its mark's short word, or nothing.
pub(crate) unsafe fn text(
    app: *mut App,
    p: &dual::PaneRef,
    item: &rexplorer_core::item::ShellItem,
) -> String {
    mark_of(app, p, item).map_or_else(String::new, |m| tr(m.key()).to_string())
}

unsafe fn mark_of(
    app: *mut App,
    p: &dual::PaneRef,
    item: &rexplorer_core::item::ShellItem,
) -> Option<Mark> {
    let side = dual::side_of(app, p.list)?;
    shown(app)?.found.as_ref()?.mark(side, &item.file_name())
}

/// The tint of row `i` of pane `p`: none for Same rows, unmarked rows and in contrast themes.
pub(crate) unsafe fn tint(app: *mut App, p: &dual::PaneRef, i: usize) -> Option<u32> {
    if (*app).theme.contrast.is_some() || !showing(app) {
        return None;
    }
    let item = nav::listing_of(app, p.tab)?.items.get(i)?;
    let kind = match mark_of(app, p, item)? {
        Mark::Same => return None,
        Mark::OnlyHere => 0,
        Mark::NewerHere | Mark::OlderHere => 1,
        Mark::Different | Mark::Clash => 2,
    };
    theme::compare_tint(&(*app).theme, kind)
}

/// The info tip's line for row `i` of pane `p`: the mark with both sides' size and time.
pub(crate) unsafe fn tip(app: *mut App, p: &dual::PaneRef, i: usize) -> Option<String> {
    let side = dual::side_of(app, p.list)?;
    let item = nav::listing_of(app, p.tab)?.items.get(i)?;
    let found = shown(app)?.found.as_ref()?;
    let name = item.file_name();
    let pair = found.pair(side, &name)?;
    let mark = Mark::of(pair.state, side)?;
    let (here, there) = if side == Side::First {
        (&pair.first, &pair.second)
    } else {
        (&pair.second, &pair.first)
    };
    let what = |e: &Option<Entry>| match e {
        None => tr("compare.tip_none").to_string(),
        Some(e) if e.dir => trf("compare.tip_folder", &[("time", &when(e.modified))]),
        Some(e) => trf(
            "compare.tip_file",
            &[("size", &statusbar::format_size(e.size)), ("time", &when(e.modified))],
        ),
    };
    Some(trf(
        "compare.tip",
        &[("mark", &tr(mark.key())), ("here", &what(here)), ("there", &what(there))],
    ))
}

/// A FILETIME (100-ns ticks since 1601, UTC) as local `yyyy-mm-dd hh:mm:ss`.
fn when(ticks: u64) -> String {
    use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
    let ft = FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    let (mut utc, mut local) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    unsafe {
        if FileTimeToSystemTime(&ft, &mut utc).is_err()
            || SystemTimeToTzSpecificLocalTime(None, &utc, &mut local).is_err()
        {
            return String::new();
        }
    }
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        local.wYear, local.wMonth, local.wDay, local.wHour, local.wMinute, local.wSecond
    )
}

/// The status bar's compare part for the focused pane: running, or how many rows are in each state.
pub(crate) unsafe fn status(app: *mut App) -> Option<String> {
    let s = shown(app)?;
    if let Some(why) = s.failure {
        return Some(tr(why).to_string());
    }
    let Some(found) = s.found.as_ref().filter(|_| !s.running) else {
        return Some(tr("compare.running").to_string());
    };
    let side = side(app)?;
    let mut n = [0usize; 6];
    for &i in found.marks[side as usize].values() {
        if let Some(m) = found.outcome.pairs.get(i).and_then(|p| Mark::of(p.state, side)) {
            n[Mark::ALL.iter().position(|x| *x == m).unwrap_or(0)] += 1;
        }
    }
    let parts: Vec<String> = Mark::ALL
        .iter()
        .zip(n)
        .filter(|(_, k)| *k > 0)
        .map(|(m, k)| format!("{} {k}", tr(m.key())))
        .collect();
    let mut text = trf("compare.summary", &[("counts", &parts.join(", "))]);
    if !found.outcome.unread.is_empty() {
        text.push_str("  \u{b7}  ");
        text.push_str(&trf(
            "compare.unread",
            &[("n", &found.outcome.unread.len().to_string())],
        ));
    }
    Some(text)
}

/// Admission and sync validation must not depend on the deferred compare-check message.
unsafe fn panes_settled(app: *mut App) -> bool {
    [Side::First, Side::Second].into_iter().all(|side| {
        tab_on(app, side).is_some_and(|i| {
            let tabs = &(*app).tabs;
            tabs.get(i)
                .is_some_and(|tab| tab.pending == 0 && tab.loading.is_none() && !tab.dirty)
        })
    })
}

fn matching_listings(
    now: &[Option<(String, u64)>; 2],
    roots: &[String; 2],
    ids: &[u64; 2],
) -> bool {
    now.iter().zip(roots.iter().zip(ids)).all(|(entry, (root, id))| {
        entry
            .as_ref()
            .is_some_and(|(path, listing)| path.eq_ignore_ascii_case(root) && listing == id)
    })
}

/// The compared folders and the plan for direction, only if the result still
/// belongs to the visible settled listings, not to a previous pending reload.
pub(crate) unsafe fn plan<'a>(
    app: *mut App,
    direction: Direction,
) -> Option<(&'a [String; 2], &'a Plan)> {
    if crate::jobs::closing() || !panes_settled(app) {
        return None;
    }
    let now = [folder_on(app, Side::First), folder_on(app, Side::Second)];
    let s = shown(app)?;
    if !matching_listings(&now, &s.roots, &s.ids) || s.failure.is_some() {
        return None;
    }
    let f = s.found.as_ref().filter(|_| !s.running)?;
    Some((&s.roots, &f.plans[direction as usize]))
}

/// An open Sync dialog uses the same generation that its user approved;
/// a newer result appearing during dialog teardown is not an approval of it.
pub(crate) struct PlanToken {
    owner: Arc<AtomicU64>,
    generation: u64,
}

impl PlanToken {
    fn matches(&self, owner: &Arc<AtomicU64>) -> bool {
        Arc::ptr_eq(owner, &self.owner) && owner.load(Ordering::SeqCst) == self.generation
    }
}

pub(crate) unsafe fn approve_plan(app: *mut App, direction: Direction) -> Option<PlanToken> {
    let (_, p) = plan(app, direction)?;
    if p.steps.is_empty() {
        return None;
    }
    let s = shown(app)?;
    Some(PlanToken {
        owner: s.generation.clone(),
        generation: s.generation.load(Ordering::SeqCst),
    })
}

pub(crate) unsafe fn approved_steps(
    app: *mut App,
    direction: Direction,
    token: PlanToken,
) -> Option<Vec<compare::Step>> {
    let s = shown(app)?;
    if !token.matches(&s.generation) {
        return None;
    }
    let (_, p) = plan(app, direction)?;
    Some(p.steps.clone())
}

/// A settled admission failure must not leave Sync displaying "Comparing".
pub(crate) unsafe fn failure(app: *mut App) -> Option<&'static str> {
    shown(app).and_then(|s| s.failure)
}

#[cfg(test)]
#[path = "compare_view_tests.rs"]
mod tests;

//! Dual pane: two lists side by side, each showing a tab of the one tab strip.
//!
//! The focused pane is the one `App.list`, `App.active`, `App.views` and `App.view` describe, so every command that
//! follows focus works unchanged. Paths that run for one particular list (its paint, cell text and icons, its
//! thumbnails) take a `PaneRef` found from the sending window and read only that. A focus change swaps those four
//! fields with `Dual`'s (`exchange`), never while a handler is pumping messages (`App.depth`, `gate`).
//!
//! Work that puts a load into the other pane (`lend`) runs the focused-pane code with the funnel lent to that pane for
//! the call; meanwhile the window refuses pane commands, defers worker results and timers, and drops clicks on its
//! bars (`main::wndproc`), so nothing the user does lands on the lent pane.
use std::sync::atomic::{AtomicBool, Ordering};

use rexplorer_core::i18n::{tr, trf, trn};
use rexplorer_core::undo;

use super::*;

/// Which list. Never "left" or "right": the window mirrors in right-to-left languages, so the first pane is on the
/// right there. Text says "first pane" and "second pane".
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Side {
    First,
    Second,
}

impl Side {
    pub(crate) fn other(self) -> Side {
        match self {
            Side::First => Side::Second,
            Side::Second => Side::First,
        }
    }
}

/// Per-list paint state that must not be shared between two lists.
#[derive(Default)]
pub(crate) struct PaneView {
    /// The list is empty and draws placeholder rows while its tab loads (or searches with no results yet).
    pub skeleton: bool,
    /// The folder row a drag would drop into: drawn as hovered (`list::set_drop_row`).
    pub drop_row: Option<usize>,
    /// The row the item stage decided to fade, so its cells (sub-item stage) follow without asking the shell again.
    pub dim_row: Option<usize>,
}

/// The pane that is not focused, with exactly what `App` holds for the focused one. Made at the first dual-on and
/// kept until the window goes (off only hides it), so a `PaneRef` into it outlives any pump.
pub(crate) struct Dual {
    /// Dual mode is on: the second list shows.
    pub on: bool,
    /// Index in `App.tabs` of the tab the other pane shows; never equal to `App.active` while on.
    pub other: usize,
    pub list: HWND,
    pub views: views::Views,
    pub view: PaneView,
    /// Which side the focused pane is on: `App.list` is the first list when this is `First`.
    pub focused: Side,
    /// The second pane's share of the width (or height, stacked), in thousandths; 500 is half.
    pub ratio: u16,
    /// The splitter between the lists, for hit tests.
    pub split: RECT,
    /// The two panes' rectangles, first then second (window client coordinates).
    pub rects: [RECT; 2],
    /// A focus change asked for while a handler was pumping; applied when the outermost handler returns.
    pub pending: Option<Side>,
    /// The funnel is lent to the other pane (`lend`).
    pub lent: bool,
    /// Worker results that arrived while lent, posted again afterwards.
    pub deferred: Vec<(u32, usize, isize)>,
    /// The folder compare shown in both panes (compare_view.rs).
    pub compare: Option<Box<crate::compare_view::Shown>>,
    /// "Differences only": while a compare is shown, the rows it finds the same are held back in both panes.
    pub differences_only: bool,
    /// Esc ended the compare in the focused pane; the other one's column and rows wait for their own message.
    pub compare_left: bool,
    /// The last job's report and when it came: the status bar keeps it a while (`report`), as the reloads that the
    /// job's own changes start would write over it at once.
    pub report: Option<(String, std::time::Instant)>,
}

/// One list and what it shows, for paths that run for a list that may not be the focused one (custom draw,
/// dispinfo, cache hint, thumbnail and row-icon results, drop targets, loads that land).
pub(crate) struct PaneRef<'a> {
    pub list: HWND,
    pub tab: usize,
    pub views: &'a mut views::Views,
    pub view: &'a mut PaneView,
}

/// What a focus event or a command may do now.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Gate {
    /// Act on the focused pane as it is.
    Run,
    /// Move focus to the keyboard's pane first, then act.
    Swap,
    /// A handler below is pumping: remember the pane, act on nothing.
    Defer,
    /// A focus change is waiting: a pane command now would act on the wrong pane.
    Refuse,
}

/// The one rule for the three gates (a press or focus on a list, a notification from it, a command): `depth` is how
/// many handlers are running (more than one: a handler is pumping), `keyboard` the pane the keyboard or mouse is in,
/// `logical` the focused pane, `window_level` a command that acts on no pane (the palette, dual pane on or off).
pub(crate) fn gate(
    depth: u32,
    pending: Option<Side>,
    keyboard: Option<Side>,
    logical: Side,
    window_level: bool,
) -> Gate {
    if window_level {
        return Gate::Run;
    }
    if pending.is_some() {
        return Gate::Refuse;
    }
    match keyboard {
        Some(k) if k != logical && depth > 1 => Gate::Defer,
        Some(k) if k != logical => Gate::Swap,
        _ => Gate::Run,
    }
}

/// Swaps the focused pane's four fields with the other pane's.
fn exchange(
    active: &mut usize,
    list: &mut HWND,
    views: &mut views::Views,
    view: &mut PaneView,
    d: &mut Dual,
) {
    std::mem::swap(active, &mut d.other);
    std::mem::swap(list, &mut d.list);
    std::mem::swap(views, &mut d.views);
    std::mem::swap(view, &mut d.view);
    d.focused = d.focused.other();
}

unsafe fn exchange_app(app: *mut App) {
    // A header change not read yet (TIMER_COLUMNS) belongs to the pane in the funnel now: read before it changes hands,
    // so it is saved under that pane's folder (U4's view memory).
    nav::flush_columns(app);
    let a = &mut *app;
    if let Some(d) = a.dual.as_deref_mut() {
        exchange(&mut a.active, &mut a.list, &mut a.views, &mut a.view, d);
    }
}

/// Dual mode's state while it is on.
pub(crate) unsafe fn on<'a>(app: *mut App) -> Option<&'a mut Dual> {
    (*app).dual.as_deref_mut().filter(|d| d.on)
}

/// The tab the other pane shows, while dual mode is on.
pub(crate) unsafe fn other_tab(app: *mut App) -> Option<usize> {
    on(app).map(|d| d.other)
}

/// The funnel is lent to the other pane.
pub(crate) unsafe fn lent(app: *mut App) -> bool {
    (*app).dual.as_ref().is_some_and(|d| d.lent)
}

/// The focused pane.
pub(crate) unsafe fn focused<'a>(app: *mut App) -> PaneRef<'a> {
    let a = &mut *app;
    PaneRef {
        list: a.list,
        tab: a.active,
        views: &mut a.views,
        view: &mut a.view,
    }
}

/// The pane `list` belongs to; None for a window that is no shown pane's list.
pub(crate) unsafe fn pane_of<'a>(app: *mut App, list: HWND) -> Option<PaneRef<'a>> {
    if list == (*app).list {
        return Some(focused(app));
    }
    let d = on(app).filter(|d| d.list == list)?;
    Some(PaneRef {
        list: d.list,
        tab: d.other,
        views: &mut d.views,
        view: &mut d.view,
    })
}

/// The panes showing tab `t`: the focused one first (both when both show it).
pub(crate) unsafe fn panes_showing<'a>(app: *mut App, t: usize) -> Vec<PaneRef<'a>> {
    let mut v = Vec::new();
    if t == (*app).active {
        v.push(focused(app));
    }
    if let Some(d) = on(app).filter(|d| d.other == t) {
        v.push(PaneRef {
            list: d.list,
            tab: d.other,
            views: &mut d.views,
            view: &mut d.view,
        });
    }
    v
}

/// The other pane's list while dual mode is on.
pub(crate) unsafe fn other_list(app: *mut App) -> Option<HWND> {
    on(app).map(|d| d.list)
}

/// Every list and its views: the focused pane's, then the other one's while the second list exists (on or hidden).
pub(crate) unsafe fn all_views<'a>(app: *mut App) -> Vec<(HWND, &'a mut views::Views)> {
    let a = &mut *app;
    let mut v = vec![(a.list, &mut a.views)];
    if let Some(d) = a.dual.as_deref_mut() {
        v.push((d.list, &mut d.views));
    }
    v
}

/// The side `list` is on, while dual mode is on.
pub(crate) unsafe fn side_of(app: *mut App, list: HWND) -> Option<Side> {
    let d = on(app)?;
    if list == (*app).list {
        Some(d.focused)
    } else if list == d.list {
        Some(d.focused.other())
    } else {
        None
    }
}

/// The first and the second list, whichever is focused.
pub(crate) unsafe fn lists(app: *mut App) -> Option<[HWND; 2]> {
    let d = on(app)?;
    Some(if d.focused == Side::First {
        [(*app).list, d.list]
    } else {
        [d.list, (*app).list]
    })
}

/// Counts the handlers running for the main window and the lists; the outermost one, as it returns, applies a focus
/// change that waited.
pub(crate) struct Enter(*mut App);

impl Enter {
    pub(crate) unsafe fn new(app: *mut App) -> Enter {
        (*app).depth += 1;
        Enter(app)
    }
}

impl Drop for Enter {
    fn drop(&mut self) {
        let app = self.0;
        unsafe {
            if (*app).depth == 1
                && let Some(side) =
                    (*app).dual.as_deref_mut().filter(|d| !d.lent).and_then(|d| d.pending.take())
            {
                focus(app, side);
            }
            (*app).depth -= 1;
        }
    }
}

/// Makes `side` the focused pane, at once or (inside a pump) when the outermost handler returns. Whether it is
/// focused now. Single pane: only the first side is.
pub(crate) unsafe fn focus(app: *mut App, side: Side) -> bool {
    let depth = (*app).depth;
    let Some(d) = on(app) else {
        return side == Side::First;
    };
    let depth = if d.lent { depth.max(2) } else { depth };
    match gate(depth, None, Some(side), d.focused, false) {
        Gate::Run => {
            d.pending = None;
            true
        }
        Gate::Swap => {
            d.pending = None;
            swap_focus(app);
            true
        }
        Gate::Defer | Gate::Refuse => {
            d.pending = Some(side);
            false
        }
    }
}

/// Gates 1 and 2: `list` got a press, the focus or a notification of its own. Whether it is the focused list now.
pub(crate) unsafe fn focus_list(app: *mut App, list: HWND) -> bool {
    match side_of(app, list) {
        Some(side) => focus(app, side),
        None => list == (*app).list,
    }
}

/// Gate 3, at the top of a command: follows the keyboard into the other list first. False: refuse the command.
pub(crate) unsafe fn command_gate(app: *mut App, window_level: bool) -> bool {
    let depth = (*app).depth;
    let Some(d) = on(app) else { return true };
    let f = GetFocus();
    let keyboard = if f == (*app).list {
        Some(d.focused)
    } else if f == d.list {
        Some(d.focused.other())
    } else {
        None
    };
    let depth = if d.lent { depth.max(2) } else { depth };
    match gate(depth, d.pending, keyboard, d.focused, window_level) {
        Gate::Run => true,
        Gate::Swap => {
            swap_focus(app);
            true
        }
        Gate::Defer => {
            d.pending = keyboard;
            false
        }
        Gate::Refuse => false,
    }
}

/// The focus moves to the other pane: its tab becomes the active one and the window's chrome shows it. Neither list
/// reloads.
unsafe fn swap_focus(app: *mut App) {
    nav::save_view_state(app);
    // Home, Disk usage and the embedded view show in the focused pane only: the pane left shows its list.
    let a = &mut *app;
    let _ = ShowWindow(a.home, SW_HIDE);
    let _ = ShowWindow(a.usage, SW_HIDE);
    source::leave_browser(app);
    let _ = ShowWindow((*app).list, SW_SHOW);
    exchange_app(app);
    tabs::set_active((*app).strip, (*app).active);
    mark_partner(app);
    ui::layout(app);
    if let Some(Source::Browser(b)) = nav::source(app) {
        source::enter_browser(app, b);
    }
    nav::show_chrome(app);
    // The keyboard goes along when it was in the list left (a start into the second pane, a command): else the next
    // activation gives it back to that list, whose gate 1 would swap again.
    if (*app).dual.as_deref().is_some_and(|d| GetFocus() == d.list) {
        let _ = SetFocus(Some(ui::view_hwnd(app)));
    }
    nav::session_changed(app);
}

/// Runs `f` with the funnel lent to the other pane: `cur`, `source`, `App.list` and `App.views` are the other pane's
/// for the call. False (and `f` not run) in single pane, or while already lent.
pub(crate) unsafe fn lend(app: *mut App, f: impl FnOnce(*mut App)) -> bool {
    if on(app).is_none_or(|d| d.lent) {
        return false;
    }
    exchange_app(app);
    if let Some(d) = (*app).dual.as_deref_mut() {
        d.lent = true;
    }
    f(app);
    let deferred = match (*app).dual.as_deref_mut() {
        Some(d) => {
            d.lent = false;
            std::mem::take(&mut d.deferred)
        }
        None => Vec::new(),
    };
    exchange_app(app);
    for (msg, w, l) in deferred {
        let _ = PostMessageW(Some((*app).hwnd), msg, WPARAM(w), LPARAM(l));
    }
    true
}

/// A message held back while lent, posted again when the lend ends.
pub(crate) unsafe fn defer(app: *mut App, msg: u32, wparam: WPARAM, lparam: LPARAM) {
    if let Some(d) = (*app).dual.as_deref_mut() {
        d.deferred.push((msg, wparam.0, lparam.0));
    }
}

/// Tab `t` is the other pane's: the funnel is lent to it for `f`. False when it is not (or cannot be lent now).
pub(crate) unsafe fn in_other(app: *mut App, t: usize, f: impl FnOnce(*mut App)) -> bool {
    other_tab(app) == Some(t) && t != (*app).active && lend(app, f)
}

// ---- on and off ----------------------------------------------------------------------------------

/// At startup, after the first tabs: dual mode as the session left it, or with `REXPLORER_DUAL=1`. With the saved
/// tabs reopened, the other pane gets its saved tab; otherwise the next tab, or a new one on the same place.
pub(crate) unsafe fn start(app: *mut App) {
    let s = &(*app).session;
    let remembered = s.split.is_some();
    let (split, second, ratio) = (
        s.split.filter(|&t| t < (*app).tabs.len() && t != (*app).active),
        s.split_focus_second,
        s.split_ratio,
    );
    if !remembered && !std::env::var_os("REXPLORER_DUAL").is_some_and(|v| v == "1") {
        return;
    }
    if let Some(t) = split.filter(|_| second) {
        // The active tab was in the second pane: the split tab goes into the first list, the active one after it.
        let active = (*app).active;
        nav::switch_tab(app, t);
        if turn_on_with(app, Some(active)) {
            focus(app, Side::Second);
        }
    } else {
        turn_on_with(app, split);
    }
    if let Some(d) = (*app).dual.as_deref_mut() {
        d.ratio = ratio;
    }
    ui::layout(app);
}

/// Turns dual mode on or off; false when it cannot change now (a handler is pumping, the second list cannot be made).
pub(crate) unsafe fn set_on(app: *mut App, want: bool) -> bool {
    if (*app).depth > 1 || lent(app) {
        return false;
    }
    if want == on(app).is_some() {
        return true;
    }
    if want {
        turn_on_with(app, None)
    } else {
        turn_off(app)
    }
}

/// Dual mode on, the other pane showing tab `other` (None: the first tab after the active one, or a new one).
unsafe fn turn_on_with(app: *mut App, other: Option<usize>) -> bool {
    if (*app).dual.is_none() {
        let Ok(list) = ui::create_list(app, crate::ID_LIST2, false) else {
            return false;
        };
        (*app).dual = Some(Box::new(Dual {
            on: false,
            other: 0,
            list,
            views: views::Views::new((*app).views.view),
            view: PaneView::default(),
            focused: Side::First,
            ratio: 500,
            split: RECT::default(),
            rects: [RECT::default(); 2],
            pending: None,
            lent: false,
            deferred: Vec::new(),
            compare: None,
            differences_only: false,
            compare_left: false,
            report: None,
        }));
        // The second list's workers, image lists and view, made as the first's were.
        exchange_app(app);
        views::init(app);
        exchange_app(app);
    }
    let Some(list) = (*app).dual.as_ref().map(|d| d.list) else {
        return false;
    };
    theme::apply_list(list, &(*app).theme);
    ui::sync_list_style_of(app, list);
    SendMessageW(
        list,
        WM_SETFONT,
        Some(WPARAM((*app).font.0 as usize)),
        Some(LPARAM(1)),
    );
    // The first tab after the active one; with a single tab, a new one on the same place.
    let (n, active) = ((*app).tabs.len(), (*app).active);
    let other = match other
        .filter(|&t| t < n && t != active)
        .or_else(|| (1..n).map(|k| (active + k) % n).next())
    {
        Some(t) => t,
        None => {
            let target = nav::source(app).map_or_else(
                || nav::Target::Name(nav::cur(app).name.clone()),
                |s| s.location(),
            );
            // The partner must be its own tab: reuse would merge into the active
            // one and leave both panes sharing a single tab's state.
            nav::new_tab_no_reuse(app, target, false, None);
            (*app).tabs.len() - 1
        }
    };
    let Some(d) = (*app).dual.as_deref_mut() else {
        return false;
    };
    (d.other, d.on, d.focused, d.pending) = (other, true, Side::First, None);
    let _ = ShowWindow(list, SW_SHOW);
    ui::layout(app);
    show_other(app);
    mark_partner(app);
    nav::session_changed(app);
    true
}

unsafe fn turn_off(app: *mut App) -> bool {
    SYNC_STOP.store(true, Ordering::SeqCst);
    crate::compare_view::clear(app);
    let a = &mut *app;
    let Some(d) = a.dual.as_deref_mut() else {
        return true;
    };
    if d.focused == Side::Second {
        // The second pane's tab stays the active one, shown in the first list.
        nav::save_view_state(app);
        nav::flush_columns(app);
        let a = &mut *app;
        let Some(d) = a.dual.as_deref_mut() else {
            return true;
        };
        std::mem::swap(&mut a.list, &mut d.list);
        std::mem::swap(&mut a.views, &mut d.views);
        std::mem::swap(&mut a.view, &mut d.view);
        d.focused = Side::First;
        d.on = false;
        let _ = ShowWindow(d.list, SW_HIDE);
        let _ = ShowWindow((*app).list, SW_SHOW);
        ui::layout(app);
        let tab = nav::cur(app);
        let (top, selected) = (tab.top, std::mem::take(&mut tab.selected));
        nav::show(
            app,
            nav::Show::Restore {
                top,
                selected,
                columns: true,
            },
        );
        let _ = SetFocus(Some(ui::view_hwnd(app)));
    } else {
        d.on = false;
        let _ = ShowWindow(d.list, SW_HIDE);
        ui::layout(app);
    }
    let _ = rexplorer_core::access::set_name((*app).list, tr("tb.items_name"));
    mark_partner(app);
    let _ = InvalidateRect(Some((*app).hwnd), None, true);
    nav::session_changed(app);
    true
}

/// Puts the other pane's tab into its list, as a tab switch does.
pub(crate) unsafe fn show_other(app: *mut App) {
    lend(app, |app| {
        let tab = nav::cur(app);
        let (top, selected) = (tab.top, std::mem::take(&mut tab.selected));
        nav::show(
            app,
            nav::Show::Restore {
                top,
                selected,
                columns: true,
            },
        );
        if nav::cur(app).dirty {
            nav::refresh(app);
        }
    });
    name_lists(app);
}

/// The strip marks the other pane's tab.
pub(crate) unsafe fn mark_partner(app: *mut App) {
    tabs::set_partner((*app).strip, other_tab(app));
}

/// Each list's accessible name says its pane and folder, so a screen reader tells them apart.
pub(crate) unsafe fn name_lists(app: *mut App) {
    let Some(d) = on(app) else { return };
    let (focused, other) = (d.focused, d.other);
    let name = |side: Side, t: usize| {
        let pane = tr(if side == Side::First {
            "dual.first_pane"
        } else {
            "dual.second_pane"
        });
        let folder = (*app)
            .tabs
            .as_slice()
            .get(t)
            .and_then(|t| t.source.as_ref())
            .map_or_else(String::new, |s| crate::connect::redact(&s.title()));
        trf("dual.pane_name", &[("pane", &pane), ("folder", &folder)])
    };
    let _ = rexplorer_core::access::set_name((*app).list, &name(focused, (*app).active));
    let _ = rexplorer_core::access::set_name(d.list, &name(focused.other(), other));
}

// ---- commands ----------------------------------------------------------------------------------

/// The panes trade places: each list keeps its tab, view, scroll and selection, and its size; the focus stays in the
/// same list. Nothing reloads.
pub(crate) unsafe fn swap_panes(app: *mut App) -> bool {
    // First and second trade places: a compare's sides would read the wrong way round.
    crate::compare_view::clear(app);
    let Some(d) = on(app) else { return false };
    d.focused = d.focused.other();
    d.ratio = 1000 - d.ratio.clamp(100, 900);
    ui::layout(app);
    name_lists(app);
    let _ = InvalidateRect(Some((*app).hwnd), None, true);
    nav::session_changed(app);
    true
}

/// The divider dragged to (x, y), client coordinates: the second pane's share follows, each pane at least its least
/// width.
pub(crate) unsafe fn drag_to(app: *mut App, x: i32, y: i32) {
    let dpi = GetDpiForWindow((*app).hwnd) as i32;
    let (gap, min) = (
        if (*app).panes.gap > 0 {
            (*app).panes.gap
        } else {
            panes::SPLIT * dpi / 96
        },
        MIN_PANE * dpi / 96,
    );
    let Some(d) = on(app) else { return };
    let [a, b] = d.rects;
    let across = d.split.bottom - d.split.top < d.split.right - d.split.left;
    d.ratio = if across {
        ratio_at(a.top, b.bottom, gap, min, y)
    } else {
        ratio_at(a.left, b.right, gap, min, x)
    };
}

/// The second pane's share (thousandths) with the divider's middle at `at` in a span from `start` to `end`: each pane
/// keeps `min`, and the share stays within 100..=900.
fn ratio_at(start: i32, end: i32, gap: i32, min: i32, at: i32) -> u16 {
    let room = (end - start - gap).max(1);
    let first = (at - gap / 2 - start).clamp(min.min(room / 2), (room - min).max(room / 2));
    (1000 - first * 1000 / room).clamp(100, 900) as u16
}

/// Alt+F9: the focused pane takes a tenth more of the width (or height); false (a beep) when it has all it can have.
/// F6 to the other pane, and the same key widens that one: the divider's keyboard way.
pub(crate) unsafe fn widen(app: *mut App) -> bool {
    let Some(d) = on(app) else { return false };
    let r = d.ratio.clamp(100, 900) as i32;
    let r2 = if d.focused == Side::First {
        r - 100
    } else {
        r + 100
    }
    .clamp(100, 900);
    if r2 == r {
        return false;
    }
    d.ratio = r2 as u16;
    ui::layout(app);
    nav::session_changed(app);
    true
}

/// The keyboard goes to the other pane's list.
pub(crate) unsafe fn focus_other(app: *mut App) -> bool {
    let Some(d) = on(app) else { return false };
    let side = d.focused.other();
    if !focus(app, side) {
        return false;
    }
    let _ = SetFocus(Some((*app).list));
    true
}

/// The copy, move or sync job's result, in `SYNC_DONE`.
pub(crate) struct SyncDone {
    ops: Vec<undo::Op>,
    report: undo::SyncReport,
    /// A sync from the sync dialog (not a copy or move to the other pane).
    sync: bool,
}

/// WM_APP + 24..27 are this feature's (the coordinator's allotment; 1..23 and 31 are taken; 25 and 26 are
/// compare_view.rs's).
pub(crate) const WM_SYNC_DONE: u32 = WM_APP + 24;
pub(crate) static SYNC_DONE: crate::mailbox::Mailbox<Box<SyncDone>> =
    crate::mailbox::Mailbox::new();
/// A job is running: one at a time, and no undo meanwhile (its entry is recorded when it ends).
static SYNCING: AtomicBool = AtomicBool::new(false);
/// Set when the window closes or dual mode ends: the job refuses its next item.
pub(crate) static SYNC_STOP: AtomicBool = AtomicBool::new(false);

pub(crate) fn syncing() -> bool {
    SYNCING.load(Ordering::SeqCst)
}

/// A line in the status bar's left part until the next status update.
unsafe fn note(app: *mut App, text: &str) {
    statusbar::set_text((*app).status, text, &(*app).profile.name);
}

/// Shift+F5 (copy) and Shift+F7 (move): the focused pane's selection into the other pane's folder, through the
/// shell's copy engine on a job thread (its own progress, conflict and error UI); one undo entry. Refused (false,
/// the caller beeps) when the other pane is not a folder on disk or a job or an undo is running.
pub(crate) unsafe fn to_other(app: *mut App, mv: bool) -> bool {
    let Some(d) = on(app) else { return false };
    // The shell's copy engine cannot reach a server: an SFTP folder on either side copies with Copy and Paste.
    let sftp = |t: usize| matches!(nav::source_of(app, t), Some(source::Source::Sftp(_)));
    if sftp((*app).active) || sftp(d.other) {
        note(app, tr("dual.sftp"));
        return false;
    }
    if syncing() || (*app).undo.busy() {
        note(app, tr("sync.busy"));
        return false;
    }
    let into = nav::listing_of(app, d.other)
        .filter(|l| !nav::is_home(l))
        .map(|l| l.folder.parsing_name.clone())
        .filter(|p| ui::is_fs_path(p) && std::path::Path::new(p).is_dir());
    let Some(into) = into else {
        note(app, tr("dual.not_folder"));
        return false;
    };
    // Both panes on one folder (F9 with a single tab): a copy makes "- Copy" items as a paste would; a move has nowhere
    // to go.
    if mv && nav::listing(app).is_some_and(|l| l.folder.parsing_name.eq_ignore_ascii_case(&into)) {
        note(app, tr("dual.same_folder"));
        return false;
    }
    let rows = list::selected_indices((*app).list);
    let Some(paths) = list::selected_paths(app, &rows) else {
        return false;
    };
    let steps: Vec<undo::Step> = paths
        .into_iter()
        .map(|from| {
            if mv {
                undo::Step::Move {
                    from,
                    into: into.clone(),
                }
            } else {
                undo::Step::Copy {
                    from,
                    into: into.clone(),
                }
            }
        })
        .collect();
    run_job(app, steps, false)
}

/// Runs `steps` on the job thread: through the shell's copy engine (its own progress, conflict and error UI), one
/// undo entry when it ends (WM_SYNC_DONE). False (and nothing run) while a job or an undo runs.
pub(crate) unsafe fn run_job(app: *mut App, steps: Vec<undo::Step>, sync: bool) -> bool {
    if syncing() || (*app).undo.busy() {
        note(app, tr("sync.busy"));
        return false;
    }
    SYNCING.store(true, Ordering::SeqCst);
    SYNC_STOP.store(false, Ordering::SeqCst);
    let hwnd = (*app).hwnd.0 as isize;
    let running = source::job_started();
    // The copy engine's dialogs take an owner on another thread (R9); the window thread never waits on them.
    std::thread::spawn(move || {
        let _running = running;
        let _com = ComInit::sta();
        let (ops, report) = undo::run_sync(HWND(hwnd as *mut c_void), &steps, Some(&SYNC_STOP));
        if SYNC_DONE
            .post(hwnd, WM_SYNC_DONE, Box::new(SyncDone { ops, report, sync }))
            .is_err()
        {
            SYNCING.store(false, Ordering::SeqCst);
        }
    });
    true
}

/// WM_SYNC_DONE: the job's entry goes on the undo stack and its report in the status bar.
#[allow(clippy::boxed_local)] // the Box is the posted message payload
pub(crate) unsafe fn on_sync_done(app: *mut App, done: Box<SyncDone>) {
    SYNCING.store(false, Ordering::SeqCst);
    let SyncDone {
        ops,
        mut report,
        sync,
    } = *done;
    crate::tags::moved(app, &crate::tags::moves_of(&ops));
    (*app).undo.record_all(ops);
    // With Verify copies on, a copy is read back as after a Paste (a move is never checked).
    if (*app).profile.verify_copies && !report.copies.is_empty() {
        crate::verify::start(app, std::mem::take(&mut report.copies));
    }
    let n = (report.copied + report.moved) as u64;
    let mut text = if sync {
        trf(
            "sync.done",
            &[
                ("copied", &report.copied.to_string()),
                ("replaced", &report.replaced.to_string()),
            ],
        )
    } else if report.moved > 0 {
        trn("dual.moved", n)
    } else {
        trn("dual.copied", n)
    };
    if !report.failed.is_empty() {
        text.push_str("  \u{b7}  ");
        text.push_str(&trn("dual.not_done", report.failed.len() as u64));
    }
    if report.cancelled {
        text.push_str("  \u{b7}  ");
        text.push_str(tr("dual.cancelled"));
    }
    if let Some(d) = (*app).dual.as_deref_mut() {
        d.report = Some((text, std::time::Instant::now()));
    }
    // The compare reads both folders again: a sync's own changes did not start it (R13).
    crate::compare_view::again(app);
    ui::update_status(app);
}

/// The last job's report for the status bar, for 30 s after it ended.
pub(crate) unsafe fn report(app: *mut App) -> Option<String> {
    let d = (*app).dual.as_deref()?;
    d.report
        .as_ref()
        .filter(|r| r.1.elapsed() < std::time::Duration::from_secs(30))
        .map(|r| r.0.clone())
}

// ---- layout and paint ----------------------------------------------------------------------------

/// A pane's least width (96-DPI pixels): narrower than two of these and the panes stack.
const MIN_PANE: i32 = 160;

/// The height of a pane's caption strip, which holds one line of text.
fn caption_height(text_dpi: u32) -> i32 {
    26 * text_dpi as i32 / 96
}

/// Places the two lists in the list card's place `card` (side by side, or stacked when the window is too narrow for
/// two lists) under their captions; the focused list's rectangle, where Home, Disk usage and the embedded view go.
/// Single pane: `card` itself.
pub(crate) unsafe fn place(app: *mut App, card: RECT) -> RECT {
    let hwnd = (*app).hwnd;
    let Some([first_list, second_list]) = lists(app) else {
        return card;
    };
    let Some(d) = on(app) else { return card };
    let dpi = GetDpiForWindow(hwnd) as i32;
    let (gap, min) = (
        if (*app).panes.gap > 0 {
            (*app).panes.gap
        } else {
            panes::SPLIT * dpi / 96
        },
        MIN_PANE * dpi / 96,
    );
    let cap = caption_height(theme::text_dpi(dpi as u32));
    let (w, h) = (card.right - card.left, card.bottom - card.top);
    let ratio = d.ratio.clamp(100, 900) as i32;
    let (first, second, split) = if w >= 2 * min + gap {
        let fw = ((w - gap) - (w - gap) * ratio / 1000).clamp(min, w - gap - min);
        let x = card.left + fw;
        (
            RECT { right: x, ..card },
            RECT {
                left: x + gap,
                ..card
            },
            RECT {
                left: x,
                right: x + gap,
                ..card
            },
        )
    } else {
        let fh = ((h - gap) - (h - gap) * ratio / 1000).clamp(0, (h - gap).max(0));
        let y = card.top + fh;
        (
            RECT { bottom: y, ..card },
            RECT {
                top: y + gap,
                ..card
            },
            RECT {
                top: y,
                bottom: y + gap,
                ..card
            },
        )
    };
    (d.rects, d.split) = ([first, second], split);
    let body = |r: RECT| RECT {
        top: (r.top + cap).min(r.bottom),
        ..r
    };
    for (list, r) in [(first_list, body(first)), (second_list, body(second))] {
        let _ = MoveWindow(
            list,
            r.left,
            r.top,
            (r.right - r.left).max(0),
            (r.bottom - r.top).max(0),
            true,
        );
    }
    let _ = InvalidateRect(Some(hwnd), Some(&card), true);
    body(if d.focused == Side::First {
        first
    } else {
        second
    })
}

/// WM_PAINT: each pane's caption (its folder's name; the focused one bold and in the accent colour, so it never relies
/// on colour alone) and the focused list's outline.
pub(crate) unsafe fn paint(app: *mut App, dc: windows::Win32::Graphics::Gdi::HDC) {
    use windows::Win32::Graphics::Gdi::{
        CreateFontIndirectW,
        DT_END_ELLIPSIS,
        DT_NOPREFIX,
        DT_SINGLELINE,
        DT_VCENTER,
        GetObjectW,
        LOGFONTW,
        SelectObject,
        SetBkMode,
        SetTextColor,
        TRANSPARENT,
    };
    let Some(d) = on(app) else { return };
    let (focused, rects, other) = (d.focused, d.rects, d.other);
    let t = &(*app).theme;
    let dpi = GetDpiForWindow((*app).hwnd) as i32;
    let cap = caption_height(theme::text_dpi(dpi as u32));
    let font = (*app).font;
    let mut lf = LOGFONTW::default();
    GetObjectW(
        font.into(),
        size_of::<LOGFONTW>() as i32,
        Some(&mut lf as *mut _ as *mut c_void),
    );
    lf.lfWeight = 600;
    let bold = CreateFontIndirectW(&lf);
    // Contrast themes: the highlight colour, as their other focus marks.
    let accent = if t.contrast.is_some() {
        t.selection
    } else {
        theme::focus_color(t, t.background)
    };
    SetBkMode(dc, TRANSPARENT);
    for (i, side) in [Side::First, Side::Second].into_iter().enumerate() {
        let r = rects[i];
        let tab = if side == focused {
            (*app).active
        } else {
            other
        };
        let name = (*app).tabs.as_slice().get(tab).map_or_else(String::new, |t| {
            t.source.as_ref().map_or_else(
                || nav::shown_name(&t.name),
                |s| crate::connect::redact(&s.title()),
            )
        });
        let on = side == focused;
        let old = SelectObject(dc, if on { bold.into() } else { font.into() });
        SetTextColor(
            dc,
            windows::Win32::Foundation::COLORREF(if on { accent } else { t.secondary_text }),
        );
        let pad = 8 * dpi / 96;
        let mut text = RECT {
            left: r.left + pad,
            top: r.top,
            right: r.right - pad,
            bottom: r.top + cap,
        };
        theme::draw_text(
            dc,
            &name,
            &mut text,
            DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
        SelectObject(dc, old);
        if on {
            let w = (2 * dpi / 96).max(2);
            let body = RECT {
                left: r.left - w,
                top: r.top + cap - w,
                right: r.right + w,
                bottom: r.bottom + w,
            };
            theme::outline_round(dc, &body, accent, theme::card_radius(dpi as u32) + w, w);
        }
    }
    let _ = windows::Win32::Graphics::Gdi::DeleteObject(bold.into());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dual(list: isize, other: usize) -> Dual {
        Dual {
            on: true,
            other,
            list: HWND(list as *mut c_void),
            views: views::Views::new(views::View::Details),
            view: PaneView::default(),
            focused: Side::First,
            ratio: 500,
            split: RECT::default(),
            rects: [RECT::default(); 2],
            pending: None,
            lent: false,
            deferred: Vec::new(),
            compare: None,
            differences_only: false,
            compare_left: false,
            report: None,
        }
    }

    #[test]
    fn focus_swap_is_an_involution() {
        let (mut active, mut list, mut views, mut view) = (
            1usize,
            HWND(2 as *mut c_void),
            views::Views::new(views::View::Icons),
            PaneView {
                skeleton: true,
                ..Default::default()
            },
        );
        views.renew_token();
        let mut d = dual(3, 4);
        d.views.renew_token();
        let tokens = (views.token(), d.views.token());
        exchange(&mut active, &mut list, &mut views, &mut view, &mut d);
        assert_eq!(
            (
                active,
                list.0 as isize,
                d.other,
                d.list.0 as isize,
                d.focused
            ),
            (4, 3, 1, 2, Side::Second)
        );
        assert_eq!((views.token(), d.views.token()), (tokens.1, tokens.0));
        assert!(!view.skeleton && d.view.skeleton);
        exchange(&mut active, &mut list, &mut views, &mut view, &mut d);
        assert_eq!(
            (
                active,
                list.0 as isize,
                d.other,
                d.list.0 as isize,
                d.focused
            ),
            (1, 2, 4, 3, Side::First)
        );
        assert_eq!((views.token(), d.views.token()), tokens);
        assert!(view.skeleton && !d.view.skeleton);
        assert_eq!(
            (views.view, d.views.view),
            (views::View::Icons, views::View::Details)
        );
    }

    #[test]
    fn divider_follows_the_pointer_and_keeps_each_pane_its_least_width() {
        // A span of 1008 px with an 8 px gap: 1000 px to share.
        assert_eq!(ratio_at(0, 1008, 8, 160, 504), 500);
        assert_eq!(
            ratio_at(0, 1008, 8, 160, 304),
            700,
            "the first pane 300 px wide"
        );
        assert_eq!(
            ratio_at(0, 1008, 8, 160, 10),
            840,
            "the first pane keeps 160 px"
        );
        assert_eq!(
            ratio_at(0, 1008, 8, 160, 1000),
            160,
            "and so does the second"
        );
        assert_eq!(
            ratio_at(100, 1108, 8, 160, 604),
            500,
            "from the span's start"
        );
        // Too small for two least widths: halves, within 100..=900.
        assert_eq!(ratio_at(0, 208, 8, 160, 0), 500);
    }

    #[test]
    fn gate_defers_when_nested() {
        // A press in the other list from the message loop swaps now; inside a pump it waits.
        assert_eq!(
            gate(1, None, Some(Side::Second), Side::First, false),
            Gate::Swap
        );
        assert_eq!(
            gate(2, None, Some(Side::Second), Side::First, false),
            Gate::Defer
        );
        assert_eq!(
            gate(3, None, Some(Side::First), Side::First, false),
            Gate::Run
        );
        // The keyboard in neither list (the address bar, a bar): the focused pane.
        assert_eq!(gate(2, None, None, Side::Second, false), Gate::Run);
    }

    #[test]
    fn gate_refuses_pane_command_while_pending() {
        assert_eq!(
            gate(
                2,
                Some(Side::Second),
                Some(Side::Second),
                Side::First,
                false
            ),
            Gate::Refuse
        );
        assert_eq!(
            gate(2, Some(Side::Second), None, Side::First, false),
            Gate::Refuse
        );
        // A window-level command (the palette, dual pane on or off) still runs.
        assert_eq!(
            gate(2, Some(Side::Second), Some(Side::Second), Side::First, true),
            Gate::Run
        );
    }
}

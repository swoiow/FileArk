//! More > Disk usage: what takes the space below a file-system folder, drawn as a squarified treemap in the list's
//! place (window class "RexUsage"), or as a list sorted by size (Ctrl+Shift+6, the status bar's Details button;
//! Ctrl+Shift+2 or Large icons for the map again). The tab shows it as it shows search results: Back returns to the
//! folder, F5 reads it again, and the session keeps the folder (`parsing_name`), never the view.
//!
//! The walk (`rexplorer_core::usage::scan`) runs on a worker and posts batches into the control's own mailbox; the
//! tree lives in the tab's `Source::Usage`, so a tab switch keeps it and closing the tab stops the walk.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use rexplorer_core::access;
use rexplorer_core::i18n::{tr, trf};
use rexplorer_core::usage::{
    Cell,
    Dir,
    Found,
    NONE,
    Nest,
    Rect as Area,
    Tree,
    layout,
    neighbour,
    scan,
    tree_metadata_cost,
};
use windows::Win32::Foundation::COLORREF;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::Accessibility::{ROLE_SYSTEM_LIST, ROLE_SYSTEM_LISTITEM};

use super::*;
use crate::mailbox::Mailbox;
use crate::nav::{Crumb, Show, Target};

/// A batch of the walk is in BATCH (posted to the control).
const UM_BATCH: u32 = WM_APP + 0x58;
static BATCH: Mailbox<Box<Batch>> = Mailbox::new();
/// Batches arrived: lay the map out again, at most a few times a second.
const RELAYOUT_TIMER: usize = 1;
const RELAYOUT_MS: u32 = 250;
/// The palette's entry for "Disk usage": a `::` name, which the palette shows without its target.
pub(crate) const PALETTE: &str = "::rexplorer-disk-usage";
/// "Open in file list", our entry in the shell's menu of an item.
const OPEN_IN_LIST: usize = 0x3101;
/// Rows the list shows at most; the rest of the level is one "smaller items" row.
const LIST_MAX: usize = 2000;

struct Batch {
    generation: u64,
    found: Vec<Found>,
    skipped: u32,
    done: bool,
    limited: bool,
    charge: Option<UsageCharge>,
}

// Account logical tree metadata across all live Disk Usage tabs, not just
// the one worker: hidden finished tabs can retain large trees.
const USAGE_BYTES_MAX: usize = 256 << 20;
struct AggregateBudget {
    used: AtomicUsize,
    limit: usize,
}
impl AggregateBudget {
    const fn new(limit: usize) -> Self {
        Self {
            used: AtomicUsize::new(0),
            limit,
        }
    }
}
static USAGE_BUDGET: AggregateBudget = AggregateBudget::new(USAGE_BYTES_MAX);

struct UsageAllowance {
    budget: &'static AggregateBudget,
    reserved: AtomicUsize,
}
impl UsageAllowance {
    fn new(budget: &'static AggregateBudget) -> Self {
        Self {
            budget,
            reserved: AtomicUsize::new(0),
        }
    }
    fn charge(self: &Arc<Self>, bytes: usize) -> Option<UsageCharge> {
        self.budget
            .used
            .try_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                n.checked_add(bytes).filter(|&n| n <= self.budget.limit)
            })
            .ok()?;
        self.reserved.fetch_add(bytes, Ordering::Relaxed);
        Some(UsageCharge {
            allowance: self.clone(),
            bytes,
        })
    }
}
impl Drop for UsageAllowance {
    fn drop(&mut self) {
        self.budget.used.fetch_sub(*self.reserved.get_mut(), Ordering::AcqRel);
    }
}

/// A queued batch owns its reservation until its view accepts it. Retiring
/// or discarding queued rows immediately returns unused budget.
struct UsageCharge {
    allowance: Arc<UsageAllowance>,
    bytes: usize,
}
impl UsageCharge {
    fn commit(mut self) {
        self.bytes = 0;
    }
}
impl Drop for UsageCharge {
    fn drop(&mut self) {
        self.allowance.reserved.fetch_sub(self.bytes, Ordering::Relaxed);
        self.allowance.budget.used.fetch_sub(self.bytes, Ordering::AcqRel);
    }
}

/// What a tab shows in Disk usage.
pub(crate) struct UsageView {
    pub root: PathBuf,
    pub pidl: Pidl,
    pub name: String,
    pub parsing: String,
    pub editing: String,
    /// The folder's own breadcrumb.
    crumbs: Vec<Crumb>,
    pub tree: Tree,
    /// The folders zoomed into, outermost first; the map shows the last one's children (the root's when empty).
    zoom: Vec<u32>,
    /// The focused item of the level shown: a node, or NONE for its smaller items.
    focus: Option<u32>,
    /// The list instead of the map.
    list: bool,
    running: bool,
    /// Escape stopped the walk: the sizes are those read until then.
    stopped: bool,
    limited: bool,
    failed: bool,
    skipped: u32,
    pub generation: u64,
    started: Instant,
    took: Option<Duration>,
    cancel: Arc<AtomicBool>,
    _allowance: Arc<UsageAllowance>,
}

impl UsageView {
    fn level(&self) -> u32 {
        self.zoom.last().copied().unwrap_or(0)
    }

    pub fn title(&self) -> String {
        trf("usage.title", &[("name", &self.name)])
    }

    /// The folder's crumbs, "Disk usage", then the folders zoomed into (none of them a place of its own).
    fn trail(&self) -> Vec<Crumb> {
        let mut c = self.crumbs.clone();
        c.push(Crumb {
            name: tr("usage.crumb").to_string(),
            parsing: String::new(),
            pidl: None,
        });
        c.extend(self.zoom.iter().map(|&z| Crumb {
            name: self.tree.name(z).to_string(),
            parsing: String::new(),
            pidl: None,
        }));
        c
    }

    fn retire(&self) {
        self.cancel.store(true, Ordering::Release);
        BATCH.forget_where(|batch| batch.generation == self.generation);
    }

    fn stop(&mut self) {
        self.retire();
        if self.running {
            self.running = false;
            self.stopped = true;
            self.took = Some(self.started.elapsed());
        }
    }
}

impl Drop for UsageView {
    fn drop(&mut self) {
        self.retire();
    }
}

unsafe fn view<'a>(app: *mut App) -> Option<&'a mut UsageView> {
    // The control gets its font before the first tab exists.
    if app.is_null() || (*app).tabs.is_empty() {
        return None;
    }
    match &mut cur(app).source {
        Some(Source::Usage(u)) => Some(u),
        _ => None,
    }
}

/// The active tab shows Disk usage.
pub(crate) unsafe fn showing(app: *mut App) -> bool {
    view(app).is_some() && cur(app).loading.is_none()
}

/// Disk usage can start here: a file-system folder that has loaded (or Disk usage itself, read again).
pub(crate) unsafe fn can_start(app: *mut App) -> bool {
    if (*app).tabs.is_empty() {
        return false;
    }
    let tab = cur(app);
    tab.loading.is_none()
        && match &tab.source {
            Some(Source::Shell(l)) => !nav::is_home(l) && nav::is_fs_folder(&l.folder),
            Some(Source::Usage(_)) => true,
            _ => false,
        }
}

/// Shows Disk usage of the active tab's folder and starts the walk; `push` records the folder in the history (a new
/// view), else this reads the shown one again (F5), keeping the list or map choice.
pub(crate) unsafe fn start(app: *mut App, push: bool) {
    if !can_start(app) {
        return beep();
    }
    if push {
        nav::save_view_state(app);
    }
    (*app).generation += 1;
    let generation = (*app).generation;
    let t = (*app).active;
    let tab = cur(app);
    let (root, pidl, name, parsing, editing, crumbs, list) = match &tab.source {
        Some(Source::Shell(l)) => {
            let f = &l.folder;
            (
                PathBuf::from(&f.parsing_name),
                f.pidl.clone(),
                f.name.clone(),
                f.parsing_name.clone(),
                f.editing_name.clone(),
                tab.crumbs.clone(),
                false,
            )
        }
        Some(Source::Usage(u)) => (
            u.root.clone(),
            u.pidl.clone(),
            u.name.clone(),
            u.parsing.clone(),
            u.editing.clone(),
            u.crumbs.clone(),
            u.list,
        ),
        _ => return,
    };
    // A load still in flight for this tab no longer lands here, nor does a change reload.
    tab.pending = 0;
    tab.loading = None;
    tab.dirty = false;
    tab.watch = None;
    if let Some(old) = tab.source.take() {
        if push {
            let left = tab.leave(old);
            tab.back.push(left);
            tab.forward.clear();
        } else {
            // A refresh replaces this tree; retire and release its budget
            // before admitting the new root (a still-running worker may
            // briefly own its old allowance).
            drop(old);
        }
    }
    let cancel = Arc::new(AtomicBool::new(false));
    let allowance = Arc::new(UsageAllowance::new(&USAGE_BUDGET));
    let can_admit = allowance.charge(tree_metadata_cost(&name)).is_some_and(|charge| {
        charge.commit();
        true
    });
    let v = UsageView {
        tree: Tree::new(&name),
        root: root.clone(),
        pidl,
        name,
        parsing: parsing.clone(),
        editing,
        crumbs,
        zoom: Vec::new(),
        focus: None,
        list,
        running: can_admit,
        stopped: false,
        limited: !can_admit,
        failed: false,
        skipped: 0,
        generation,
        started: Instant::now(),
        took: None,
        cancel: cancel.clone(),
        _allowance: allowance.clone(),
    };
    tab.name = parsing;
    tab.crumbs = v.trail();
    tabs::set_title((*app).strip, t, &v.title());
    tab.source = Some(Source::Usage(v));
    if push {
        tab.transient_view = None;
    }
    nav::show(app, Show::Fresh(Vec::new()));
    let _ = SetFocus(Some((*app).usage));
    nav::session_changed(app);
    if !can_admit {
        crate::ui::update_status(app);
        return;
    }
    let ctl = (*app).usage.0 as isize;
    let wanted = cancel.clone();
    if crate::jobs::submit_usage(
        move || !wanted.load(Ordering::Acquire),
        move || {
            let wanted = || !crate::jobs::closing() && !cancel.load(Ordering::Acquire);
            let post = |found: Vec<Found>, skipped: u32, done: bool, limited: bool, charge| {
                let mut batch = Box::new(Batch {
                    generation,
                    found,
                    skipped,
                    done,
                    limited,
                    charge,
                });
                // Keep the exact batch until admitted or retired. Lost data
                // would break the producer's parent/node numbering.
                while wanted() && unsafe { IsWindow(Some(HWND(ctl as *mut _))) }.as_bool() {
                    match BATCH.post_bounded(ctl, UM_BATCH, batch, wanted, 8) {
                        Ok(()) => return true,
                        Err(returned) => batch = returned,
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
                false
            };
            let mut aggregate_limited = None;
            if let Some(outcome) = scan(&root, &|| !wanted(), &mut |found, skipped| {
                let bytes = found.iter().map(|f| tree_metadata_cost(&f.name)).sum();
                let Some(charge) = allowance.charge(bytes) else {
                    aggregate_limited = Some(skipped);
                    return false;
                };
                post(found, skipped, false, false, Some(charge))
            }) {
                post(Vec::new(), outcome.skipped, true, outcome.limited, None);
            } else if let Some(skipped) = aggregate_limited {
                post(Vec::new(), skipped, true, true, None);
            }
        },
    )
    .is_err()
    {
        // Admission is decided on the UI thread. It must terminally settle
        // the same generation even if show() pumped messages/changed tabs.
        let mut active = false;
        if let Some((ti, v)) =
            (*app).tabs.iter_mut().enumerate().find_map(|(i, t)| match &mut t.source {
                Some(Source::Usage(u)) if u.generation == generation => Some((i, u)),
                _ => None,
            })
        {
            v.retire();
            v.running = false;
            v.failed = true;
            v.took = Some(v.started.elapsed());
            active = ti == (*app).active;
        }
        if active {
            refresh_control(app);
            crate::ui::update_status(app);
        }
    }
}

/// The status bar's left text.
pub(crate) fn status(v: &UsageView) -> String {
    if v.failed {
        return tr("usage.status_failed").to_string();
    }
    let (items, size) = (
        v.tree.node(0).items as u64,
        crate::statusbar::format_size(v.tree.node(0).size),
    );
    let mut s = if v.running {
        trf(
            if items == 1 {
                "usage.status_running.one"
            } else {
                "usage.status_running.many"
            },
            &[("n", &items), ("size", &size)],
        )
    } else {
        let secs = format!("{:.1}", v.took.unwrap_or_default().as_secs_f64())
            .replace('.', tr("num.decimal"));
        trf(
            if items == 1 {
                "usage.status_done.one"
            } else {
                "usage.status_done.many"
            },
            &[("n", &items), ("size", &size), ("secs", &secs)],
        )
    };
    if v.limited {
        s.push_str("  ·  ");
        s.push_str(tr("usage.status_limited"));
    }
    if v.stopped {
        s.push_str("  \u{b7}  ");
        s.push_str(tr("usage.status_stopped"));
    }
    if v.skipped > 0 {
        s.push_str("  \u{b7}  ");
        s.push_str(&trf(
            if v.skipped == 1 {
                "usage.status_skipped.one"
            } else {
                "usage.status_skipped.many"
            },
            &[("n", &v.skipped)],
        ));
    }
    s
}

const CMD_VIEW_LARGE: u16 = CMD_VIEW1 + 1;
const CMD_VIEW_THUMBS: u16 = CMD_VIEW1 + 2;

/// A command while Disk usage shows: the keys and buttons that act on an item act on the focused one; the ones that
/// only mean something in the file list (selection, rename, paste, views, columns) beep. True when it was taken.
pub(crate) unsafe fn command(app: *mut App, cmd: u16) -> bool {
    if !showing(app) {
        return false;
    }
    let ours = GetFocus() == (*app).usage;
    let zoomed = view(app).is_some_and(|v| !v.zoom.is_empty());
    match cmd {
        CMD_ENTER if ours => activate_focus(app),
        CMD_ESCAPE if ours => {
            if let Some(v) = view(app) {
                v.stop();
            }
            crate::ui::update_status(app);
        }
        CMD_BACK | CMD_UP if zoomed => zoom_out(app),
        CMD_PROPERTIES => focused_verb(app, "properties"),
        CMD_DELETE => delete_focus(app, GetKeyState(VK_SHIFT.0 as i32) < 0),
        CMD_OPEN_TAB => match focused_path(app) {
            Some((p, true)) => {
                nav::new_tab(app, Target::Name(p.display().to_string()), false, None)
            }
            _ => beep(),
        },
        CMD_VIEW1 => set_list(app, true),
        CMD_VIEW_LARGE => set_list(app, false),
        CMD_SELECT_ALL | CMD_SELECT_NONE | CMD_INVERT | CMD_RENAME | CMD_CUT | CMD_COPY
        | CMD_PASTE | CMD_PASTE_SHORTCUT | CMD_NEW | CMD_NEW_FOLDER | CMD_SORT | CMD_VIEW
        | CMD_VIEW_MENU | CMD_AUTO_VIEW | CMD_VIEW_XL | CMD_VIEW_MEDIUM | CMD_VIEW_SMALL
        | CMD_VIEW_LIST | CMD_VIEW_TILES | CMD_VIEW_CONTENT | CMD_VIEW_THUMBS | CMD_FIT_COLUMNS
        | CMD_CHOOSE_DETAILS | CMD_RUN_AS | CMD_SHARE | CMD_COPY_PATH | CMD_PIN | CMD_COMPACT
        | CMD_ITEM_CHECKS => beep(),
        _ => return false,
    }
    true
}

fn beep() {
    let _ = unsafe { MessageBeep(MB_OK) };
}

unsafe fn set_list(app: *mut App, list: bool) {
    if let Some(v) = view(app) {
        v.list = list;
    }
    if let Some(s) = state((*app).usage) {
        s.scroll = 0;
        s.hover = None;
    }
    refresh_control(app);
    crate::ui::sync_view_buttons(app);
}

/// Shows the control in the list's place while the active tab shows Disk usage, and the list again otherwise.
pub(crate) unsafe fn sync(app: *mut App) {
    let (h, list) = ((*app).usage, (*app).list);
    if h.is_invalid() {
        return;
    }
    let on = view(app).is_some() && !(*app).view.skeleton;
    let focus = GetFocus();
    if on {
        let _ = ShowWindow(list, SW_HIDE);
        let _ = ShowWindow((*app).home, SW_HIDE);
        if !IsWindowVisible(h).as_bool() {
            let _ = ShowWindow(h, SW_SHOW);
        }
        refresh_control(app);
        if focus == list || focus == (*app).home {
            let _ = SetFocus(Some(h));
        }
    } else if IsWindowVisible(h).as_bool() {
        let _ = ShowWindow(h, SW_HIDE);
        if (*app).browser.is_none() && !IsWindowVisible((*app).home).as_bool() {
            let _ = ShowWindow(list, SW_SHOW);
        }
        if focus == h {
            let _ = SetFocus(Some(crate::ui::view_hwnd(app)));
        }
    }
    crate::ui::sync_view_buttons(app);
}

/// The status bar's view buttons in Disk usage: Details marks the list, Large icons the map. None elsewhere.
pub(crate) unsafe fn view_button(app: *mut App) -> Option<Option<usize>> {
    IsWindowVisible((*app).usage)
        .as_bool()
        .then(|| view(app).map(|v| if v.list { 0 } else { 1 }))
}

unsafe fn refresh_control(app: *mut App) {
    let h = (*app).usage;
    if let Some(s) = state(h) {
        relayout(h, s);
        let _ = InvalidateRect(Some(h), None, false);
        access::event(EVENT_OBJECT_REORDER, h, None);
    }
}

// ---- actions on items -------------------------------------------------------------------------

/// The focused item's path and whether it is a folder; None for the smaller items or nothing focused.
unsafe fn focused_path(app: *mut App) -> Option<(PathBuf, bool)> {
    let v = view(app)?;
    let n = v.focus.filter(|&n| n != NONE)?;
    Some((v.tree.path(&v.root, n), v.tree.get(n)?.dir))
}

unsafe fn activate_focus(app: *mut App) {
    match view(app).and_then(|v| v.focus) {
        Some(n) => activate(app, n),
        None => beep(),
    }
}

/// Click on a folder, Enter, double-click: a folder zooms in, the smaller items show as the list, a file opens as
/// the file list opens it.
unsafe fn activate(app: *mut App, node: u32) {
    let Some(v) = view(app) else { return };
    if node == NONE {
        return set_list(app, true);
    }
    let Some(n) = v.tree.get(node).copied() else {
        return;
    };
    if n.dir {
        return zoom_to(app, node);
    }
    let path = v.tree.path(&v.root, node);
    if rexplorer_core::archive::is_rar(&path) {
        return go(
            app,
            Target::Name(path.display().to_string()),
            nav::History::Push,
        );
    }
    match item_shell_menu(app, &path) {
        // The shell shows its own error UI when a file cannot be opened.
        Some(menu) => {
            let hwnd = (*app).hwnd;
            if menu.invoke_default(hwnd).is_ok()
                && crate::visits::record(crate::visits::Kind::File, &path.to_string_lossy())
            {
                SetTimer(Some(hwnd), crate::TIMER_SESSION, 2000, None);
            }
        }
        None => beep(),
    }
}

unsafe fn item_shell_menu(app: *mut App, path: &Path) -> Option<ContextMenu> {
    let h = source::hit_for_path(path)?;
    ContextMenu::for_scattered(&[(&h.pidl, &h.item)], (*app).hwnd).ok()
}

unsafe fn zoom_to(app: *mut App, node: u32) {
    let Some(v) = view(app) else { return };
    let chain = v.tree.chain(node);
    if chain.is_empty() {
        return;
    }
    v.zoom = chain[1..].to_vec();
    v.focus = None;
    after_zoom(app);
}

unsafe fn zoom_out(app: *mut App) {
    let Some(v) = view(app) else { return };
    match v.zoom.pop() {
        Some(z) => {
            v.focus = Some(z);
            after_zoom(app);
        }
        None => nav::go_back(app),
    }
}

unsafe fn after_zoom(app: *mut App) {
    if let Some(v) = view(app) {
        cur(app).crumbs = v.trail();
    }
    crate::ui::set_crumbs(app);
    let h = (*app).usage;
    if let Some(s) = state(h) {
        s.scroll = 0;
        s.hover = None;
    }
    refresh_control(app);
    if let Some(v) = view(app)
        && v.focus.is_none()
        && GetFocus() == h
        && let Some(s) = state(h)
    {
        v.focus = s.items.first().copied();
    }
    if let Some(s) = state(h) {
        let _ = InvalidateRect(Some(h), None, false);
        announce(h, s);
    }
}

unsafe fn focused_verb(app: *mut App, verb: &str) {
    let Some((path, _)) = focused_path(app) else {
        return beep();
    };
    match item_shell_menu(app, &path) {
        Some(menu) => {
            let _ = menu.invoke_verb((*app).hwnd, verb, false);
        }
        None => beep(),
    }
}

/// The focused item to the Recycle Bin (Shift: for good), as the Delete key does in the file list; the map drops it
/// once it is gone.
unsafe fn delete_focus(app: *mut App, shift: bool) {
    let Some(v) = view(app) else { return };
    let Some(n) = v.focus.filter(|&n| n != NONE) else {
        return beep();
    };
    let (generation, path) = (v.generation, v.tree.path(&v.root, n));
    delete_path(app, generation, &path, shift);
}

unsafe fn delete_path(app: *mut App, generation: u64, path: &Path, shift: bool) {
    // The shell's confirmation and progress pump messages: the view is found again by its generation afterwards.
    if let Some(menu) = item_shell_menu(app, path) {
        let _ = menu.invoke_verb((*app).hwnd, "delete", shift);
    }
    forget_if_gone(app, generation, path);
}

/// After a shell command on `path`: when it is gone from the disk, it leaves the tree of the view `generation` too.
unsafe fn forget_if_gone(app: *mut App, generation: u64, path: &Path) {
    if std::fs::symlink_metadata(path).is_ok() {
        return;
    }
    let found = (*app).tabs.iter_mut().find_map(|t| match &mut t.source {
        Some(Source::Usage(u)) if u.generation == generation => Some(u),
        _ => None,
    });
    let Some(v) = found else { return };
    let Ok(rel) = path.strip_prefix(&v.root) else {
        return;
    };
    let mut node = 0;
    for part in rel.components() {
        match v.tree.child_named(node, &part.as_os_str().to_string_lossy()) {
            Some(c) => node = c,
            None => return,
        }
    }
    if node == 0 {
        return;
    }
    v.tree.remove(node);
    if let Some(i) = v.zoom.iter().position(|&z| z == node) {
        v.zoom.truncate(i);
    }
    if v.focus == Some(node) {
        v.focus = None;
    }
    if showing(app) && view(app).is_some_and(|x| x.generation == generation) {
        after_zoom(app);
        crate::ui::update_status(app);
    }
}

/// The shell's menu for `node` at screen point `pt`, with "Open in file list" after Open.
unsafe fn item_menu(app: *mut App, node: u32, pt: POINT) {
    let Some(v) = view(app) else { return };
    if node == NONE || (*app).active_menu.is_some() {
        return beep();
    }
    let (generation, path, dir) = (
        v.generation,
        v.tree.path(&v.root, node),
        v.tree.node(node).dir,
    );
    let Some(mut menu) = item_shell_menu(app, &path) else {
        return beep();
    };
    menu.add_after_open(OPEN_IN_LIST, tr("usage.open_in_list"));
    let _op = crate::watchdog::op("context menu");
    // The menu pumps messages: everything after it works from the copies taken above.
    match list::track_menu(app, menu, &[], pt) {
        Ok(Picked::Own(OPEN_IN_LIST)) => open_in_list(app, &path, dir),
        Ok(Picked::Delete) => {
            delete_path(app, generation, &path, GetKeyState(VK_SHIFT.0 as i32) < 0)
        }
        Ok(Picked::Rename) => beep(),
        // A shell entry may have moved or deleted it.
        _ => forget_if_gone(app, generation, &path),
    }
}

/// A folder as a normal folder view; a file's folder with the file selected.
unsafe fn open_in_list(app: *mut App, path: &Path, dir: bool) {
    if dir {
        return go(
            app,
            Target::Name(path.display().to_string()),
            nav::History::Push,
        );
    }
    let Some(parent) = path.parent() else { return };
    cur(app).select_after = vec![path.display().to_string()];
    go(
        app,
        Target::Name(parent.display().to_string()),
        nav::History::Push,
    );
}

// ---- the control ------------------------------------------------------------------------------

struct State {
    app: *mut App,
    /// The map: every rectangle, parents first (client pixels).
    cells: Vec<Cell>,
    /// The level's items in order (largest first, the smaller items last): what the keys move through and screen
    /// readers list. NONE stands for the smaller items.
    items: Vec<u32>,
    /// Each item's rectangle: its map cell, or its list row (scrolled).
    rects: Vec<Area>,
    /// The smaller items: how many, how many bytes.
    rest: (u32, u64),
    /// The map cell (or list row) under the pointer.
    hover: Option<usize>,
    tracking: bool,
    /// The list's first row.
    scroll: i32,
    theme: Theme,
    /// From WM_SETFONT; not owned.
    font: HFONT,
    /// The text line's height.
    line: i32,
    tip: HWND,
    tip_text: Vec<u16>,
    typed: String,
    typed_at: u32,
    /// RELAYOUT_TIMER is armed.
    timer: bool,
    /// When a click zoomed in: the double-click it starts is not a second activation.
    zoomed_at: Option<u32>,
    acc: Option<access::Server>,
}

unsafe fn state<'a>(hwnd: HWND) -> Option<&'a mut State> {
    if hwnd.is_invalid() {
        return None;
    }
    (GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut State).as_mut()
}

pub(crate) unsafe fn create(app: *mut App, parent: HWND, id: usize) -> Result<HWND> {
    static REGISTER: std::sync::Once = std::sync::Once::new();
    let hinst: HINSTANCE = GetModuleHandleW(None)?.into();
    REGISTER.call_once(|| {
        let wc = WNDCLASSW {
            style: CS_DBLCLKS,
            lpfnWndProc: Some(wndproc),
            hInstance: hinst,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: w!("RexUsage"),
            ..Default::default()
        };
        RegisterClassW(&wc);
    });
    let st = Box::into_raw(Box::new(State {
        app,
        cells: Vec::new(),
        items: Vec::new(),
        rects: Vec::new(),
        rest: (0, 0),
        hover: None,
        tracking: false,
        scroll: 0,
        theme: Theme::light(),
        font: HFONT::default(),
        line: 16,
        tip: HWND::default(),
        tip_text: vec![0],
        typed: String::new(),
        typed_at: 0,
        timer: false,
        zoomed_at: None,
        acc: None,
    }));
    let h = CreateWindowExW(
        WINDOW_EX_STYLE(0),
        w!("RexUsage"),
        &HSTRING::from(tr("usage.window_name")),
        WS_CHILD | WS_CLIPSIBLINGS | WS_TABSTOP | WS_VSCROLL,
        0,
        0,
        0,
        0,
        Some(parent),
        Some(HMENU(id as *mut c_void)),
        Some(hinst),
        Some(st as *const c_void),
    )?;
    let style = WS_POPUP | WINDOW_STYLE(TTS_ALWAYSTIP | TTS_NOPREFIX);
    // The tip text is asked for (LPSTR_TEXTCALLBACKW, -1): TTN_GETDISPINFOW.
    if let Ok(tip) = CreateWindowExW(
        WS_EX_TOPMOST | crate::rtl::layout(),
        TOOLTIPS_CLASSW,
        PCWSTR::null(),
        style,
        0,
        0,
        0,
        0,
        Some(h),
        None,
        None,
        None,
    ) {
        let ti = TTTOOLINFOW {
            cbSize: size_of::<TTTOOLINFOW>() as u32,
            uFlags: TTF_SUBCLASS,
            hwnd: h,
            uId: 1,
            lpszText: PWSTR(-1isize as *mut u16),
            ..Default::default()
        };
        SendMessageW(
            tip,
            TTM_ADDTOOLW,
            None,
            Some(LPARAM(&ti as *const _ as isize)),
        );
        SendMessageW(tip, TTM_SETMAXTIPWIDTH, None, Some(LPARAM(600)));
        if let Some(s) = state(h) {
            s.tip = tip;
        }
    }
    Ok(h)
}

pub(crate) fn set_theme(hwnd: HWND, t: &Theme) {
    unsafe {
        if let Some(s) = state(hwnd) {
            s.theme = t.clone();
            theme::apply_scroll_control(hwnd, t, t.surface, false); // the scroll bar
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
    }
}

unsafe fn client(hwnd: HWND) -> RECT {
    let mut rc = RECT::default();
    let _ = GetClientRect(hwnd, &mut rc);
    rc
}

fn px(r: &Area) -> RECT {
    RECT {
        left: r.l.round() as i32,
        top: r.t.round() as i32,
        right: r.r.round() as i32,
        bottom: r.b.round() as i32,
    }
}

/// `v` px at 96 dpi for the window's text size.
unsafe fn sc(hwnd: HWND, v: i32) -> i32 {
    v * theme::text_dpi(GetDpiForWindow(hwnd)) as i32 / 96
}

/// The list's row (and header) height.
fn row_h(s: &State) -> i32 {
    s.line * 2
}

unsafe fn rows_shown(hwnd: HWND, s: &State) -> i32 {
    ((client(hwnd).bottom - row_h(s)) / row_h(s).max(1)).max(1)
}

/// Lays out the level shown, the map's cells or the list's rows, and keeps the focus on an item that is there.
unsafe fn relayout(hwnd: HWND, s: &mut State) {
    let dc = GetDC(Some(hwnd));
    let old = SelectObject(dc, ui_font(s).into());
    let mut tm = TEXTMETRICW::default();
    let _ = GetTextMetricsW(dc, &mut tm);
    SelectObject(dc, old);
    ReleaseDC(Some(hwnd), dc);
    s.line = tm.tmHeight.max(8);
    let rc = client(hwnd);
    let (cells, items, rects, rest) = match view(s.app) {
        None => (Vec::new(), Vec::new(), Vec::new(), (0, 0)),
        Some(v) if v.list => {
            let kids = v.tree.by_size(v.level());
            let mut items: Vec<u32> = kids.iter().take(LIST_MAX).copied().collect();
            let others = &kids[items.len()..];
            let rest = (
                others.len() as u32,
                others.iter().map(|&k| v.tree.node(k).size).sum::<u64>(),
            );
            if rest.0 > 0 {
                items.push(NONE);
            }
            let rh = row_h(s) as f64;
            let rects = (0..items.len())
                .map(|i| {
                    let y = rh + (i as f64 - s.scroll as f64) * rh;
                    Area {
                        l: 0.0,
                        t: y,
                        r: rc.right as f64,
                        b: y + rh,
                    }
                })
                .collect();
            (Vec::new(), items, rects, rest)
        }
        Some(v) => {
            let nest = Nest {
                depth: 2,
                min_inside: (s.line * 3) as f64,
                min_area: (sc(hwnd, 14) * sc(hwnd, 14)) as f64,
                header: (s.line + sc(hwnd, 4)) as f64,
                pad: sc(hwnd, 3) as f64,
                max_items: LIST_MAX,
            };
            let area = Area {
                l: 0.0,
                t: 0.0,
                r: rc.right as f64,
                b: rc.bottom as f64,
            };
            let cells = layout(&v.tree, v.level(), area, &nest);
            let top: Vec<&Cell> = cells.iter().filter(|c| c.depth == 0).collect();
            let rest = top.iter().find(|c| c.node == NONE).map_or((0, 0), |c| c.rest);
            let items = top.iter().map(|c| c.node).collect();
            let rects = top.iter().map(|c| c.rect).collect();
            (cells, items, rects, rest)
        }
    };
    (s.cells, s.items, s.rects, s.rest) = (cells, items, rects, rest);
    // The focus stays on an item that is there; with the keyboard here, one item always has it.
    if let Some(v) = view(s.app)
        && (v.focus.is_some_and(|f| !s.items.contains(&f))
            || (v.focus.is_none() && GetFocus() == hwnd))
    {
        v.focus = s.items.first().copied();
    }
    sync_scroll(hwnd, s);
}

unsafe fn sync_scroll(hwnd: HWND, s: &mut State) {
    let list = view(s.app).is_some_and(|v| v.list);
    let page = rows_shown(hwnd, s);
    let n = if list { s.items.len() as i32 } else { 0 };
    s.scroll = s.scroll.clamp(0, (n - page).max(0));
    let si = SCROLLINFO {
        cbSize: size_of::<SCROLLINFO>() as u32,
        fMask: SIF_ALL,
        nMin: 0,
        nMax: (n - 1).max(0),
        nPage: page as u32,
        nPos: s.scroll,
        nTrackPos: 0,
    };
    SetScrollInfo(hwnd, SB_VERT, &si, true);
}

unsafe fn scroll_to(hwnd: HWND, s: &mut State, top: i32) {
    if top != s.scroll {
        s.scroll = top;
        relayout(hwnd, s);
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}

/// Item index of the focus.
unsafe fn focus_index(s: &State) -> Option<usize> {
    let f = view(s.app)?.focus?;
    s.items.iter().position(|&i| i == f)
}

unsafe fn set_focus_item(hwnd: HWND, s: &mut State, i: usize) {
    let Some(&node) = s.items.get(i) else { return };
    if let Some(v) = view(s.app) {
        v.focus = Some(node);
    }
    if view(s.app).is_some_and(|v| v.list) {
        let (page, i) = (rows_shown(hwnd, s), i as i32);
        if i < s.scroll {
            scroll_to(hwnd, s, i);
        } else if i >= s.scroll + page {
            scroll_to(hwnd, s, i - page + 1);
        }
    }
    let _ = InvalidateRect(Some(hwnd), None, false);
    announce(hwnd, s);
}

unsafe fn announce(hwnd: HWND, s: &State) {
    if GetFocus() == hwnd
        && let Some(i) = focus_index(s)
    {
        access::event(EVENT_OBJECT_FOCUS, hwnd, Some(i));
        access::event(EVENT_OBJECT_SELECTION, hwnd, Some(i));
    }
}

/// What lies at client point (x, y): the deepest map cell (an index into `cells`), or the list row (an item index).
unsafe fn hit(s: &State, x: i32, y: i32) -> Option<usize> {
    let (x, y) = (x as f64, y as f64);
    let inside = |r: &Area| x >= r.l && x < r.r && y >= r.t && y < r.b;
    if view(s.app).is_some_and(|v| v.list) {
        return s.rects.iter().position(|r| r.t >= row_h(s) as f64 - 0.5 && inside(r));
    }
    s.cells.iter().rposition(|c| inside(&c.rect))
}

/// The level's item a map cell lies in.
fn top_item(s: &State, cell: usize) -> Option<usize> {
    let c = s.cells.get(cell)?;
    let inside = |p: &Cell| {
        p.depth == 0
            && p.rect.l <= c.rect.l
            && p.rect.r >= c.rect.r
            && p.rect.t <= c.rect.t
            && p.rect.b >= c.rect.b
    };
    let top = if c.depth == 0 {
        cell
    } else {
        s.cells[..cell].iter().rposition(inside)?
    };
    s.items.iter().position(|&i| i == s.cells[top].node)
}

/// The node at a hit (a cell or a row); NONE for the smaller items.
fn hit_node(s: &State, list: bool, h: usize) -> Option<u32> {
    if list {
        s.items.get(h).copied()
    } else {
        s.cells.get(h).map(|c| c.node)
    }
}

fn share(part: u64, whole: u64) -> String {
    let pct = if whole == 0 {
        0.0
    } else {
        part as f64 * 100.0 / whole as f64
    };
    format!("{pct:.1} %").replace('.', tr("num.decimal"))
}

fn rest_name(n: u32) -> String {
    trf(
        if n == 1 {
            "usage.rest.one"
        } else {
            "usage.rest.many"
        },
        &[("n", &n)],
    )
}

fn items_text(n: u32) -> String {
    let n = n as u64;
    trf(
        if n == 1 {
            "usage.items.one"
        } else {
            "usage.items.many"
        },
        &[("n", &n)],
    )
}

/// An item's words for screen readers: name, size and share as its name; kind and count as its description.
fn words(v: &UsageView, rest: (u32, u64), node: u32, parent: u32) -> (String, String) {
    let whole = v.tree.node(parent).size;
    if node == NONE {
        return (
            format!(
                "{}, {}, {}",
                rest_name(rest.0),
                crate::statusbar::format_size(rest.1),
                share(rest.1, whole)
            ),
            String::new(),
        );
    }
    let n = v.tree.node(node);
    let name = format!(
        "{}, {}, {}",
        v.tree.name(node),
        crate::statusbar::format_size(n.size),
        share(n.size, whole)
    );
    let desc = if n.dir {
        format!("{}, {}", tr("usage.folder"), items_text(n.items))
    } else {
        tr("usage.file").to_string()
    };
    (name, desc)
}

/// The hovered rectangle's tip: its full path, its size and share of its folder, its item count.
unsafe fn tip_for(s: &State, h: usize) -> String {
    let Some(v) = view(s.app) else {
        return String::new();
    };
    let Some(node) = hit_node(s, v.list, h) else {
        return String::new();
    };
    let parent = if v.list { v.level() } else { s.cells[h].parent };
    if node == NONE {
        let rest = if v.list { s.rest } else { s.cells[h].rest };
        return words(v, rest, node, parent).0;
    }
    let n = v.tree.node(node);
    let size = crate::statusbar::format_size(n.size);
    let mut lines = vec![v.tree.path(&v.root, node).display().to_string()];
    lines.push(trf(
        "usage.tip_size",
        &[
            ("size", &size),
            ("share", &share(n.size, v.tree.node(parent).size)),
            ("parent", &v.tree.name(parent)),
        ],
    ));
    if n.dir {
        lines.push(items_text(n.items));
    }
    lines.join("\r\n")
}

unsafe fn acc_tree(hwnd: HWND, s: &State, t: &mut access::Tree) {
    t.name = tr("usage.window_name").into();
    t.role = ROLE_SYSTEM_LIST;
    t.focusable = true;
    t.focus = focus_index(s);
    let Some(v) = view(s.app) else { return };
    let (level, rc) = (v.level(), client(hwnd));
    for (i, &node) in s.items.iter().enumerate() {
        let (name, description) = words(v, s.rest, node, level);
        let r = px(&s.rects[i]);
        let off = r.bottom <= 0 || r.top >= rc.bottom;
        let on = Some(i) == t.focus;
        t.items.push(access::Item {
            name,
            description,
            role: ROLE_SYSTEM_LISTITEM,
            // The server adds focusable and focused (`t.focus`).
            state: STATE_SYSTEM_SELECTABLE
                | if on { STATE_SYSTEM_SELECTED } else { 0 }
                | if off { STATE_SYSTEM_OFFSCREEN.0 } else { 0 },
            rect: r,
            action: tr("tb.action_open"),
            ..Default::default()
        });
    }
}

unsafe fn ui_font(s: &State) -> HFONT {
    if s.font.is_invalid() {
        HFONT(GetStockObject(DEFAULT_GUI_FONT).0)
    } else {
        s.font
    }
}

unsafe fn text(dc: HDC, s: &str, r: RECT, flags: DRAW_TEXT_FORMAT) {
    if s.is_empty() || r.right <= r.left || r.bottom <= r.top {
        return;
    }
    let mut w: Vec<u16> = s.encode_utf16().collect();
    let mut r = r;
    let f = crate::rtl::text(dc, &w, flags | DT_NOPREFIX);
    DrawTextW(dc, &mut w, &mut r, f);
}

unsafe fn fill(dc: HDC, r: &RECT, color: u32) {
    let b = CreateSolidBrush(COLORREF(color));
    FillRect(dc, r, b);
    let _ = DeleteObject(b.into());
}

unsafe fn frame(dc: HDC, r: &RECT, color: u32) {
    let b = CreateSolidBrush(COLORREF(color));
    FrameRect(dc, r, b);
    let _ = DeleteObject(b.into());
}

unsafe fn paint(hwnd: HWND, s: &mut State) {
    let mut ps = PAINTSTRUCT::default();
    let wdc = BeginPaint(hwnd, &mut ps);
    let rc = client(hwnd);
    let (cw, ch) = (rc.right.max(1), rc.bottom.max(1));
    let dc = CreateCompatibleDC(Some(wdc));
    let bmp = CreateCompatibleBitmap(wdc, cw, ch);
    let old_bmp = SelectObject(dc, bmp.into());
    crate::rtl::match_dc(dc, wdc);
    let t = s.theme.clone();
    fill(dc, &rc, t.surface);
    SetBkMode(dc, TRANSPARENT);
    let old_font = SelectObject(dc, ui_font(s).into());
    let focused = GetFocus() == hwnd;
    if let Some(v) = view(s.app) {
        if s.items.is_empty() {
            SetTextColor(dc, COLORREF(t.secondary_text));
            text(
                dc,
                tr(if v.running {
                    "usage.reading"
                } else {
                    "usage.empty"
                }),
                rc,
                DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_END_ELLIPSIS,
            );
        } else if v.list {
            paint_list(hwnd, dc, s, v, &t, focused);
        } else {
            paint_map(hwnd, dc, s, v, &t, focused);
        }
    }
    SelectObject(dc, old_font);
    let _ = BitBlt(wdc, 0, 0, cw, ch, Some(dc), 0, 0, SRCCOPY);
    SelectObject(dc, old_bmp);
    let _ = DeleteObject(bmp.into());
    let _ = DeleteDC(dc);
    let _ = EndPaint(hwnd, &ps);
}

unsafe fn paint_map(hwnd: HWND, dc: HDC, s: &State, v: &UsageView, t: &Theme, focused: bool) {
    let one = DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS;
    let (pad, line) = (sc(hwnd, 4), s.line);
    let contrast = t.contrast;
    let border = if contrast.is_some() {
        t.text
    } else {
        theme::blend(t.surface, t.text, 0.35)
    };
    for c in &s.cells {
        let r = px(&c.rect);
        if r.right - r.left < 1 || r.bottom - r.top < 1 {
            continue;
        }
        let d = c.depth as f32;
        let rest = c.node == NONE;
        let dir = !rest && v.tree.node(c.node).dir;
        // Depth and kind change the shade; the borders, folder headers, hatching and labels carry the structure.
        let shade = match (contrast.is_some(), rest, dir) {
            (true, _, _) => t.surface,
            (false, true, _) => theme::blend(t.surface, t.secondary_text, 0.10),
            (false, false, true) => theme::blend(t.surface, t.accent, 0.10 + 0.08 * d),
            (false, false, false) => theme::blend(t.surface, t.text, 0.04 + 0.04 * d),
        };
        fill(dc, &r, shade);
        if rest {
            let hatch = CreateHatchBrush(
                HS_BDIAGONAL,
                COLORREF(contrast.map_or(theme::blend(t.surface, t.text, 0.25), |c| c.gray)),
            );
            FillRect(dc, &r, hatch);
            let _ = DeleteObject(hatch.into());
        }
        let nested =
            dir && c.depth < 2 && r.right - r.left >= line * 3 && r.bottom - r.top >= line * 3;
        if nested && contrast.is_none() {
            fill(
                dc,
                &RECT {
                    bottom: (r.top + line + pad).min(r.bottom),
                    ..r
                },
                theme::blend(t.surface, t.accent, 0.22 + 0.08 * d),
            );
        }
        frame(dc, &r, border);
        // A label where it fits: the name, and the size under it (after it in a folder's header or a low box).
        if r.right - r.left >= sc(hwnd, 28) && r.bottom - r.top >= line + 2 {
            let (name, size) = if rest {
                (rest_name(c.rest.0), crate::statusbar::format_size(c.rest.1))
            } else {
                (
                    v.tree.name(c.node).to_string(),
                    crate::statusbar::format_size(v.tree.node(c.node).size),
                )
            };
            SetTextColor(dc, COLORREF(t.text));
            let first = RECT {
                left: r.left + pad,
                top: r.top + 1,
                right: r.right - pad,
                bottom: r.top + line + pad,
            };
            if nested || r.bottom - r.top < 2 * line + pad {
                text(dc, &format!("{name}  {size}"), first, one);
            } else {
                text(dc, &name, first, one);
                SetTextColor(dc, COLORREF(t.secondary_text));
                text(
                    dc,
                    &size,
                    RECT {
                        top: first.bottom - pad / 2,
                        bottom: first.bottom + line,
                        ..first
                    },
                    one,
                );
            }
        }
    }
    if let Some(r) = s.hover.and_then(|h| s.cells.get(h)).map(|c| px(&c.rect)) {
        let width = (GetDpiForWindow(hwnd) as i32 / 96).max(1);
        theme::outline_round(
            dc,
            &r,
            contrast.map_or(theme::blend(t.surface, t.text, 0.7), |c| c.hot),
            0,
            width,
        );
    }
    if let Some(i) = focus_index(s) {
        let r = px(&s.rects[i]);
        // Thick while the map has the keyboard, thin otherwise, so the place is kept in sight.
        let w = if focused { sc(hwnd, 3).max(2) } else { 1 };
        theme::outline_round(
            dc,
            &r,
            if contrast.is_some() {
                t.selection
            } else {
                t.accent
            },
            0,
            w,
        );
        if focused {
            SetTextColor(dc, COLORREF(t.text));
            SetBkColor(dc, COLORREF(t.surface));
            let _ = DrawFocusRect(
                dc,
                &RECT {
                    left: r.left + w + 1,
                    top: r.top + w + 1,
                    right: r.right - w - 1,
                    bottom: r.bottom - w - 1,
                },
            );
        }
    }
}

/// The list's columns (name, size, share with a bar, items): their left edges as fractions of the width.
const COLS: [f64; 4] = [0.0, 0.46, 0.62, 0.82];

unsafe fn paint_list(hwnd: HWND, dc: HDC, s: &State, v: &UsageView, t: &Theme, focused: bool) {
    let one = DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS;
    let rc = client(hwnd);
    let (pad, rh) = (sc(hwnd, 8), row_h(s));
    let w = rc.right as f64;
    let col = |i: usize, r: &RECT| RECT {
        left: (w * COLS[i]) as i32 + pad,
        right: COLS.get(i + 1).map_or(r.right, |&x| (w * x) as i32) - pad,
        ..*r
    };
    let header = RECT {
        left: 0,
        top: 0,
        right: rc.right,
        bottom: rh,
    };
    SetTextColor(dc, COLORREF(t.secondary_text));
    for (i, key) in ["col.name", "col.size", "usage.col_share", "usage.col_items"]
        .into_iter()
        .enumerate()
    {
        text(
            dc,
            tr(key),
            col(i, &header),
            one | if i == 0 { DT_LEFT } else { DT_RIGHT },
        );
    }
    fill(
        dc,
        &RECT {
            top: rh - 1,
            ..header
        },
        theme::blend(t.surface, t.text, 0.2),
    );
    let whole = v.tree.node(v.level()).size;
    let fi = focus_index(s);
    for (i, &node) in s.items.iter().enumerate() {
        let r = px(&s.rects[i]);
        if r.top < rh || r.top >= rc.bottom {
            continue;
        }
        let picked = fi == Some(i);
        if picked {
            fill(
                dc,
                &r,
                if focused || t.contrast.is_some() {
                    t.selection
                } else {
                    theme::blend(t.selection, t.surface, 0.4)
                },
            );
        } else if s.hover == Some(i) {
            fill(dc, &r, theme::hover(t));
            theme::hot_outline(dc, &r, t, 0, GetDpiForWindow(hwnd));
        }
        let ink = |c: u32| if picked { theme::on_selection(t, c) } else { c };
        let (name, bytes, items) = if node == NONE {
            (rest_name(s.rest.0), s.rest.1, String::new())
        } else {
            let n = v.tree.node(node);
            // A folder ends in "\": the kind shows without colour.
            let shown = if n.dir {
                format!("{}\\", v.tree.name(node))
            } else {
                v.tree.name(node).to_string()
            };
            (
                shown,
                n.size,
                if n.dir {
                    n.items.to_string()
                } else {
                    String::new()
                },
            )
        };
        SetTextColor(dc, COLORREF(ink(t.text)));
        text(dc, &name, col(0, &r), one);
        text(
            dc,
            &crate::statusbar::format_size(bytes),
            col(1, &r),
            one | DT_RIGHT,
        );
        let sh = col(2, &r);
        let bar_w = ((sh.right - sh.left) as f64
            * if whole == 0 {
                0.0
            } else {
                bytes as f64 / whole as f64
            }) as i32;
        let bar = RECT {
            left: sh.left,
            right: sh.left + bar_w.max(0),
            top: r.top + rh / 3,
            bottom: r.bottom - rh / 3,
        };
        fill(
            dc,
            &bar,
            if t.contrast.is_some() {
                ink(t.text)
            } else {
                theme::blend(t.surface, t.accent, 0.45)
            },
        );
        SetTextColor(dc, COLORREF(ink(t.secondary_text)));
        text(dc, &share(bytes, whole), sh, one | DT_RIGHT);
        text(dc, &items, col(3, &r), one | DT_RIGHT);
        if picked && focused {
            if t.contrast.is_some() {
                SetTextColor(dc, COLORREF(t.text));
                SetBkColor(dc, COLORREF(t.surface));
                let _ = DrawFocusRect(dc, &r);
            } else {
                theme::focus_ring(
                    dc,
                    &r,
                    t,
                    t.selection,
                    theme::pill_radius(GetDpiForWindow(hwnd)),
                    GetDpiForWindow(hwnd),
                );
            }
        }
    }
}

unsafe fn key_down(hwnd: HWND, s: &mut State, key: VIRTUAL_KEY) -> bool {
    let app = s.app;
    let Some(v) = view(app) else { return false };
    let list = v.list;
    let n = s.items.len();
    let at = focus_index(s);
    let next = match crate::rtl::key(key) {
        VK_BACK => {
            zoom_out(app);
            return true;
        }
        VK_DELETE => {
            delete_focus(app, GetKeyState(VK_SHIFT.0 as i32) < 0);
            return true;
        }
        _ if n == 0 => return false,
        VK_HOME => Some(0),
        VK_END => Some(n - 1),
        VK_PRIOR if list => Some(at.unwrap_or(0).saturating_sub(rows_shown(hwnd, s) as usize)),
        VK_NEXT if list => Some((at.unwrap_or(0) + rows_shown(hwnd, s) as usize).min(n - 1)),
        VK_UP if list => Some(at.map_or(0, |i| i.saturating_sub(1))),
        VK_DOWN if list => Some(at.map_or(0, |i| (i + 1).min(n - 1))),
        k @ (VK_LEFT | VK_RIGHT | VK_UP | VK_DOWN) if !list => {
            let dir = match k {
                VK_LEFT => Dir::Left,
                VK_RIGHT => Dir::Right,
                VK_UP => Dir::Up,
                _ => Dir::Down,
            };
            Some(at.map_or(0, |i| neighbour(&s.rects, i, dir).unwrap_or(i)))
        }
        _ => return false,
    };
    if let Some(i) = next {
        set_focus_item(hwnd, s, i);
    }
    true
}

unsafe fn on_hover(hwnd: HWND, s: &mut State, h: Option<usize>) {
    if s.hover == h {
        return;
    }
    s.hover = h;
    let _ = InvalidateRect(Some(hwnd), None, false);
    if s.tip.is_invalid() {
        return;
    }
    // The tool is the hovered rectangle: moving onto another starts that one's tip.
    let list = view(s.app).is_some_and(|v| v.list);
    let r = h
        .and_then(|h| {
            if list {
                s.rects.get(h)
            } else {
                s.cells.get(h).map(|c| &c.rect)
            }
        })
        .map(px)
        .unwrap_or_default();
    SendMessageW(s.tip, TTM_POP, None, None);
    let ti = TTTOOLINFOW {
        cbSize: size_of::<TTTOOLINFOW>() as u32,
        hwnd,
        uId: 1,
        rect: r,
        ..Default::default()
    };
    SendMessageW(
        s.tip,
        TTM_NEWTOOLRECTW,
        None,
        Some(LPARAM(&ti as *const _ as isize)),
    );
}

fn point(lparam: LPARAM) -> (i32, i32) {
    (
        (lparam.0 & 0xFFFF) as i16 as i32,
        ((lparam.0 >> 16) & 0xFFFF) as i16 as i32,
    )
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_NCCREATE {
        let cs = &*(lparam.0 as *const CREATESTRUCTW);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    if msg == WM_NCDESTROY {
        let p = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) as *mut State;
        if !p.is_null() {
            drop(Box::from_raw(p));
        }
        BATCH.forget(hwnd);
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let Some(s) = state(hwnd) else {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    };
    let app = s.app;
    match msg {
        WM_ERASEBKGND => return LRESULT(1),
        WM_SETFONT => {
            s.font = HFONT(wparam.0 as *mut c_void);
            if !s.tip.is_invalid() {
                SendMessageW(s.tip, WM_SETFONT, Some(wparam), Some(LPARAM(0)));
            }
            relayout(hwnd, s);
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
        WM_SIZE | WM_DPICHANGED_AFTERPARENT => {
            relayout(hwnd, s);
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
        WM_PAINT => paint(hwnd, s),
        WM_GETOBJECT if access::is_client(lparam) => {
            return s.acc.get_or_insert_with(|| access::Server::new(hwnd)).answer(wparam);
        }
        access::WM_ACC_ITEMS if access::own_send(hwnd, msg, lparam) => {
            acc_tree(hwnd, s, &mut *(lparam.0 as *mut access::Tree));
            return LRESULT(1);
        }
        access::WM_ACC_INVOKE => {
            if let Some(&node) = s.items.get(wparam.0) {
                activate(app, node);
            }
        }
        UM_BATCH => {
            let Some(b) = BATCH.take(hwnd) else {
                return LRESULT(0);
            };
            let found = (*app).tabs.iter_mut().enumerate().find_map(|(i, t)| match &mut t.source {
                Some(Source::Usage(u)) if u.generation == b.generation => Some((i, u)),
                _ => None,
            });
            let Some((ti, v)) = found else {
                return LRESULT(0);
            };
            if !v.running {
                return LRESULT(0);
            }
            for f in b.found {
                v.tree.add(f.parent, &f.name, f.size, f.dir);
            }
            if let Some(charge) = b.charge {
                charge.commit();
            }
            v.skipped = b.skipped;
            if b.done {
                v.limited = b.limited;
                v.running = false;
                v.took = Some(v.started.elapsed());
            }
            if ti == (*app).active {
                if b.done {
                    let _ = KillTimer(Some(hwnd), RELAYOUT_TIMER);
                    s.timer = false;
                    refresh_control(app);
                    crate::ui::update_status(app);
                } else if !s.timer {
                    s.timer = true;
                    SetTimer(Some(hwnd), RELAYOUT_TIMER, RELAYOUT_MS, None);
                }
            }
        }
        WM_TIMER if wparam.0 == RELAYOUT_TIMER => {
            let _ = KillTimer(Some(hwnd), RELAYOUT_TIMER);
            s.timer = false;
            if IsWindowVisible(hwnd).as_bool() {
                refresh_control(app);
                crate::ui::update_status(app);
            }
        }
        WM_VSCROLL => {
            let page = rows_shown(hwnd, s);
            let mut si = SCROLLINFO {
                cbSize: size_of::<SCROLLINFO>() as u32,
                fMask: SIF_TRACKPOS,
                ..Default::default()
            };
            let _ = GetScrollInfo(hwnd, SB_VERT, &mut si);
            let top = match SCROLLBAR_COMMAND((wparam.0 & 0xFFFF) as i32) {
                SB_LINEUP => s.scroll - 1,
                SB_LINEDOWN => s.scroll + 1,
                SB_PAGEUP => s.scroll - page,
                SB_PAGEDOWN => s.scroll + page,
                SB_THUMBTRACK | SB_THUMBPOSITION => si.nTrackPos,
                SB_TOP => 0,
                SB_BOTTOM => i32::MAX / 2,
                _ => s.scroll,
            };
            scroll_to(hwnd, s, top);
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) & 0xFFFF) as i16 as i32;
            scroll_to(hwnd, s, s.scroll - delta * 3 / 120);
        }
        WM_MOUSEMOVE => {
            if !s.tracking {
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                s.tracking = TrackMouseEvent(&mut tme).is_ok();
            }
            let (x, y) = point(lparam);
            let h = hit(s, x, y);
            on_hover(hwnd, s, h);
        }
        WM_MOUSELEAVE => {
            s.tracking = false;
            on_hover(hwnd, s, None);
        }
        WM_LBUTTONDOWN => {
            let _ = SetFocus(Some(hwnd));
            let Some(v) = view(app) else {
                return LRESULT(0);
            };
            let list = v.list;
            let (x, y) = point(lparam);
            let Some(h) = hit(s, x, y) else {
                return LRESULT(0);
            };
            match hit_node(s, list, h) {
                // A click on a folder of the map zooms into it.
                Some(n) if !list && n != NONE && v.tree.node(n).dir => {
                    s.zoomed_at = Some(GetMessageTime() as u32);
                    zoom_to(app, n);
                }
                _ => {
                    if let Some(i) = if list { Some(h) } else { top_item(s, h) } {
                        set_focus_item(hwnd, s, i);
                    }
                }
            }
        }
        WM_LBUTTONDBLCLK => {
            let now = GetMessageTime() as u32;
            if s.zoomed_at
                .take()
                .is_some_and(|at| now.wrapping_sub(at) <= GetDoubleClickTime())
            {
                return LRESULT(0);
            }
            let list = view(app).is_some_and(|v| v.list);
            let (x, y) = point(lparam);
            if let Some(n) = hit(s, x, y).and_then(|h| hit_node(s, list, h)) {
                activate(app, n);
            }
        }
        WM_CONTEXTMENU => {
            let list = view(app).is_some_and(|v| v.list);
            let (node, pt) = if lparam.0 == -1 {
                // The keyboard: the focused item, at its middle.
                let Some(i) = focus_index(s) else {
                    return LRESULT(0);
                };
                let r = px(&s.rects[i]);
                let mut pt = POINT {
                    x: (r.left + r.right) / 2,
                    y: ((r.top + r.bottom) / 2).max(0),
                };
                let _ = ClientToScreen(hwnd, &mut pt);
                (s.items[i], pt)
            } else {
                let (x, y) = point(lparam);
                let mut local = POINT { x, y };
                let _ = ScreenToClient(hwnd, &mut local);
                match hit(s, local.x, local.y).and_then(|h| hit_node(s, list, h)) {
                    Some(n) => (n, POINT { x, y }),
                    None => return LRESULT(0),
                }
            };
            item_menu(app, node, pt);
        }
        WM_KEYDOWN => {
            if !key_down(hwnd, s, VIRTUAL_KEY(wparam.0 as u16)) {
                return DefWindowProcW(hwnd, msg, wparam, lparam);
            }
        }
        WM_CHAR => {
            let now = GetMessageTime() as u32;
            let (typed, needle) = crate::list::type_ahead(
                &s.typed,
                s.typed_at,
                now,
                char::from_u32(wparam.0 as u32).unwrap_or('\0'),
            );
            if !needle.is_empty()
                && let Some(v) = view(app)
            {
                s.typed = typed;
                s.typed_at = now;
                let at = focus_index(s);
                let start = if needle.chars().count() == 1 {
                    at.map_or(0, |f| f + 1)
                } else {
                    at.unwrap_or(0)
                };
                let found = crate::list::find_prefix(s.items.len(), start, true, &needle, |i| {
                    s.items
                        .get(i)
                        .filter(|&&n| n != NONE)
                        .map(|&n| v.tree.name(n).to_string())
                        .unwrap_or_default()
                });
                if let Some(i) = found {
                    set_focus_item(hwnd, s, i);
                }
            }
        }
        WM_SETFOCUS | WM_KILLFOCUS => {
            if msg == WM_SETFOCUS
                && let Some(v) = view(app)
                && v.focus.is_none()
            {
                v.focus = s.items.first().copied();
            }
            let _ = InvalidateRect(Some(hwnd), None, false);
            if msg == WM_SETFOCUS {
                announce(hwnd, s);
            }
        }
        WM_NOTIFY => {
            let hdr = &*(lparam.0 as *const NMHDR);
            if hdr.hwndFrom == s.tip && hdr.code == TTN_GETDISPINFOW {
                let text = s.hover.map(|h| tip_for(s, h)).unwrap_or_default();
                s.tip_text = text.encode_utf16().chain(std::iter::once(0)).collect();
                let di = &mut *(lparam.0 as *mut NMTTDISPINFOW);
                di.lpszText = PWSTR(s.tip_text.as_mut_ptr());
            }
        }
        _ => return DefWindowProcW(hwnd, msg, wparam, lparam),
    }
    LRESULT(0)
}

#[cfg(test)]
mod allowance_tests {
    use super::*;

    #[test]
    fn retained_views_and_discarded_batches_share_one_budget() {
        static BUDGET: AggregateBudget = AggregateBudget::new(100);
        let first = Arc::new(UsageAllowance::new(&BUDGET));
        let other = Arc::new(UsageAllowance::new(&BUDGET));
        first.charge(60).unwrap().commit();
        let queued = other.charge(40).unwrap();
        assert!(other.charge(1).is_none());
        drop(queued);
        assert_eq!(BUDGET.used.load(Ordering::Acquire), 60);
        other.charge(40).unwrap().commit();
        drop(first);
        assert_eq!(BUDGET.used.load(Ordering::Acquire), 40);
        drop(other);
        assert_eq!(BUDGET.used.load(Ordering::Acquire), 0);
    }
}

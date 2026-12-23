//! Column workspace: one authoritative native file list, read-only previews for
//! adjacent directories. Promoting a column uses nav's existing load/history.
mod model;
pub(crate) use model::ColumnWidths;
use model::same_path;
mod native;
pub(crate) use native::fit_name_column;
mod scan;

use std::ptr::addr_of_mut;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use rexplorer_core::i18n::tr;

use crate::*;

pub(crate) const WM_ACTION: u32 = WM_APP + 71;
pub(crate) const WM_SCAN_DONE: u32 = WM_APP + 72;
pub(crate) const TIMER: usize = 16;
/// Separate wake fallback: never overwrite the interactive selection debounce.
pub(crate) const SCAN_TIMER: usize = 17;
const FALLBACK_MS: u32 = 500;

#[derive(Clone, PartialEq, Eq)]
struct Key {
    listing: u64,
    path: String,
    child: Option<String>,
    options: (bool, bool, bool),
}

struct Column {
    path: String,
    token: u64,
    preview: Option<Arc<scan::Preview>>,
}

/// Independent execution lanes keep a slow ancestor from delaying the selected
/// child's preview. Each lazily owns one persistent MTA worker.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Lane {
    Child,
    Ancestor,
}

impl Lane {
    const ALL: [Self; 2] = [Self::Child, Self::Ancestor];

    fn index(self) -> usize {
        match self {
            Self::Child => 0,
            Self::Ancestor => 1,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Child => "column-child",
            Self::Ancestor => "column-ancestor",
        }
    }

    fn includes(self, index: usize, active: usize) -> bool {
        match self {
            Self::Child => index > active,
            Self::Ancestor => index < active,
        }
    }
}

#[derive(Default)]
struct ScanSlot {
    inflight: Option<u64>,
    worker: Option<scan::Worker>,
}

impl ScanSlot {
    fn cancel(&mut self) {
        if let Some(worker) = &self.worker {
            worker.cancel();
        }
        self.inflight = None;
    }
}

struct PendingMenu {
    tab: Arc<AtomicU64>,
    generation: u64,
    folder: String,
    pick: Option<String>,
    at: POINT,
    expires: Instant,
}

/// One projected viewport, shared by divider paint, hit-testing and
/// the resize gesture. Pitches include their trailing separator.
struct Projection {
    first: usize,
    widths: Vec<i32>,
    dividers: Vec<crate::layout::Rect>,
    card_width: i32,
    dpi: u32,
    min: i32,
    max: i32,
    gap: i32,
    rtl: bool,
}

struct Resize {
    // Keep the captured allocation alive; its pointer cannot be reused.
    _tab: Arc<AtomicU64>,
    stamp: model::CaptureStamp,
    first: usize,
    visible: usize,
    divider: usize,
    paths: [String; 2],
    previous: [Option<i32>; 2],
    initial: [i32; 2],
    frozen_widths: Vec<i32>,
    outside_active_room: Option<i32>,
    active: [bool; 2],
    start_x: i32,
}

#[derive(Default)]
pub(crate) struct State {
    key: Option<Key>,
    columns: Vec<Column>,
    active: usize,
    first: usize,
    visible: usize,
    bias: Option<usize>,
    serial: u64,
    scans: [ScanSlot; 2],
    selection_epoch: u64,
    child_dirty: bool,
    poll_armed: bool,
    native: native::Native,
    laying_out: bool,
    recomputing: bool,
    pending_menu: Option<PendingMenu>,
    projected: Option<Projection>,
    resize: Option<Resize>,
}

fn child_of(parent: &str, child: &str) -> bool {
    model::parent_path(child).is_some_and(|p| same_path(&p, parent))
}

thread_local! {
    // Eligibility is a listing property, not a paint decision. A drive-type
    // lookup plus path normalization on every owner-data notification would
    // put avoidable system calls and allocation on the rendering hot path.
    static ELIGIBILITY: std::cell::Cell<Option<(u64, bool)>> = const { std::cell::Cell::new(None) };
}

unsafe fn supported_location(app: *mut App) -> bool {
    let Some(l) = crate::nav::listing(app) else {
        return false;
    };
    let id = l.id;
    if let Some(ok) = ELIGIBILITY.get().filter(|(cached, _)| *cached == id).map(|(_, ok)| ok) {
        return ok;
    }
    let path = l.folder.parsing_name.clone();
    let home = crate::nav::is_home(l);
    // Syntactic locality is not enough: an active folder inside an archive
    // (`C:\a.zip\sub`) or behind a junction to a share still parses as a
    // fixed-drive path, and its ancestor columns would hand the archive
    // handler or the network to a passive worker. Every component of the
    // chain must be a plain directory on the volume, probed root-first so
    // nothing below an archive or a link is ever touched, and the active
    // folder itself must be a folder by name, not a stream folder the shell
    // opens as one. The chain probe runs first so a stream folder's parent
    // is never bound just to classify it.
    let supported = !home
        && model::is_local_drive_path(&path)
        && crate::ui::is_fixed_drive(&path)
        && model::chain_plain(&path, rexplorer_core::tree::is_plain_directory)
        && crate::nav::is_fs_folder(&l.folder);
    ELIGIBILITY.set(Some((id, supported)));
    supported
}

unsafe fn current_location(app: *mut App) -> Option<(u64, String)> {
    if !supported_location(app) {
        return None;
    }
    let l = crate::nav::listing(app)?;
    let normal = model::normalized_path(&l.folder.parsing_name)?;
    Some((l.id, normal))
}

pub(crate) unsafe fn requested(app: *mut App) -> bool {
    let a = &*app;
    a.tabs.get(a.active).is_some_and(|tab| tab.column_browser)
}

pub(crate) unsafe fn enabled(app: *mut App) -> bool {
    requested(app) && crate::dual::on(app).is_none() && supported_location(app)
}

pub(crate) unsafe fn available(app: *mut App) -> bool {
    let a = &*app;
    let Some(tab) = a.tabs.get(a.active) else {
        return false;
    };
    tab.loading.is_none()
        && tab.column_transition.is_none()
        && crate::dual::on(app).is_none()
        && supported_location(app)
        && (*app).renaming.is_none()
}

fn options(app: &App) -> (bool, bool, bool) {
    (
        app.profile.show_hidden,
        app.profile.show_protected,
        app.profile.show_extensions,
    )
}

pub(crate) unsafe fn loading(app: *mut App) -> bool {
    let a = &*app;
    a.tabs
        .get(a.active)
        .is_some_and(|t| t.column_transition.is_some() || (t.column_browser && t.loading.is_some()))
}

unsafe fn ready(app: *mut App) -> bool {
    enabled(app) && !loading(app) && !(*app).view.skeleton
}

unsafe fn native_ptr(app: *mut App) -> *mut native::Native {
    addr_of_mut!((*app).column_browser.native)
}

unsafe fn stop_poll(app: *mut App) {
    let s = &mut (*app).column_browser;
    if s.poll_armed {
        s.poll_armed = false;
        let _ = KillTimer(Some((*app).hwnd), SCAN_TIMER);
    }
}

unsafe fn arm_poll(app: *mut App, delay: u32) {
    let s = &mut (*app).column_browser;
    if !s.has_inflight() {
        stop_poll(app);
    } else if !s.poll_armed {
        s.poll_armed = SetTimer(Some((*app).hwnd), SCAN_TIMER, delay, None) != 0;
    }
}

unsafe fn clear(app: *mut App) {
    crate::panes::cancel_column_drag(app);
    stop_poll(app);
    {
        let s = &mut (*app).column_browser;
        s.cancel_all();
        s.child_dirty = false;
        s.key = None;
        s.columns.clear();
        s.active = 0;
        s.first = 0;
        s.visible = 0;
        s.bias = None;
        s.projected = None;
        s.resize = None;
    }
    native::Native::hide(native_ptr(app));
}

/// One display update after selection/refresh, coalesced outside notifications.
pub(crate) unsafe fn schedule(app: *mut App) {
    if (*app).hwnd.is_invalid() {
        return;
    }
    let s = &(*app).column_browser;
    if requested(app) || s.key.is_some() {
        SetTimer(Some((*app).hwnd), TIMER, 45, None);
    }
}

/// Invalidate only the selected-child lane immediately, then debounce the
/// potentially reentrant Shell selection lookup. Ancestor previews remain valid.
pub(crate) unsafe fn selection_changed(app: *mut App) {
    if !requested(app) && (*app).column_browser.key.is_none() {
        return;
    }
    let s = &mut (*app).column_browser;
    s.selection_epoch = s.selection_epoch.wrapping_add(1);
    s.child_dirty = true;
    s.slot_mut(Lane::Child).cancel();
    schedule(app);
}

unsafe fn one_selected(list: HWND) -> Option<usize> {
    if SendMessageW(list, LVM_GETSELECTEDCOUNT, None, None).0 != 1 {
        return None;
    }
    let i = SendMessageW(
        list,
        LVM_GETNEXTITEM,
        Some(WPARAM(usize::MAX)),
        Some(LPARAM(LVNI_SELECTED as isize)),
    )
    .0;
    usize::try_from(i).ok()
}

/// Copy the actual native selection and shell item before asking the shell.
/// COM can pump; both listing identity and selected row are rechecked.
unsafe fn selected_child(app: *mut App, parent: &str) -> Option<String> {
    let list = (*app).list;
    let row = one_selected(list)?;
    let tab = crate::context_menu::TabIdentity::capture(crate::nav::cur(app))?;
    let identity = crate::context_menu::row(crate::nav::source(app)?, row)?;
    let item = crate::nav::listing(app)?.items.get(row)?.clone();
    if !crate::source::named_folder(&item) {
        return None;
    }
    let raw = item.parsing_name();
    let child = model::normalized_path(&raw)?;
    // A folder by name can still be a junction, mount point or cloud
    // placeholder resolving off the fixed drive; it gets no passive column.
    // Its ancestors are the eligible active chain, so only the child
    // component itself needs the plain-directory answer.
    if !rexplorer_core::tree::is_plain_directory(&child) {
        return None;
    }
    (ready(app)
        && (*app).list == list
        && tab.matches(crate::nav::cur(app))
        && one_selected(list) == Some(row)
        && crate::nav::source(app)
            .and_then(|src| crate::context_menu::row(src, row))
            .as_ref()
            == Some(&identity)
        && child_of(parent, &child))
    .then_some(child)
}

unsafe fn key_now(app: *mut App) -> Option<Key> {
    if !ready(app) {
        return None;
    }
    let (listing, path) = current_location(app)?;
    let tab = crate::context_menu::TabIdentity::capture(crate::nav::cur(app))?;
    let flags = options(&*app);
    let child = selected_child(app, &path);
    (ready(app) && tab.matches(crate::nav::cur(app)) && flags == options(&*app)).then_some(Key {
        listing,
        path,
        child,
        options: flags,
    })
}

fn visible_indices(s: &State) -> impl Iterator<Item = usize> + '_ {
    (s.first..s.first.saturating_add(s.visible).min(s.columns.len())).filter(|&i| i != s.active)
}

impl State {
    fn slot(&self, lane: Lane) -> &ScanSlot {
        &self.scans[lane.index()]
    }

    fn slot_mut(&mut self, lane: Lane) -> &mut ScanSlot {
        &mut self.scans[lane.index()]
    }

    fn has_inflight(&self) -> bool {
        self.scans.iter().any(|s| s.inflight.is_some())
    }

    fn cancel_all(&mut self) {
        for slot in &mut self.scans {
            slot.cancel();
        }
    }

    fn eligible(&self, lane: Lane, index: usize) -> bool {
        lane.includes(index, self.active) && !(lane == Lane::Child && self.child_dirty)
    }

    fn next(&self, lane: Lane) -> Option<usize> {
        if self.slot(lane).inflight.is_some() {
            return None;
        }
        visible_indices(self)
            .filter(|&i| self.eligible(lane, i) && self.columns[i].preview.is_none())
            .min_by_key(|&i| i.abs_diff(self.active))
    }

    /// Retire only jobs whose exact token is no longer eligible. After key
    /// changes the viewport is recomputed; after geometry changes enforce visibility.
    fn retire_obsolete(&mut self, visible_only: bool) {
        for lane in Lane::ALL {
            let Some(token) = self.slot(lane).inflight else {
                continue;
            };
            let mut range = if visible_only {
                self.first..self.first.saturating_add(self.visible).min(self.columns.len())
            } else {
                0..self.columns.len()
            };
            let keep = range.any(|i| self.columns[i].token == token && self.eligible(lane, i));
            if !keep {
                self.slot_mut(lane).cancel();
            }
        }
    }

    /// Keep only matching bounded previews across one listing's selection
    /// changes. A reload/navigation/options change retires the old epoch.
    fn set_key(&mut self, key: Key) {
        self.projected = None;
        self.resize = None;
        let same_listing = self.key.as_ref().is_some_and(|old| {
            old.listing == key.listing && old.path == key.path && old.options == key.options
        });
        let mut old = std::mem::take(&mut self.columns);
        let mut paths = model::ancestors(&key.path);
        self.active = paths.len().saturating_sub(1);
        if let Some(child) = &key.child {
            paths.push(child.clone());
        }
        self.columns = paths
            .into_iter()
            .map(|path| {
                if same_listing && let Some(i) = old.iter().position(|c| c.path == path) {
                    return old.swap_remove(i);
                }
                self.serial = self.serial.wrapping_add(1).max(1);
                Column {
                    path,
                    token: self.serial,
                    preview: None,
                }
            })
            .collect();
        if !same_listing || self.key.as_ref().is_none_or(|old| old.child != key.child) {
            self.bias = None;
        }
        self.key = Some(key);
        self.retire_obsolete(false);
    }

    fn accept(&mut self, lane: Lane, mut result: scan::ResultRow) -> bool {
        if self.slot(lane).inflight != Some(result.token) {
            return false;
        }
        self.slot_mut(lane).inflight = None;
        let visible = visible_indices(self).find(|&i| {
            self.eligible(lane, i)
                && self.columns[i].token == result.token
                && self.columns[i].path == result.path
        });
        let Some(i) = visible else { return false };
        // The route is known from the actual active folder. A bounded
        // enumeration can omit it; insert the route marker only once, at
        // snapshot commit, not at every geometry-only redraw.
        if let Some(marker) = name_marker(self, i)
            && !result.preview.rows.iter().any(|row| same_path(&row.path, &marker))
        {
            result.preview.insert_marker(scan::Row {
                name: model::path_name(&marker).to_owned(),
                path: marker,
                folder: true,
            });
        }
        self.columns[i].preview = Some(Arc::new(result.preview));
        true
    }
}

unsafe fn start_next(app: *mut App) {
    let hwnd = (*app).hwnd;
    {
        let s = &mut (*app).column_browser;
        let Some(key) = s.key.as_ref() else { return };
        let (show_hidden, show_protected, show_extensions) = key.options;
        for lane in Lane::ALL {
            let Some(i) = s.next(lane) else { continue };
            let token = s.columns[i].token;
            let path = s.columns[i].path.clone();
            let slot = s.slot_mut(lane);
            slot.inflight = Some(token);
            slot.worker.get_or_insert_with(|| scan::Worker::new(hwnd, lane.name())).request(
                scan::Request {
                    token,
                    path,
                    show_hidden,
                    show_protected,
                    show_extensions,
                },
            );
        }
    }
    // PostMessage normally wins; a separate one-shot timer covers a failed post.
    arm_poll(app, FALLBACK_MS);
}

pub(crate) unsafe fn on_scan_done(app: *mut App) {
    if (*app).column_browser.laying_out || (*app).column_browser.recomputing || (*app).depth > 1 {
        arm_poll(app, 150);
        return;
    }
    if !ready(app) {
        clear(app);
        return;
    }
    let current = current_location(app);
    let flags = options(&*app);
    let valid = (*app).column_browser.key.as_ref().is_some_and(|k| {
        k.options == flags
            && current.as_ref().is_some_and(|(id, path)| *id == k.listing && *path == k.path)
    });
    if !valid {
        clear(app);
        schedule(app);
        return;
    }
    let changed = {
        let s = &mut (*app).column_browser;
        let mut changed = false;
        for lane in Lane::ALL {
            let done = s.slot(lane).worker.as_ref().and_then(scan::Worker::take);
            if let Some(r) = done {
                changed |= s.accept(lane, r);
            }
        }
        changed
    };
    if changed {
        crate::ui::layout(app);
    }
    start_next(app);
}

pub(crate) unsafe fn on_scan_timer(app: *mut App) {
    (*app).column_browser.poll_armed = false;
    on_scan_done(app);
}

pub(crate) unsafe fn on_timer(app: *mut App) {
    if (*app).column_browser.recomputing || (*app).column_browser.laying_out || (*app).depth > 1 {
        SetTimer(Some((*app).hwnd), TIMER, 150, None);
        return;
    }
    if !ready(app) {
        clear(app);
        crate::ui::layout(app);
        return;
    }
    let selection_epoch = (*app).column_browser.selection_epoch;
    (*app).column_browser.recomputing = true;
    let key = key_now(app);
    (*app).column_browser.recomputing = false;
    let Some(key) = key.filter(|_| (*app).column_browser.selection_epoch == selection_epoch) else {
        schedule(app);
        return;
    };
    (*app).column_browser.child_dirty = false;
    if (*app).column_browser.key.as_ref() != Some(&key) {
        crate::panes::cancel_column_drag(app);
        (*app).column_browser.set_key(key);
        crate::ui::layout(app);
    }
    on_scan_done(app);
    on_action(app);
    maybe_menu(app);
}

fn name_marker(s: &State, i: usize) -> Option<String> {
    (i < s.active).then(|| s.columns[i + 1].path.clone())
}

/// Place visible columns inside the existing solved workspace, before the
/// sidebars/Inspector are raised. Returns the sole business list's rectangle.
pub(crate) unsafe fn place(
    app: *mut App,
    card: RECT,
    metrics: crate::layout::Metrics,
    constraints: Option<crate::layout::BrowserConstraints>,
) -> RECT {
    if (*app).column_browser.laying_out {
        return card;
    }
    let Some(((listing, path), constraints)) =
        current_location(app).filter(|_| ready(app)).zip(constraints)
    else {
        (*app).column_browser.projected = None;
        crate::panes::cancel_column_drag(app);
        native::Native::hide(native_ptr(app));
        return card;
    };
    if !(*app)
        .column_browser
        .key
        .as_ref()
        .is_some_and(|k| k.listing == listing && k.path == path)
    {
        (*app).column_browser.projected = None;
        crate::panes::cancel_column_drag(app);
        native::Native::hide(native_ptr(app));
        schedule(app);
        return card;
    }
    let crate::layout::BrowserConstraints {
        min,
        preferred: pref,
        max,
        gap,
    } = constraints;
    let width = (card.right - card.left).max(0);
    let rtl = rexplorer_core::i18n::is_rtl();
    let (manual, frozen) = {
        let a = &*app;
        let s = &a.column_browser;
        let tab = a.tabs.get(a.active);
        let scale = crate::layout::DpiScale::new(metrics.dpi, 100);
        let mut manual = s
            .columns
            .iter()
            .map(|c| {
                tab.and_then(|t| t.column_widths.get(&c.path))
                    .map(|dip| scale.geometry_round(dip).saturating_add(gap))
            })
            .collect::<Vec<_>>();
        let frozen = s.resize.as_ref().filter(|r| {
            tab.is_some_and(|t| {
                r.stamp
                    == model::CaptureStamp {
                        tab: Arc::as_ptr(&t.latest) as usize,
                        generation: t.latest.load(Ordering::Relaxed),
                        listing,
                        card_width: width,
                        dpi: metrics.dpi,
                        bounds: (min, max),
                        gap,
                        rtl,
                    }
            })
        });
        if let Some(r) = frozen {
            // Freeze the other passive pitches only during capture: moving
            // one boundary must not shift unrelated upstream ancestors.
            for (j, &pitch) in r.frozen_widths.iter().enumerate() {
                let i = r.first + j;
                if let Some(intent) = manual.get_mut(i) {
                    if i == s.active && r.outside_active_room.is_some() {
                        // Active owns the residual after the requested pair.
                        *intent = None;
                    } else if j != r.divider && j != r.divider + 1 && i != s.active {
                        *intent = Some(pitch.min(max));
                    }
                }
            }
        }
        (manual, frozen.map(|r| (r.first, r.visible)))
    };
    if frozen.is_none() && (*app).column_browser.resize.is_some() {
        crate::panes::cancel_column_drag(app);
    }
    let (active, cols) = {
        let s = &mut (*app).column_browser;
        // Pitches include one trailing separator; the last separator is
        // returned to the usable workspace. Explicit widths stay DIP intents.
        let l = model::layout(
            model::Viewport {
                width: width.saturating_add(gap),
                count: s.columns.len(),
                active: s.active,
                bounds: (min, pref, max),
                scroll_bias: s.bias,
                frozen,
            },
            &manual,
        );
        s.first = l.first;
        s.visible = l.widths.len();
        let end = s.first.saturating_add(s.visible);
        // Scan/retain only visible passive directories; no full-path listing cache.
        for (i, c) in s.columns.iter_mut().enumerate() {
            if i < s.first || i >= end || i == s.active {
                c.preview = None;
            }
        }
        s.retire_obsolete(true);
        let frames = crate::layout::browser_frames(
            crate::layout::Rect::from_edges(card.left, card.top, card.right, card.bottom),
            &l.widths,
            gap,
            rtl,
        );
        s.projected = Some(Projection {
            first: l.first,
            widths: l.widths,
            dividers: crate::layout::browser_dividers(&frames),
            card_width: width,
            dpi: metrics.dpi,
            min,
            max,
            gap,
            rtl,
        });
        let mut active = card;
        let mut passive = Vec::new();
        for (offset, frame) in frames.into_iter().enumerate() {
            let i = l.first + offset;
            let rect = crate::ui::native_rect(frame);
            if i == s.active {
                active = rect;
            } else if let Some(c) = s.columns.get(i) {
                let marker = name_marker(s, i).map(|m| {
                    c.preview
                        .as_ref()
                        .and_then(|p| p.rows.iter().find(|r| same_path(&r.path, &m)))
                        .map_or(m, |r| r.path.clone())
                });
                passive.push(native::Passive {
                    rect,
                    folder: c.path.clone(),
                    title: model::path_name(&c.path).to_owned(),
                    token: c.token,
                    preview: c.preview.clone(),
                    marker,
                });
            }
        }
        (active, passive)
    };
    let parent = (*app).hwnd;
    let font = (*app).font;
    let theme = (*app).theme.clone();
    (*app).column_browser.laying_out = true;
    let row_height = crate::views::active_row_px(app);
    let passive_count = cols.len();
    native::Native::sync(native_ptr(app), parent, cols, font, &theme, row_height);
    (*app).column_browser.laying_out = false;
    // Allocation failure is not a partial viewport. If a passive HWND
    // couldn't be created, fall back to one usable active list for this pass.
    if (*app).column_browser.native.visible_frames().len() != passive_count {
        crate::panes::cancel_column_drag(app);
        native::Native::hide(native_ptr(app));
        let s = &mut (*app).column_browser;
        s.projected = None;
        s.first = s.active;
        s.visible = 1;
        s.retire_obsolete(true);
        return card;
    }
    start_next(app);
    active
}

/// Paint the one actual set of inter-column gap rectangles. Divider hit
/// testing below consumes these same rectangles (logical order, also RTL).
pub(crate) unsafe fn paint_dividers(
    app: *mut App,
    dc: windows::Win32::Graphics::Gdi::HDC,
    dpi: u32,
) {
    let a = &*app;
    if let Some(p) = &a.column_browser.projected {
        for &gap in &p.dividers {
            crate::theme::paint_divider(dc, crate::ui::native_rect(gap), true, &a.theme, dpi);
        }
    }
}

pub(crate) unsafe fn divider_at(app: *mut App, x: i32, y: i32) -> Option<usize> {
    let a = &*app;
    let s = &a.column_browser;
    let tab = a.tabs.get(a.active)?;
    if !tab.column_browser
        || tab.loading.is_some()
        || tab.column_transition.is_some()
        || s.laying_out
        || s.recomputing
        || !matches!(tab.source.as_ref(), Some(Source::Shell(l)) if s.key.as_ref().is_some_and(|k| k.listing == l.id))
    {
        return None;
    }
    let p = s.projected.as_ref()?;
    p.dividers
        .iter()
        .position(|r| x >= r.x && x < r.right() && y >= r.y && y < r.bottom())
}

/// Capture a divider's original widths and stable tab/listing/route. No
/// list receives a synthetic press, so a resize can never promote a folder
/// or start a file drag.
pub(crate) unsafe fn begin_resize(app: *mut App, divider: usize, x: i32) -> bool {
    if !ready(app) {
        return false;
    }
    let a = &mut *app;
    let s = &mut a.column_browser;
    let Some(p) = s.projected.as_ref() else {
        return false;
    };
    let Some(key) = s.key.as_ref() else {
        return false;
    };
    let Some(tab) = a.tabs.get(a.active) else {
        return false;
    };
    if !matches!(tab.source.as_ref(), Some(Source::Shell(l)) if l.id == key.listing) {
        return false;
    }
    let Some(&left) = p.widths.get(divider) else {
        return false;
    };
    let Some(&right) = p.widths.get(divider + 1) else {
        return false;
    };
    let i = p.first + divider;
    let Some(l) = s.columns.get(i) else {
        return false;
    };
    let Some(r) = s.columns.get(i + 1) else {
        return false;
    };
    s.resize = Some(Resize {
        _tab: tab.latest.clone(),
        stamp: model::CaptureStamp {
            tab: Arc::as_ptr(&tab.latest) as usize,
            generation: tab.latest.load(Ordering::Relaxed),
            listing: key.listing,
            card_width: p.card_width,
            dpi: p.dpi,
            bounds: (p.min, p.max),
            gap: p.gap,
            rtl: p.rtl,
        },
        first: p.first,
        visible: p.widths.len(),
        divider,
        previous: [tab.column_widths.get(&l.path), tab.column_widths.get(&r.path)],
        paths: [l.path.clone(), r.path.clone()],
        initial: [left, right],
        frozen_widths: p.widths.clone(),
        outside_active_room: (i != s.active && i + 1 != s.active)
            .then(|| p.widths[s.active - p.first].saturating_sub(p.min)),
        active: [i == s.active, i + 1 == s.active],
        start_x: x,
    });
    true
}

/// Apply a bounded pair width adjustment, preserving the captured interval
/// and other passive slots during the gesture. Only requested DIP reading widths
/// enter the tab (never extra elastic active-surface width or physical px).
/// None means the capture is no longer valid; Some says whether intent changed.
pub(crate) unsafe fn resize_to(app: *mut App, x: i32) -> Option<bool> {
    let a = &mut *app;
    let s = &a.column_browser;
    let r = s.resize.as_ref()?;
    let tab = a.tabs.get_mut(a.active)?;
    let p = s.projected.as_ref()?;
    let i = p.first + r.divider;
    let stamp = model::CaptureStamp {
        tab: Arc::as_ptr(&tab.latest) as usize,
        generation: tab.latest.load(Ordering::Relaxed),
        listing: s.key.as_ref()?.listing,
        card_width: p.card_width,
        dpi: p.dpi,
        bounds: (p.min, p.max),
        gap: p.gap,
        rtl: p.rtl,
    };
    if !tab.column_browser
        || tab.loading.is_some()
        || r.stamp != stamp
        || !matches!(tab.source.as_ref(), Some(Source::Shell(l)) if l.id == stamp.listing)
        || p.first != r.first
        || p.widths.len() != r.visible
        || s.columns.get(i).is_none_or(|c| c.path != r.paths[0])
        || s.columns.get(i + 1).is_none_or(|c| c.path != r.paths[1])
    {
        return None;
    }
    let widths = model::drag_pair(
        r.initial,
        r.active,
        model::drag_delta(r.start_x, x, stamp.rtl),
        stamp.bounds.0,
        stamp.bounds.1,
        r.outside_active_room,
    );
    // Returning to the press location (or clamping on an immovable divider)
    // restores Auto/explicit identity rather than storing a spurious manual.
    let desired = if widths == r.initial {
        r.previous
    } else {
        widths.map(|pitch| {
            let px = (pitch.min(stamp.bounds.1) - stamp.gap).max(1);
            let dpi = i64::from(stamp.dpi.max(1));
            Some(((i64::from(px) * 96 + dpi / 2) / dpi) as i32)
        })
    };
    let mut changed = false;
    for (path, width) in r.paths.iter().zip(desired) {
        if tab.column_widths.get(path) != width {
            changed = true;
            if let Some(dip) = width {
                tab.column_widths.set(path, dip);
            } else {
                tab.column_widths.remove(path);
            }
        }
    }
    Some(changed)
}

pub(crate) unsafe fn end_resize(app: *mut App) {
    (*app).column_browser.resize = None;
}

/// Double click a divider to return its adjacent columns to Auto.
pub(crate) unsafe fn reset_widths(app: *mut App, divider: usize) -> bool {
    if !ready(app) {
        return false;
    }
    let a = &mut *app;
    let s = &a.column_browser;
    let Some(p) = s.projected.as_ref() else {
        return false;
    };
    if divider >= p.dividers.len() {
        return false;
    }
    let Some(tab) = a.tabs.get_mut(a.active) else {
        return false;
    };
    if !matches!(tab.source.as_ref(), Some(Source::Shell(l)) if s.key.as_ref().is_some_and(|k| k.listing == l.id))
    {
        return false;
    }
    let i = p.first + divider;
    for c in s.columns.iter().skip(i).take(2) {
        tab.column_widths.remove(&c.path);
    }
    true
}

/// The current hierarchy has a usable projection and its semantic owner
/// still matches the active listing. A suspended Finder request is not Details.
pub(crate) unsafe fn auto_layout_available(app: *mut App) -> bool {
    if !ready(app) {
        return false;
    }
    let Some((listing, path)) = current_location(app) else {
        return false;
    };
    let s = &(*app).column_browser;
    s.projected.is_some()
        && !s.columns.is_empty()
        && s.key.as_ref().is_some_and(|k| k.listing == listing && k.path == path)
}

/// Auto Layout preserves Finder and its active route/scroll bias. It clears
/// only the branch's manual reading widths before projecting via the same solver.
pub(crate) unsafe fn auto_layout(app: *mut App) -> bool {
    if !auto_layout_available(app) {
        return false;
    }
    let Some(identity) = crate::context_menu::TabIdentity::capture(crate::nav::cur(app)) else {
        return false;
    };
    let key = (*app).column_browser.key.clone();
    crate::panes::cancel_column_drag(app);
    if !identity.matches(crate::nav::cur(app))
        || key != (*app).column_browser.key
        || !auto_layout_available(app)
    {
        return false;
    }
    {
        let a = &mut *app;
        let s = &a.column_browser;
        let Some(tab) = a.tabs.get_mut(a.active) else {
            return false;
        };
        tab.column_widths.reset_branch(s.columns.iter().map(|c| c.path.as_str()));
    }
    crate::ui::layout(app);
    true
}

unsafe fn rebuild_list(app: *mut App) {
    let Some(identity) = crate::context_menu::TabIdentity::capture(crate::nav::cur(app)) else {
        crate::ui::layout(app);
        return;
    };
    let Some(l) = crate::nav::listing(app) else {
        crate::ui::layout(app);
        return;
    };
    let view = l
        .presentation
        .view()
        .unwrap_or_else(|| crate::views::View::parse(&(*app).profile.view));
    let cols = l.columns.clone();
    crate::views::show_view(app, view);
    if !identity.matches(crate::nav::cur(app)) {
        return;
    }
    crate::nav::set_columns(app, &cols);
    if !identity.matches(crate::nav::cur(app)) {
        return;
    }
    crate::nav::apply_layout(app);
    crate::list::set_groups(app, true);
    crate::ui::layout(app);
    crate::ui::update_status(app);
}

pub(crate) unsafe fn toggle(app: *mut App) {
    if requested(app) {
        leave(app);
        return;
    }
    if !available(app) {
        crate::message((*app).hwnd, tr("column.unavailable"));
        return;
    }
    let Some(identity) = crate::context_menu::TabIdentity::capture(crate::nav::cur(app)) else {
        return;
    };
    crate::nav::flush_columns(app);
    if !identity.matches(crate::nav::cur(app)) || !available(app) {
        return;
    }
    crate::nav::cur(app).column_browser = true;
    rebuild_list(app);
    schedule(app);
}

pub(crate) unsafe fn leave(app: *mut App) {
    if !requested(app) {
        return;
    }
    crate::nav::cur(app).column_browser = false;
    (*app).column_browser.pending_menu = None;
    clear(app);
    rebuild_list(app);
}

/// A passive native control has *no* independent command context.
/// Its only effect is to request promotion into the real active Tab/list.
pub(crate) unsafe fn on_action(app: *mut App) {
    if (*app).column_browser.laying_out || (*app).column_browser.recomputing || (*app).depth > 1 {
        schedule(app);
        return;
    }
    let Some(intent) = native::Native::take_intent(native_ptr(app)) else {
        return;
    };
    let action = match intent {
        native::Intent::Scroll(forward) => {
            let _ = scroll(app, forward != rexplorer_core::i18n::is_rtl());
            return;
        }
        native::Intent::Promote(action) => action,
    };
    if !ready(app) || (*app).active_menu.is_some() || (*app).renaming.is_some() {
        return;
    }
    let current = current_location(app);
    let s = &(*app).column_browser;
    let flags = options(&*app);
    let valid = s.key.as_ref().is_some_and(|k| {
        k.options == flags
            && current.as_ref().is_some_and(|(id, path)| *id == k.listing && *path == k.path)
    }) && visible_indices(s).any(|i| {
        let c = &s.columns[i];
        !(i > s.active && s.child_dirty)
            && c.token == action.token
            && c.path == action.folder
            && action.pick.as_ref().is_none_or(|pick| {
                c.preview.as_ref().is_some_and(|p| p.rows.iter().any(|r| &r.path == pick))
                    || name_marker(s, i).as_ref() == Some(pick)
            })
    });
    if !valid {
        return;
    }
    // Promote through normal nav; a right click is only a request to show
    // the *active* native context menu after its exact selection commits.
    if let Some(identity) = crate::context_menu::TabIdentity::capture(crate::nav::cur(app)) {
        let tab_id = crate::nav::cur(app).latest.clone();
        (*app).column_browser.pending_menu = None;
        clear(app);
        let _ = SetFocus(Some((*app).list));
        if !ready(app) || !identity.matches(crate::nav::cur(app)) {
            return;
        }
        let folder = action.folder;
        let pick = action.pick;
        let issued = crate::nav::column_promote(app, folder.clone(), pick.clone());
        if let (Some(at), Some(generation)) = (action.menu_at, issued)
            && Arc::ptr_eq(&tab_id, &crate::nav::cur(app).latest)
            && tab_id.load(Ordering::Relaxed) == generation
        {
            (*app).column_browser.pending_menu = Some(PendingMenu {
                tab: tab_id,
                generation,
                folder,
                pick,
                at,
                expires: Instant::now() + Duration::from_secs(3),
            });
            schedule(app);
        }
    }
}

/// The snapshot is owned by the promotion's exact generation. If the user
/// navigates or selects anything else, or the provider is slow, no menu opens.
unsafe fn maybe_menu(app: *mut App) {
    if !ready(app) || (*app).depth > 1 {
        return;
    }
    let Some(pending) = (*app).column_browser.pending_menu.take() else {
        return;
    };
    let tab = crate::nav::cur(app);
    let valid = Arc::ptr_eq(&pending.tab, &tab.latest)
        && pending.tab.load(Ordering::Relaxed) == pending.generation
        && Instant::now() <= pending.expires
        && current_location(app).is_some_and(|(_, p)| same_path(&p, &pending.folder))
        && (*app).active_menu.is_none()
        && (*app).renaming.is_none()
        && GetForegroundWindow() == (*app).hwnd
        && GetFocus() == (*app).list;
    if !valid {
        return;
    }
    let list = (*app).list;
    let Some(identity) = crate::context_menu::TabIdentity::capture(crate::nav::cur(app)) else {
        return;
    };
    let on_item = if let Some(name) = &pending.pick {
        let Some(i) = one_selected(list) else { return };
        let Some(item) = crate::nav::listing(app).and_then(|l| l.items.get(i)).cloned() else {
            return;
        };
        let row = crate::nav::source(app).and_then(|s| crate::context_menu::row(s, i));
        if item.parsing_name() != *name
            || !ready(app)
            || !identity.matches(crate::nav::cur(app))
            || one_selected(list) != Some(i)
            || crate::nav::source(app).and_then(|s| crate::context_menu::row(s, i)) != row
            || GetFocus() != list
            || GetForegroundWindow() != (*app).hwnd
        {
            return;
        }
        true
    } else {
        if SendMessageW(list, LVM_GETSELECTEDCOUNT, None, None).0 != 0 {
            return;
        }
        false
    };
    if identity.matches(crate::nav::cur(app)) {
        crate::list::show_menu(app, on_item, Some(pending.at));
    }
}

/// Left/right navigation moves the active source, never a copy of a Tab.
pub(crate) unsafe fn step(app: *mut App, forward: bool) -> bool {
    if !ready(app) {
        return false;
    }
    let Some((_, path)) = current_location(app) else {
        return false;
    };
    if forward {
        if let Some(child) = selected_child(app, &path)
            && let Some(identity) = crate::context_menu::TabIdentity::capture(crate::nav::cur(app))
        {
            (*app).column_browser.pending_menu = None;
            clear(app);
            if identity.matches(crate::nav::cur(app)) && ready(app) {
                let _ = crate::nav::column_promote(app, child, None);
            }
        }
    } else if let Some(parent) = model::parent_path(&path)
        && let Some(identity) = crate::context_menu::TabIdentity::capture(crate::nav::cur(app))
    {
        (*app).column_browser.pending_menu = None;
        clear(app);
        if identity.matches(crate::nav::cur(app)) && ready(app) {
            let _ = crate::nav::column_promote(app, parent, Some(path));
        }
    }
    true
}

/// Shift+wheel/horizontal wheel shifts the bounded viewport while keeping
/// the active column present. Left/right can promote a hidden ancestor/child.
pub(crate) unsafe fn scroll(app: *mut App, towards_end: bool) -> bool {
    if !ready(app) {
        return false;
    }
    let s = &mut (*app).column_browser;
    if s.resize.is_some() {
        return true;
    }
    if s.visible == 0 || s.columns.is_empty() {
        return true;
    }
    let min = (s.active + 1).saturating_sub(s.visible);
    let max = s.active.min(s.columns.len().saturating_sub(s.visible));
    let next = if towards_end {
        s.first.saturating_add(1)
    } else {
        s.first.saturating_sub(1)
    }
    .clamp(min, max);
    if next == s.first {
        return true;
    }
    s.bias = Some(next);
    crate::ui::layout(app);
    true
}

/// An explicit selection/menu/command supersedes a deferred right-click.
pub(crate) unsafe fn cancel_pending_menu(app: *mut App) {
    (*app).column_browser.pending_menu = None;
}

pub(crate) unsafe fn destroy(app: *mut App) {
    let _ = KillTimer(Some((*app).hwnd), TIMER);
    stop_poll(app);
    (*app).column_browser.scans = Default::default();
    native::Native::destroy(native_ptr(app));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_direct_drive_children_are_expandable() {
        assert!(child_of("C:\\", "C:\\abc"));
        assert!(child_of("C:\\abc", "c:\\abc\\def"));
        assert!(!child_of("C:\\abc", "C:\\ABC\\def"));
        assert!(!child_of("C:\\abc", "D:\\abc\\def"));
        assert!(!child_of("C:\\abc", "C:\\abc\\def\\x"));
    }

    #[test]
    fn stale_result_cannot_replace_a_new_branch() {
        let mut state = State::default();
        let key = |child: &str| Key {
            listing: 1,
            path: "C:\\a".into(),
            child: Some(child.into()),
            options: (false, false, true),
        };
        state.set_key(key("C:\\a\\b"));
        state.first = 0;
        state.visible = 3;
        let old = state.columns[2].token;
        state.slot_mut(Lane::Child).inflight = Some(old);
        state.set_key(key("C:\\a\\c"));
        state.scans[Lane::Child.index()].inflight = Some(state.columns[2].token);
        assert!(!state.accept(
            Lane::Child,
            scan::ResultRow {
                token: old,
                path: "C:\\a\\b".into(),
                preview: scan::Preview::default(),
            }
        ));
        let token = state.columns[2].token;
        assert!(state.accept(
            Lane::Child,
            scan::ResultRow {
                token,
                path: "C:\\a\\c".into(),
                preview: scan::Preview::default(),
            }
        ));
    }

    fn test_key(child: &str) -> Key {
        Key {
            listing: 1,
            path: "C:\\a\\b".into(),
            child: Some(child.into()),
            options: (false, false, true),
        }
    }

    #[test]
    fn child_and_ancestor_have_independent_bounded_lanes() {
        let mut s = State::default();
        s.set_key(test_key("C:\\a\\b\\child"));
        s.first = 0;
        s.visible = 4;
        assert_eq!(s.next(Lane::Child), Some(3));
        assert_eq!(s.next(Lane::Ancestor), Some(1));
        let parent = s.columns[1].token;
        let child = s.columns[3].token;
        s.scans[Lane::Ancestor.index()].inflight = Some(parent);
        s.scans[Lane::Child.index()].inflight = Some(child);
        assert!(s.next(Lane::Child).is_none());
        assert!(s.next(Lane::Ancestor).is_none());

        // A newer selection retires only that child's job; an older
        // ancestor's immutable request still belongs to the same listing.
        s.child_dirty = true;
        s.slot_mut(Lane::Child).cancel();
        assert!(s.next(Lane::Child).is_none());
        s.child_dirty = false;
        s.set_key(test_key("C:\\a\\b\\new"));
        assert_eq!(s.slot(Lane::Ancestor).inflight, Some(parent));
        assert_eq!(s.next(Lane::Child), Some(3));
        assert!(!s.accept(
            Lane::Child,
            scan::ResultRow {
                token: child,
                path: "C:\\a\\b\\child".into(),
                preview: scan::Preview::default(),
            }
        ));
        assert!(s.accept(
            Lane::Ancestor,
            scan::ResultRow {
                token: parent,
                path: "C:\\a".into(),
                preview: scan::Preview::default(),
            }
        ));
        assert_eq!(s.next(Lane::Ancestor), Some(0));
    }

    #[test]
    fn hiding_one_lane_does_not_cancel_the_other() {
        let mut s = State::default();
        s.set_key(test_key("C:\\a\\b\\child"));
        s.first = 0;
        s.visible = 4;
        let parent = s.columns[1].token;
        let child = s.columns[3].token;
        s.scans[Lane::Ancestor.index()].inflight = Some(parent);
        s.scans[Lane::Child.index()].inflight = Some(child);
        s.first = 2;
        s.visible = 2;
        s.retire_obsolete(true);
        assert_eq!(s.slot(Lane::Ancestor).inflight, None);
        assert_eq!(s.slot(Lane::Child).inflight, Some(child));
    }
}

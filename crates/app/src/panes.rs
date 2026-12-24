//! Side panes: the places sidebar and the shell's folder tree (either, both or none) left of the list, the preview right
//! of it, and the splitters between them: the 8 px gaps around the content cards.
//! Pane visibility and widths live in the session (widths in 96-DPI pixels; the sidebar uses the tree's width).

use std::sync::atomic::{AtomicBool, Ordering};

use fm_core::i18n::{tr, trf, trn};
use fm_core::tree::{self, TreePane};
use windows::Win32::Graphics::Gdi::MapWindowPoints;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::UI::Shell::{
    FDTF_SHORTDATE,
    FDTF_SHORTTIME,
    FOLDERID_Desktop,
    FOLDERID_Profile,
    FOLDERID_PublicDesktop,
    ILIsEqual,
    IShellFolder,
    IShellFolder2,
    KF_FLAG_DEFAULT,
    SHFormatDateTimeW,
    SHGFI_ICON,
    SHGetKnownFolderPath,
    SHGetNameFromIDList,
    SIGDN_FILESYSPATH,
};
use windows::core::{GUID, Interface};

use super::*;
use crate::nav::{Listing, Target, go, listing, source};
use crate::presentation::state::{Drawer, reconcile_drawer, toggle_drawer};
use crate::sidebar::{self, Row, RowIdentity};
use crate::ui::Entry;

/// A folder was picked in the tree; it waits in TREE_SELECT.
pub(crate) const WM_TREE_SELECT: u32 = WM_APP + 3;
pub(crate) static TREE_SELECT: crate::mailbox::Mailbox<Box<Pidl>> = crate::mailbox::Mailbox::new();
/// The sidebar worker built its rows; they wait in SIDEBAR_ROWS.
pub(crate) const WM_SIDEBAR_ROWS: u32 = WM_APP + 8;
pub(crate) static SIDEBAR_ROWS: crate::mailbox::Mailbox<PostedSidebarRows> =
    crate::mailbox::Mailbox::new();
/// wparam = 1 when the shell ran the pin or unpin verb, 0 when it refused it.
pub(crate) const WM_QUICK_ACCESS_DONE: u32 = WM_APP + 9;
/// A bookmark the sidebar shows plain answered: build the rows again.
pub(crate) const WM_SIDEBAR_STALE: u32 = WM_APP + 17;
/// Fallback region gap before the first solved layout; afterwards `Panes::gap` (the solver's) rules.
pub(crate) const SPLIT: i32 = 8;
const MIN_WIDTH: i32 = 120;
const MAX_WIDTH: i32 = 600;

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Split {
    Tree,
    Preview,
    /// Between the two lists of dual pane.
    Dual,
    /// Between adjacent visible hierarchy columns.
    Column(usize),
}

#[derive(Default)]
pub(crate) struct Panes {
    pub tree: Option<TreePane>,
    pub preview: HWND,
    /// Owned; the preview Edit borrows it.
    pub mono: HFONT,
    drag: Option<Split>,
    split_tree: RECT,
    split_preview: RECT,
    /// Where the list (or the embedded browser in its place) goes, in client coordinates.
    pub list_rect: RECT,
    /// The layout solver's region gap in physical px, for the dual divider; 0 until first layout.
    pub gap: i32,
    /// A native layout may pump messages. Reentrant requests invalidate the
    /// captured plan and coalesce into the existing relayout timer.
    pub layout_active: bool,
    pub layout_pending: bool,
    pub applied_metrics: crate::layout::AppliedMetrics,
    /// The left region currently solves as an overlay (window too narrow to dock).
    pub left_overlay: bool,
    /// One transient drawer at a time; persistent pane preferences remain in Session.
    pub right_overlay: bool,
    drawer: Option<Drawer>,
    /// Index for index with the sidebar's rows.
    pub sidebar_places: Vec<Place>,
    /// The row whose preview is pending prefetch (independent of visual hover).
    pub hover: Option<usize>,
    /// When the sidebar's rows were last asked for.
    pub sidebar_at: Option<Instant>,
    /// The preview's copies of FTP files (`remote_subject`).
    remote: Remote,
}

/// A copy of an FTP file for the preview is done; it waits in REMOTE_COPY.
pub(crate) const WM_REMOTE_COPY: u32 = WM_APP + 23;

/// Done copies: the remote file, the listing it was in, the local copy and the handle that keeps it as written.
pub(crate) static REMOTE_COPY: crate::mailbox::Mailbox<(String, u64, PathBuf, std::fs::File)> =
    crate::mailbox::Mailbox::new();

/// The preview's copies of FTP files: made by this run, in a folder of its own that only this user may open
/// (`item::private_dir`), under names it makes up (never the server's), and found again only here, by the remote file
/// (its folder without the password, and its name as the server spells it) in the listing it was copied from. Each one
/// stays open, so that nothing else writes, renames or deletes it while it is shown.
#[derive(Default)]
pub(crate) struct Remote {
    dir: Option<PathBuf>,
    /// The listing (`Listing::id`) the copies are of: another one (F5, another folder) copies again.
    listing: u64,
    copies: std::collections::HashMap<String, (PathBuf, std::fs::File)>,
    /// The copy a worker is making: its remote file, and the flag that stops it.
    active: Option<(String, std::sync::Arc<AtomicBool>)>,
    made: u64,
}

impl Remote {
    /// The copies' folder: made on first use, fresh (one that is there already is never used).
    fn dir(&mut self) -> Option<PathBuf> {
        use std::hash::{BuildHasher, Hasher};
        if self.dir.is_none() {
            let nonce = std::collections::hash_map::RandomState::new().build_hasher().finish();
            let dir = std::env::temp_dir()
                .join(format!("filebox-ftp-{}-{nonce:016x}", std::process::id()));
            self.dir = fm_core::item::private_dir(&dir).is_ok().then_some(dir);
        }
        self.dir.clone()
    }

    /// Starts over for listing `id`: the copy being made of another one stops, and its copies are deleted.
    fn of_listing(&mut self, id: u64) {
        if self.listing != id {
            self.stop();
            self.listing = id;
            for (_, (path, file)) in self.copies.drain() {
                drop(file);
                let _ = std::fs::remove_file(path);
            }
        }
    }

    /// Stops the copy being made, if any: a result that still comes is not shown.
    fn stop(&mut self) {
        if let Some((_, stop)) = self.active.take() {
            stop.store(true, Ordering::Relaxed);
        }
    }
}

/// The window is closing: the copy being made stops, and every copy goes with the folder.
pub(crate) unsafe fn end_remote(app: *mut App) {
    let r = &mut (*app).panes.remote;
    r.stop();
    REMOTE_COPY.forget((*app).hwnd);
    r.of_listing(0);
    if let Some(dir) = r.dir.take() {
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// WM_REMOTE_COPY: a copy is done. Kept and shown only while the preview still waits for it, in the same listing.
pub(crate) unsafe fn on_remote_copy(app: *mut App) {
    let Some((key, listing, path, file)) = REMOTE_COPY.take((*app).hwnd) else {
        return;
    };
    let r = &mut (*app).panes.remote;
    if r.listing == listing
        && r.active
            .as_ref()
            .is_some_and(|(k, stop)| *k == key && !stop.load(Ordering::Relaxed))
    {
        r.active = None;
        r.copies.insert(key, (path, file));
        update_preview(app);
    } else {
        drop(file);
        let _ = std::fs::remove_file(path);
    }
}

fn scale(px: i32, dpi: u32) -> i32 {
    px * dpi as i32 / 96
}

pub(crate) fn clamp_width(w: i32) -> i32 {
    w.clamp(MIN_WIDTH, MAX_WIDTH)
}

/// Creates the tree on first need; the selection callback runs inside the control, so it only posts.
pub(crate) unsafe fn ensure_tree(app: *mut App) {
    let a = &mut *app;
    if a.panes.tree.is_some() {
        return;
    }
    let hwnd = a.hwnd.0 as isize;
    let post = move |p: Pidl| {
        let _ = TREE_SELECT.post(hwnd, WM_TREE_SELECT, Box::new(p));
    };
    // A drop on a tree folder is undone like one on the list.
    let owner = list::DropOwner::new(app);
    let plan: tree::PlanDrop = Box::new(move |data, dest| {
        owner.app()?;
        Some(list::record_drop(owner, data, dest))
    });
    match tree::create(
        a.hwnd,
        RECT::default(),
        a.profile.show_hidden,
        a.profile.show_protected,
        Box::new(post),
        Some(plan),
    ) {
        Ok(t) => a.panes.tree = Some(t),
        Err(_) => return,
    }
    theme_tree(app);
    sync_tree(app);
}

pub(crate) unsafe fn theme_tree(app: *mut App) {
    let a = &*app;
    let Some(t) = &a.panes.tree else { return };
    let h = t.hwnd();
    theme::apply_control(h, &a.theme);
    if let Ok(inner) = FindWindowExW(Some(h), None, WC_TREEVIEWW, PCWSTR::null()) {
        theme::apply_control(inner, &a.theme);
        SendMessageW(
            inner,
            TVM_SETBKCOLOR,
            Some(WPARAM(0)),
            Some(LPARAM(a.theme.background as isize)),
        );
        SendMessageW(
            inner,
            TVM_SETTEXTCOLOR,
            Some(WPARAM(0)),
            Some(LPARAM(a.theme.text as isize)),
        );
    }
}

/// Selects the active folder in the tree; folders the tree cannot show are ignored. A hidden tree is synced when
/// it is shown again. The way to the folder is opened only as `tree::may_expand` allows (Explorer's "Expand to open
/// folder", or the profile's `expand_to_folder`; local disks with no link on the way, and the quick virtual roots);
/// otherwise a folder already shown is selected, else nothing.
pub(crate) unsafe fn sync_tree(app: *mut App) {
    if !(*app).session.show_tree {
        return;
    }
    if let (Some(t), Some(l)) = (&(*app).panes.tree, listing(app)) {
        let option = (*app)
            .profile
            .expand_to_folder
            .unwrap_or_else(fm_core::import_explorer::expand_to_open_folder);
        let _ = t.select(
            &l.folder.pidl,
            tree::may_expand(
                option,
                &l.folder.parsing_name,
                tree::drive_type,
                tree::is_reparse_point,
            ),
        );
    }
}

/// WM_TREE_SELECT. Only the user's picks navigate: the tree also reports its own initial selection and our
/// sync, so the tree must have the focus and the pick must differ from the current folder.
#[allow(clippy::boxed_local)] // the Box is the posted message payload
pub(crate) unsafe fn on_tree_select(app: *mut App, pidl: Box<Pidl>) {
    let Some(t) = &(*app).panes.tree else { return };
    let (tree, focus) = (t.hwnd(), GetFocus());
    if focus != tree && !IsChild(tree, focus).as_bool() {
        return;
    }
    let Some(l) = listing(app) else { return };
    if same_folder(&l.folder.pidl, &pidl) {
        return;
    }
    go(app, Target::Pidl(*pidl), nav::History::Push);
}

/// One folder under two pidls counts once: a Quick Access pick, then our sync selecting it again through This PC,
/// must not push a second history entry.
unsafe fn same_folder(a: &Pidl, b: &Pidl) -> bool {
    let path = |p: &Pidl| {
        SHGetNameFromIDList(p.as_ptr(), SIGDN_FILESYSPATH)
            .ok()
            .map(|s| fm_core::com::take_cotaskmem_string(s))
    };
    ILIsEqual(a.as_ptr(), b.as_ptr()).as_bool()
        || matches!((path(a), path(b)), (Some(x), Some(y)) if !x.is_empty() && x.eq_ignore_ascii_case(&y))
}

pub(crate) unsafe fn create_preview(app: *mut App) -> Result<()> {
    let a = &mut *app;
    a.panes.preview = preview_pane::create(a.hwnd, ID_PREVIEW)?;
    preview_pane::set_theme(a.panes.preview, &a.theme);
    Ok(())
}

/// Called from ui::apply_font: the preview borrows the UI font and owns nothing.
pub(crate) unsafe fn set_preview_fonts(app: *mut App) {
    let a = &mut *app;
    let mono = theme::mono_font(GetDpiForWindow(a.hwnd), 10);
    preview_pane::set_fonts(a.panes.preview, a.font, mono);
    if !a.panes.mono.is_invalid() {
        let _ = DeleteObject(a.panes.mono.into());
    }
    a.panes.mono = mono;
}

/// One navigation surface's toggle, in two layers: the persistent intent
/// (`show_sidebar`/`show_tree`) and the transient drawer visibility. In an
/// overlay, toggling a surface whose intent is on but whose drawer is shut
/// only reveals the drawer; toggling a surface whose intent is off (the
/// tree-only drawer and Ctrl+B) turns the intent on and opens the drawer.
/// Turning the last surface off closes the drawer with it.
/// Returns (intent, drawer_open).
fn nav_toggle(intent: bool, other_intent: bool, overlay: bool, drawer_open: bool) -> (bool, bool) {
    if overlay && intent && !drawer_open {
        return (true, true);
    }
    let intent = !intent;
    (intent, intent || (other_intent && drawer_open))
}

/// Folder tree: shown right of the sidebar, or alone when the sidebar is off.
pub(crate) unsafe fn toggle_tree(app: *mut App) {
    let a = &mut *app;
    let (intent, open) = nav_toggle(
        a.session.show_tree,
        a.session.show_sidebar,
        a.panes.left_overlay,
        a.panes.drawer == Some(Drawer::Navigation),
    );
    a.session.show_tree = intent;
    a.panes.drawer = open.then_some(Drawer::Navigation);
    if intent {
        ensure_tree(app);
        sync_tree(app);
    }
    show_left(app);
}

/// Ctrl+B toggles the sidebar intent, or reveals the transient navigation
/// drawer when the sidebar is already wanted but the drawer is shut.
pub(crate) unsafe fn toggle_sidebar(app: *mut App) {
    let a = &mut *app;
    let (intent, open) = nav_toggle(
        a.session.show_sidebar,
        a.session.show_tree,
        a.panes.left_overlay,
        a.panes.drawer == Some(Drawer::Navigation),
    );
    a.session.show_sidebar = intent;
    a.panes.drawer = open.then_some(Drawer::Navigation);
    show_left(app);
    commands::update(app);
}

/// Esc closes the current transient layer without rewriting the user's
/// docked preferences. Restore the content focus, not a hidden window.
pub(crate) unsafe fn close_overlay(app: *mut App) -> bool {
    if (*app).panes.drawer.take().is_none() {
        return false;
    }
    ui::layout(app);
    let _ = SetFocus(Some(
        source::browser_hwnd(app).unwrap_or_else(|| ui::view_hwnd(app)),
    ));
    commands::update(app);
    true
}

pub(crate) unsafe fn navigation_visible(app: *mut App) -> bool {
    !(*app).panes.left_overlay || (*app).panes.drawer == Some(Drawer::Navigation)
}

pub(crate) unsafe fn inspector_visible(app: *mut App) -> bool {
    ((*app).session.show_preview || (*app).session.show_details)
        && (!(*app).panes.right_overlay || (*app).panes.drawer == Some(Drawer::Inspector))
}

/// Shows the left panes the session asks for (the sidebar, the tree, both or none) and lays out.
pub(crate) unsafe fn show_left(app: *mut App) {
    let s = &(*app).session;
    let side = s.show_sidebar;
    // While hidden it is not polled, so it may have gone stale.
    if side && sidebar_stale(app) {
        refresh_sidebar(app);
    }
    ui::layout(app);
    nav::session_changed(app);
}

/// The two modes of the one right-hand slot.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum RightPane {
    Preview,
    Details,
}

/// The new (show_preview, show_details): toggling the one that is on turns it off, turning one on turns the other off.
pub(crate) fn right_panes(preview: bool, details: bool, which: RightPane) -> (bool, bool) {
    match which {
        RightPane::Preview => (!preview, false),
        RightPane::Details => (false, !details),
    }
}

pub(crate) unsafe fn toggle_right(app: *mut App, which: RightPane) {
    let current = if which == RightPane::Preview {
        (*app).session.show_preview
    } else {
        (*app).session.show_details
    };
    if (*app).panes.right_overlay && current {
        (*app).panes.drawer = toggle_drawer((*app).panes.drawer, Drawer::Inspector);
    } else {
        let (preview, details) = right_panes(
            (*app).session.show_preview,
            (*app).session.show_details,
            which,
        );
        (*app).session.show_preview = preview;
        (*app).session.show_details = details;
        if preview || details {
            (*app).panes.drawer = Some(Drawer::Inspector);
        }
        // The mode changed: release a hosted preview and stop the old request.
        preview_pane::show((*app).panes.preview, None);
        nav::session_changed(app);
    }
    ui::layout(app);
    update_preview(app);
    commands::update(app);
    let shown = inspector_visible(app);
    preview_pane::note((*app).panes.preview, &toggled_note(which, shown));
}

/// What a screen reader hears once `which` was toggled: the pane, and whether it shows now.
fn toggled_note(which: RightPane, shown: bool) -> String {
    let pane = tr(if which == RightPane::Preview {
        "menu.view.preview_pane"
    } else {
        "menu.view.details_pane"
    });
    trf(
        if shown {
            "preview.pane_shown"
        } else {
            "preview.pane_hidden"
        },
        &[("pane", &pane)],
    )
}

/// How much a stored left-pane width grows with the text size, in percent: as the text, but at most 125 %.
fn left_growth(pct: u32) -> i32 {
    pct.min(125) as i32
}

/// The longest nav label the sidebar is expected to show, measured with the UI font in
/// logical px: section titles, This PC and the profile's bookmark labels (bounded).
/// The solver derives the sidebar minimum from it; place names longer than that elide.
unsafe fn nav_label_width(app: *mut App, dpi: u32) -> i32 {
    use windows::Win32::Graphics::Gdi::{GetDC, GetTextExtentPoint32W, ReleaseDC, SelectObject};
    let a = &*app;
    let dc = GetDC(Some(a.hwnd));
    let old = SelectObject(dc, a.font.into());
    let mut labels: Vec<String> = [
        "side.favorites",
        "side.pinned",
        "side.devices",
        "side.network",
        "side.cloud",
        "side.this_pc",
    ]
    .iter()
    .map(|k| tr(k).to_string())
    .collect();
    labels.extend(a.profile.bookmarks.iter().take(58).map(|(label, _)| label.clone()));
    let mut widest = 0;
    for label in &labels {
        let mut size = windows::Win32::Foundation::SIZE::default();
        let _ = GetTextExtentPoint32W(dc, &label.encode_utf16().collect::<Vec<_>>(), &mut size);
        widest = widest.max(size.cx);
    }
    SelectObject(dc, old);
    ReleaseDC(Some(a.hwnd), dc);
    widest * 96 / dpi.max(1) as i32
}

/// Inject the current workspace intent and cached measurements into the
/// full-window solver. No HWND placement or duplicate geometry decision here.
pub(crate) unsafe fn measure_layout(
    app: *mut App,
    m: crate::layout::Metrics,
    chrome_density: crate::layout::Density,
) -> crate::layout::WorkspaceInput {
    let (tree_width, preview_width, inspector, view, density, list, tab) = {
        let a = &*app;
        (
            a.session.tree_width,
            a.session.preview_width,
            a.session.show_preview || a.session.show_details,
            a.views.view,
            crate::nav::listing(app)
                .and_then(|l| l.presentation.density())
                .unwrap_or(chrome_density),
            a.list,
            a.active,
        )
    };
    let hierarchy = if crate::column_browser::enabled(app) {
        let gap = crate::list::name_gap_px(app, tab, m.dpi);
        let chrome = crate::list::hierarchy_name_chrome_px(list, m.dpi, gap);
        // Shared widths use the active row's icon/check/gap geometry. The
        // read-only native columns have no checkbox and use the same small
        // image size; they consequently inherit the same reading budget.
        Some(crate::layout::browser_constraints(m, chrome))
    } else {
        None
    };
    let grid_view = view.px() > 0;
    let task_min = if grid_view {
        let s = crate::layout::spacing(0, m.font_em, 0, density);
        Some(view.px() + 2 * s.card_pad_x)
    } else if view == views::View::Details {
        crate::column_layout::cached_task_min(app, list, tab, m)
    } else {
        None
    };
    crate::layout::WorkspaceInput {
        density,
        nav_label: nav_label_width(app, m.dpi),
        // Stored at 100 % text; the preferred input grows with the text as before.
        left_preferred: (tree_width > 0)
            .then_some(tree_width * left_growth(theme::text_scale()) / 100),
        inspector,
        inspector_preferred: (preview_width > 0).then_some(preview_width),
        grid_view,
        hierarchy,
        task_min,
    }
}

/// Project the solved workspace to native controls; the drawer is transient
/// state, not another source of geometry decisions.
pub(crate) unsafe fn layout(
    app: *mut App,
    plan: &crate::layout::WorkspacePlan,
    metrics: crate::layout::Metrics,
) {
    let dpi = metrics.dpi;
    let old_preview_visible =
        GetWindowLongW((*app).panes.preview, GWL_STYLE) as u32 & WS_VISIBLE.0 != 0;
    let (show_sidebar, show_tree) = {
        let a = &*app;
        (
            a.session.show_sidebar,
            a.session.show_tree && a.panes.tree.is_some(),
        )
    };
    (*app).panes.split_tree = RECT::default();
    (*app).panes.split_preview = RECT::default();
    // Applied-geometry snapshot (no paths or names).
    fm_core::diag::event(
        "geometry",
        format!(
            "left={:?}/{} inspector={:?}/{} main={}",
            plan.left_mode,
            plan.sidebar.w + plan.tree.w,
            plan.inspector_mode,
            plan.inspector.w,
            plan.card.w
        ),
    );
    (*app).panes.gap = plan.gap;
    let main = ui::native_rect(plan.card);
    // The card first: overlay regions float over it and must end up above it.
    let card = crate::dual::place(app, main, metrics);
    if (*app).panes.layout_pending {
        return;
    }
    let active_card = crate::column_browser::place(app, card, metrics, plan.hierarchy);
    if (*app).panes.layout_pending {
        return;
    }
    let (list, home, usage, sidebar, preview, tree_target, browser_target) = {
        let a = &*app;
        (
            a.list,
            a.home,
            a.usage,
            a.sidebar,
            a.panes.preview,
            a.panes.tree.as_ref().map(|t| t.layout_target()),
            a.browser.as_ref().map(|b| b.layout_target()),
        )
    };
    let tree = tree_target
        .and_then(|t| t.cast::<windows::Win32::System::Ole::IOleWindow>().ok())
        .and_then(|t| t.GetWindow().ok());
    if (*app).panes.layout_pending {
        return;
    }
    let (left, top, cw, ch) = (
        card.left,
        card.top,
        card.right - card.left,
        card.bottom - card.top,
    );
    let _ = MoveWindow(
        list,
        active_card.left,
        active_card.top,
        (active_card.right - active_card.left).max(0),
        (active_card.bottom - active_card.top).max(0),
        true,
    );
    let _ = MoveWindow(home, left, top, cw, ch, true);
    let _ = MoveWindow(usage, left, top, cw, ch, true);
    (*app).panes.list_rect = active_card;
    if let Some(b) = browser_target {
        let _ = b.SetRect(None, active_card);
        // Explorer's own window paints itself: a (jagged) region is the only way to round it.
        if let Ok(w) = b.cast::<windows::Win32::System::Ole::IOleWindow>()
            && let Ok(hwnd) = w.GetWindow()
        {
            theme::round_corners(hwnd, theme::card_radius(dpi));
        }
    }
    if (*app).panes.layout_pending {
        return;
    }
    (*app).panes.left_overlay = plan.left_mode == crate::layout::RegionMode::Overlay;
    (*app).panes.right_overlay = plan.inspector_mode == crate::layout::RegionMode::Overlay;
    (*app).panes.drawer = reconcile_drawer(
        (*app).panes.drawer,
        (*app).panes.left_overlay,
        (*app).panes.right_overlay,
    );
    let show_inspector = plan.inspector_mode != crate::layout::RegionMode::Hidden
        && (!(*app).panes.right_overlay || (*app).panes.drawer == Some(Drawer::Inspector));
    if old_preview_visible != show_inspector {
        let _ = ShowWindow(
            preview,
            if show_inspector {
                SW_SHOWNOACTIVATE
            } else {
                SW_HIDE
            },
        );
    }
    if show_inspector {
        let r = plan.inspector;
        let _ = MoveWindow(preview, r.x, r.y, r.w, r.h, true);
        if (*app).panes.right_overlay {
            let _ = SetWindowPos(
                preview,
                Some(HWND_TOP),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        } else {
            (*app).panes.split_preview = ui::native_rect(plan.split_inspector);
        }
    }
    let show_left = plan.left_mode != crate::layout::RegionMode::Hidden
        && (!(*app).panes.left_overlay || (*app).panes.drawer == Some(Drawer::Navigation));
    let side_visible = show_left && show_sidebar;
    let tree_visible = show_left && show_tree;
    let visible = |hwnd: HWND, show: bool| {
        if (GetWindowLongW(hwnd, GWL_STYLE) as u32 & WS_VISIBLE.0 != 0) != show {
            let _ = ShowWindow(hwnd, if show { SW_SHOWNOACTIVATE } else { SW_HIDE });
        }
    };
    visible(sidebar, side_visible);
    if let Some(hwnd) = tree {
        visible(hwnd, tree_visible);
    }
    // Project the already solved stacked/docked/drawer rectangles.
    if side_visible {
        let r = plan.sidebar;
        let _ = MoveWindow(sidebar, r.x, r.y, r.w, r.h, true);
        if (*app).panes.left_overlay {
            let _ = SetWindowPos(
                sidebar,
                Some(HWND_TOP),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }
    if tree_visible && let Some(hwnd) = tree {
        let r = plan.tree;
        let overlay = (*app).panes.left_overlay;
        let _ = SetWindowPos(
            hwnd,
            if overlay { Some(HWND_TOP) } else { None },
            r.x,
            r.y,
            r.w,
            r.h,
            if overlay {
                SWP_NOACTIVATE
            } else {
                SWP_NOACTIVATE | SWP_NOZORDER
            },
        );
    }
    if show_left && !(*app).panes.left_overlay {
        (*app).panes.split_tree = ui::native_rect(plan.split_tree);
    }
    // Resize/switch can hide a focused sub-region while its neighbour stays.
    let focus = GetFocus();
    let inside = |h: HWND| focus == h || IsChild(h, focus).as_bool();
    if (inside(preview) && !show_inspector)
        || (inside(sidebar) && !side_visible)
        || (tree.is_some_and(inside) && !tree_visible)
    {
        let _ = SetFocus(Some(
            source::browser_hwnd(app).unwrap_or_else(|| ui::view_hwnd(app)),
        ));
    }
    if old_preview_visible != show_inspector {
        if show_inspector {
            schedule_preview(app);
        } else {
            let _ = KillTimer(Some((*app).hwnd), TIMER_PREVIEW);
            stop_hover(app);
            preview_pane::show((*app).panes.preview, None);
            (*app).panes.remote.stop();
        }
        toolbar::set_checked(
            (*app).cmdbar,
            CMD_TOGGLE_PREVIEW,
            show_inspector && (*app).session.show_preview,
        );
    }
}

// ---- sidebar ---------------------------------------------------------------------------------------

/// One sidebar worker at a time (the 5 s refresh must not pile up behind a slow drive).
static SIDEBAR_BUSY: AtomicBool = AtomicBool::new(false);
/// A refresh was asked for while the worker ran (a pin right after the timer's refresh): run once more.
static SIDEBAR_AGAIN: AtomicBool = AtomicBool::new(false);

/// What a sidebar row is, for its right-click menu.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Kind {
    Place,
    /// A profile bookmark, by its label and original configured target.
    Bookmark {
        label: String,
        stored_target: String,
    },
    /// A folder pinned to Quick Access.
    Pinned,
    /// A frequent folder of Quick Access (not pinned).
    Frequent,
}

/// What a sidebar row is and where it points: its absolute PIDL is kept so the menu never parses a path on the window
/// thread (a dead network path would hang it).
#[derive(Clone)]
pub(crate) struct Place {
    pub kind: Kind,
    pub pidl: Pidl,
}

/// WM_SIDEBAR_ROWS payload: the rows and, index for index, their places.
#[derive(Default)]
pub(crate) struct SidebarRows {
    pub rows: Vec<Row>,
    pub places: Vec<Place>,
    /// The icons' size in pixels, for the window's display scale (0: the system's small icon size).
    icon_px: i32,
}

/// The worker owns these icons exclusively until the UI takes the rows.
pub(crate) struct PostedSidebarRows(Box<SidebarRows>);
// SAFETY: the only non-Send field is each owned, unselected HICON; it may
// be consumed or destroyed by the receiving thread.
unsafe impl Send for PostedSidebarRows {}
impl Drop for PostedSidebarRows {
    fn drop(&mut self) {
        for row in &mut self.0.rows {
            if let Some(i) = row.icon.take() {
                let _ = unsafe { DestroyIcon(i) };
            }
        }
    }
}
impl PostedSidebarRows {
    fn take(mut self) -> SidebarRows {
        std::mem::take(&mut *self.0)
    }
}

impl SidebarRows {
    /// Adds a row (loading its icon) unless its label is empty or, with `dedupe`, its target is already listed.
    fn add(
        &mut self,
        section: &'static str,
        label: String,
        target: String,
        pidl: &Pidl,
        kind: Kind,
        dedupe: bool,
    ) {
        if label.is_empty()
            || (dedupe && self.rows.iter().any(|r| r.target.eq_ignore_ascii_case(&target)))
        {
            return;
        }
        let icon = small_icon(pidl, self.icon_px);
        let identity = match &kind {
            Kind::Place => RowIdentity::shell(section, &target),
            Kind::Bookmark {
                label,
                stored_target,
            } => RowIdentity::Bookmark {
                label: label.clone(),
                stored_target: stored_target.clone(),
            },
            Kind::Pinned | Kind::Frequent => RowIdentity::QuickAccess(target.to_lowercase()),
        };
        self.rows.push(Row {
            identity,
            section: if section.is_empty() { "" } else { tr(section) },
            label,
            target,
            icon,
            pinned: kind == Kind::Pinned,
            plain: false,
        });
        self.places.push(Place {
            kind,
            pidl: pidl.clone(),
        });
    }

    /// A bookmark whose target has not answered (yet), or names nothing: its label and a plain folder icon, in its
    /// place. Its place is the desktop root's PIDL, which has no shell menu.
    fn add_plain(&mut self, label: String, target: String, root: &Pidl) {
        if label.is_empty() || self.rows.iter().any(|r| r.target.eq_ignore_ascii_case(&target)) {
            return;
        }
        use windows::Win32::UI::Shell::{
            SHGSI_ICON,
            SHGSI_ICONLOCATION,
            SHGSI_SMALLICON,
            SHGetStockIconInfo,
            SHSTOCKICONINFO,
            SIID_FOLDER,
        };
        let mut sii = SHSTOCKICONINFO {
            cbSize: size_of::<SHSTOCKICONINFO>() as u32,
            ..Default::default()
        };
        let at = unsafe { SHGetStockIconInfo(SIID_FOLDER, SHGSI_ICONLOCATION, &mut sii) }
            .ok()
            .and_then(|_| icon_at(&sii.szPath, sii.iIcon, self.icon_px));
        let mut sii = SHSTOCKICONINFO {
            cbSize: size_of::<SHSTOCKICONINFO>() as u32,
            ..Default::default()
        };
        let icon = at.or_else(|| {
            unsafe { SHGetStockIconInfo(SIID_FOLDER, SHGSI_ICON | SHGSI_SMALLICON, &mut sii) }
                .ok()
                .map(|_| sii.hIcon)
                .filter(|h| !h.is_invalid())
        });
        self.rows.push(Row {
            identity: RowIdentity::Bookmark {
                label: label.clone(),
                stored_target: target.clone(),
            },
            section: tr("side.favorites"),
            label: label.clone(),
            target: target.clone(),
            icon,
            pinned: false,
            plain: true,
        });
        self.places.push(Place {
            kind: Kind::Bookmark {
                label,
                stored_target: target,
            },
            pidl: root.clone(),
        });
    }
}

/// What a bookmark's target answered: its parsing name and PIDL (None: it names nothing), or that it is still asked on
/// a thread of its own (`shown`: the sidebar shows it plain meanwhile).
enum Probe {
    Asking { shown: bool },
    Answered(Option<(String, Pidl)>),
}

/// The bookmarks' targets as last answered, by target. At most one thread asks a target at a time, however often the
/// sidebar is built: a share that does not answer holds its thread for the system's timeout (42 s measured).
static PROBES: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<String, Probe>>> =
    std::sync::LazyLock::new(Default::default);

/// The folder to open, with the file selected, for a sidebar row whose target is a local file (a bookmark to one):
/// Explorer opens a file pinned to Quick access, but a stored bookmark never starts anything here (`address_run` keeps
/// that to what the user types). None for a folder, an archive the shell opens as one, a share (not asked on the
/// window's thread) or a name that is not a file.
fn file_row_folder(target: &str) -> Option<String> {
    let p = std::path::Path::new(target);
    let file =
        !crate::ui::is_remote(target) && std::fs::symlink_metadata(p).is_ok_and(|m| m.is_file());
    let folder_like = || fm_core::archive::is_rar(p) || ShellFolder::parse(target).is_ok();
    p.parent().filter(|_| file && !folder_like()).map(|d| d.display().to_string())
}

/// A sidebar row picked (a click, Enter, its menu's Open).
pub(crate) unsafe fn open_row(app: *mut App, target: &str) {
    match file_row_folder(target) {
        Some(dir) => {
            nav::cur(app).select_after = vec![target.to_string()];
            go(app, Target::Name(dir), nav::History::Push);
        }
        None => go(app, Target::Name(target.to_string()), nav::History::Push),
    }
}

/// A place that did not open: when a bookmark names it, its answer goes (a folder deleted since the sidebar asked keeps
/// no "yes") and the sidebar is built again now, which asks it afresh.
pub(crate) fn forget_probe(target: &str, hwnd: HWND) {
    let same =
        |k: &String| k.trim_end_matches('\\').eq_ignore_ascii_case(target.trim_end_matches('\\'));
    if PROBES.lock().is_ok_and(|mut p| {
        let before = p.len();
        p.retain(|k, _| !same(k));
        p.len() != before
    }) {
        let _ = unsafe { PostMessageW(Some(hwnd), WM_SIDEBAR_STALE, WPARAM(0), LPARAM(0)) };
    }
}

/// How long a sidebar build waits for bookmarks it never asked before, all of them at once.
const BOOKMARK_WAIT: Duration = Duration::from_millis(300);

/// The parsing name and PIDL of `target`, a file or a folder; None when it names nothing. Slow for a share that does
/// not answer.
fn resolve(target: &str) -> Option<(String, Pidl)> {
    use windows::Win32::UI::Shell::{
        IShellItem,
        SHCreateItemFromParsingName,
        SHGetIDListFromObject,
        SIGDN_DESKTOPABSOLUTEPARSING,
    };
    unsafe {
        let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(target), None).ok()?;
        let pidl = Pidl::from_raw(SHGetIDListFromObject(&item).ok()?);
        let p = item.GetDisplayName(SIGDN_DESKTOPABSOLUTEPARSING).ok()?;
        let name = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const c_void));
        Some((name?, pidl))
    }
}

/// Each bookmark's target as answered, index for index; None for one that is asked (or names nothing). A target never
/// asked before gets `BOOKMARK_WAIT`; one that named nothing last time is asked again without waiting. A plain row's
/// target that answers later posts WM_SIDEBAR_STALE to `hwnd`.
fn bookmark_places(bookmarks: &[(String, String)], hwnd: isize) -> Vec<Option<(String, Pidl)>> {
    let Ok(mut probes) = PROBES.lock() else {
        return vec![None; bookmarks.len()];
    };
    let mut fresh = Vec::new();
    for (_, target) in bookmarks {
        let first = !probes.contains_key(target);
        if first || matches!(probes.get(target), Some(Probe::Answered(None))) {
            probes.insert(target.clone(), Probe::Asking { shown: false });
            if first {
                fresh.push(target.clone());
            }
            let (target, hwnd) = (target.clone(), hwnd);
            std::thread::spawn(move || {
                let _com = ComInit::mta();
                let got = resolve(&target);
                let found = got.is_some();
                let shown = PROBES
                    .lock()
                    .ok()
                    .and_then(|mut p| p.insert(target, Probe::Answered(got)))
                    .is_some_and(|was| matches!(was, Probe::Asking { shown: true }));
                if found && shown {
                    let _ = unsafe {
                        PostMessageW(
                            Some(HWND(hwnd as *mut c_void)),
                            WM_SIDEBAR_STALE,
                            WPARAM(0),
                            LPARAM(0),
                        )
                    };
                }
            });
        }
    }
    let until = Instant::now() + BOOKMARK_WAIT;
    while fresh.iter().any(|t| matches!(probes.get(t), Some(Probe::Asking { .. })))
        && Instant::now() < until
    {
        drop(probes);
        std::thread::sleep(Duration::from_millis(5));
        let Ok(p) = PROBES.lock() else {
            return vec![None; bookmarks.len()];
        };
        probes = p;
    }
    bookmarks
        .iter()
        .map(|(_, target)| match probes.get_mut(target) {
            Some(Probe::Answered(Some((name, pidl)))) => Some((name.clone(), pidl.clone())),
            Some(Probe::Asking { shown }) => {
                *shown = true;
                None
            }
            _ => None,
        })
        .collect()
}

/// Builds the sidebar rows on a worker: Home, Favorites (bookmarks, then Quick Access), This PC, Devices, Cloud
/// and Network. Icons are loaded there too; the rows arrive as WM_SIDEBAR_ROWS.
pub(crate) unsafe fn refresh_sidebar(app: *mut App) {
    (*app).panes.sidebar_at = Some(Instant::now());
    if SIDEBAR_BUSY.swap(true, Ordering::SeqCst) {
        SIDEBAR_AGAIN.store(true, Ordering::SeqCst);
        return;
    }
    let bookmarks = (*app).profile.bookmarks.clone();
    let hwnd = (*app).hwnd.0 as isize;
    // The first build fills the empty sidebar the user waits on: in background mode a busy machine held it back 11 s.
    let first = (*app).panes.sidebar_places.is_empty();
    std::thread::spawn(move || {
        if !first {
            crate::ui::background_priority();
        }
        let _com = ComInit::mta();
        let rows = Box::new(sidebar_rows(&bookmarks, hwnd));
        SIDEBAR_BUSY.store(false, Ordering::SeqCst);
        let _ = SIDEBAR_ROWS.post(hwnd, WM_SIDEBAR_ROWS, PostedSidebarRows(rows));
    });
}

/// The rows are older than 5 s. None is not stale: WM_ACTIVATE arrives inside WM_CREATE, before create_children's
/// first build, and must not start a second one.
pub(crate) unsafe fn sidebar_stale(app: *mut App) -> bool {
    (*app).panes.sidebar_at.is_some_and(|t| t.elapsed() > Duration::from_secs(5))
}

/// After our own pin or unpin: rebuild now, and once more a second later in case the shell updates late.
pub(crate) unsafe fn sidebar_changed(app: *mut App) {
    refresh_sidebar(app);
    SetTimer(Some((*app).hwnd), TIMER_SIDEBAR, 1000, None);
}

pub(crate) unsafe fn on_sidebar_rows(app: *mut App, rows: PostedSidebarRows) {
    let SidebarRows { rows, places, .. } = rows.take();
    (*app).panes.sidebar_places = places;
    sidebar::set_places((*app).sidebar, rows);
    let a = &*app;
    if let Some(t) = a.tabs.get(a.active) {
        let color = match &t.source {
            Some(Source::Search(s)) if t.loading.is_none() => s.color,
            _ => None,
        };
        sidebar::select_current(
            a.sidebar,
            t.loading.as_ref().map_or(&t.name, |l| &l.parsing),
            color,
        );
    }
    if SIDEBAR_AGAIN.swap(false, Ordering::SeqCst) {
        refresh_sidebar(app);
    }
}

const SIDE_OPEN: usize = 1;
pub(crate) const SIDE_TAB: usize = 2;
const SIDE_WINDOW: usize = 3;
const SIDE_PIN: usize = 4;
const SIDE_REMOVE: usize = 5;

/// Our own entries of a sidebar row's menu, and the canonical verbs of the shell's entries that must not show: ours
/// stand for them (Open stays in filebox), or a click on a sidebar row must never delete, cut or rename the folder.
fn side_menu(kind: &Kind) -> (Vec<Entry>, Vec<&'static str>) {
    let mut own = vec![
        Entry::new(SIDE_OPEN, tr("tb.action_open"), 0xE8E5),
        Entry::new(SIDE_TAB, tr("side.open_tab"), 0xE8A7),
        Entry::new(SIDE_WINDOW, tr("side.open_window"), 0xE8A7),
    ];
    let mut hide = vec![
        "open",
        "opennewtab",
        "opennewwindow",
        "opennewprocess",
        "explore",
        "rename",
        "delete",
        "cut",
        "compressto",
    ];
    let special = match kind {
        Kind::Place => Vec::new(),
        Kind::Pinned => vec![Entry::new(SIDE_PIN, tr("menu.list.unpin_home"), 0xE77A)],
        Kind::Frequent => vec![
            Entry::new(SIDE_PIN, tr("menu.more.pin_home"), 0xE718),
            Entry::new(SIDE_REMOVE, tr("side.remove_frequent"), 0),
        ],
        Kind::Bookmark { .. } => vec![Entry::new(SIDE_PIN, tr("side.remove_bookmark"), 0)],
    };
    if matches!(kind, Kind::Pinned | Kind::Frequent) {
        hide.extend(["pintohome", "unpinfromhome", "removefromhome"]);
    }
    if !special.is_empty() {
        own.push(Entry::sep());
        own.extend(special);
    }
    (own, hide)
}

/// Whether a sidebar row's place can be read without holding the window up: a network folder gets 300 ms to answer,
/// asked on a thread that is left behind when it does not.
fn answers(target: &str) -> bool {
    if !ui::is_remote(target) {
        return true;
    }
    let (tx, rx) = std::sync::mpsc::channel();
    let path = target.to_string();
    std::thread::spawn(move || {
        let _ = tx.send(std::fs::metadata(path).is_ok());
    });
    rx.recv_timeout(std::time::Duration::from_millis(300)).unwrap_or(false)
}

/// Removes the bookmark `label` from `bookmarks` once `persist` has removed it from settings.ini. A refused
/// persist leaves `bookmarks` untouched: the sidebar keeps the row a restart would show again. True when it left.
fn remove_bookmark(
    bookmarks: &mut Vec<(String, String)>,
    label: &str,
    persist: impl FnOnce() -> bool,
) -> bool {
    if !persist() {
        return false;
    }
    bookmarks.retain(|(l, _)| l != label);
    true
}

/// Right-click on a sidebar row: Open, Open in new tab, Open in new window, the row's own entry (Unpin from Home on a
/// pinned Quick Access folder, Pin to Home and Remove from Home on a frequent one, Remove bookmark on a bookmark),
/// then the shell's menu for the item (Properties, Eject...).
#[allow(clippy::needless_borrow)] // the explicit borrow of a raw-pointer field silences rustc's dangerous_implicit_autorefs
pub(crate) unsafe fn sidebar_menu(app: *mut App, index: usize, at: Option<POINT>) {
    // A previous menu's command may still be running (InvokeCommand pumps): its menu object must outlive it.
    if (*app).active_menu.is_some() {
        return;
    }
    // Copied out: the menu pumps messages, and the rows can be replaced meanwhile.
    let Some(Place { kind, pidl }) = (&(*app).panes.sidebar_places).get(index).cloned() else {
        return;
    };
    let target = sidebar::target((*app).sidebar, index);
    let hwnd = (*app).hwnd;
    let pt = at.unwrap_or_else(|| {
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        pt
    });
    const WINDOWS: usize = 6;
    let list = (*app).list;
    let tab = nav::cur(app).latest.clone();
    let generation = tab.load(Ordering::Relaxed);
    let valid = &|| {
        (*app).list == list
            && std::sync::Arc::ptr_eq(&nav::cur(app).latest, &tab)
            && tab.load(Ordering::Relaxed) == generation
            && (&(*app).panes.sidebar_places)
                .get(index)
                .is_some_and(|p| p.kind == kind && crate::source::same_pidl(&p.pidl, &pidl))
            && sidebar::target((*app).sidebar, index) == target
    };
    let (own, _) = side_menu(&kind);
    let mut items: Vec<(&'static str, Entry)> = own
        .into_iter()
        .map(|e| {
            let id = match e.id {
                SIDE_OPEN => "cmd.enter",
                SIDE_TAB => "cmd.open_tab",
                SIDE_WINDOW => "cmd.new_window",
                SIDE_PIN if matches!(kind, Kind::Frequent) => "cmd.pin",
                SIDE_PIN if matches!(kind, Kind::Bookmark { .. }) => "cmd.remove_bookmark",
                SIDE_PIN => "cmd.unpin",
                SIDE_REMOVE => "cmd.side_remove",
                _ => "-",
            };
            (id, e)
        })
        .collect();
    // Bookmark/frequent rows are navigation shortcuts, not files. Only Place
    // entries can use the full native provider, and its hidden-verb policy
    // always applies. Shift+F10 follows the ordinary profile preference.
    use crate::context_menu::{MenuRoute, menu_route};
    let is_place = matches!(kind, Kind::Place);
    let route = menu_route(
        is_place,
        (*app).profile.collapse_windows_menu,
        at.is_none() && GetKeyState(VK_SHIFT.0 as i32) < 0,
    );
    if is_place && route == MenuRoute::Own {
        items.push(("-", Entry::sep()));
        items.push((
            "cmd.windows_menu",
            Entry::new(WINDOWS, tr("menu.list.windows_menu"), 0),
        ));
    }
    let mut own = crate::context_menu::arrange("context.sidebar", items);
    let picked = if route == MenuRoute::Own {
        ui::pick_entries(app, &own, pt.x, pt.y)
    } else {
        Some(WINDOWS)
    };
    if !valid() {
        return;
    }
    let picked = if picked == Some(WINDOWS) && is_place {
        let (_, hide) = side_menu(&kind);
        let alive = answers(&target);
        if !valid() {
            return;
        }
        // The clipboard sequence is taken before planning the transfer: a
        // change while the native menu is open cancels its Paste pick.
        let paste_seq = crate::context_menu::clipboard_sequence();
        let paste_pairs = if alive && ui::is_fs_path(&target) && commands::clipboard_has_files() {
            list::plan_transfer(&fm_core::dragdrop::clipboard_paths(), &target)
        } else {
            Vec::new()
        };
        let shell = (alive || target.len() == 3)
            .then(|| ShellFolder::split_pidl(&pidl))
            .flatten()
            .and_then(|(parent, item)| ContextMenu::for_items(&parent, &[&item], hwnd).ok());
        if let Some(mut menu) = shell {
            for verb in hide {
                menu.hide_verb(verb);
            }
            // In expanded mode Filebox's arranged navigation commands are in
            // the same HMENU. Explicit Windows and Shift keep the old path.
            let own = if route == MenuRoute::Expanded {
                if !own.is_empty() {
                    own.push(Entry::sep());
                }
                &own[..]
            } else {
                &[][..]
            };
            match list::track_menu_checked(
                app,
                menu,
                own,
                pt,
                route == MenuRoute::Extended,
                valid,
                || crate::context_menu::clipboard_sequence() == paste_seq,
            ) {
                Ok(Picked::Own(id)) => Some(id),
                Ok(Picked::Invoked(verb)) => {
                    if verb.eq_ignore_ascii_case("paste") {
                        (*app).undo.record(fm_core::undo::Op::Transfer(paste_pairs));
                    }
                    sidebar_changed(app);
                    None
                }
                _ => None,
            }
        } else if route == MenuRoute::Expanded && valid() {
            // Native provider creation can fail for drives and offline shares.
            ui::pick_entries(app, &own, pt.x, pt.y)
        } else {
            None
        }
    } else {
        picked
    };
    if !valid() {
        return;
    }
    match (picked, kind) {
        (Some(SIDE_OPEN), _) if !target.is_empty() => open_row(app, &target),
        (Some(SIDE_TAB), _) if !target.is_empty() => {
            nav::new_tab(app, Target::Name(target), false, None)
        }
        (Some(SIDE_WINDOW), _) if !target.is_empty() => {
            instance::open_new_window(&target);
        }
        (Some(SIDE_PIN), Kind::Pinned) => quick_access_verb(app, &target, "unpinfromhome"),
        (Some(SIDE_PIN), Kind::Frequent) => quick_access_verb(app, &target, "pintohome"),
        (Some(SIDE_REMOVE), Kind::Frequent) => quick_access_verb(app, &target, "removefromhome"),
        (Some(SIDE_PIN), Kind::Bookmark { label, .. }) => {
            let removed = remove_bookmark(&mut (*app).profile.bookmarks, &label, || {
                views::remove_profile_key(&(*app).profile.name, &format!("bookmark.{label}"))
                    .is_ok()
            });
            if removed {
                sidebar_changed(app);
            }
        }
        _ => {}
    }
}

/// A canonical verb ("unpinfromhome", "pintohome", "removefromhome") on the Quick Access item for `target`; beeps when the shell
/// refuses it (the item left Quick Access meanwhile). On a worker: Quick Access can hold network folders, and a
/// shell context menu needs an STA. One at a time: two quick unpins racing on the shell's Quick Access list lose one.
unsafe fn quick_access_verb(app: *mut App, target: &str, verb: &str) {
    static QUICK_ACCESS: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let hwnd = (*app).hwnd.0 as isize;
    let (target, verb) = (target.to_string(), verb.to_string());
    std::thread::spawn(move || {
        let _one = QUICK_ACCESS.lock().unwrap_or_else(|e| e.into_inner());
        let _com = ComInit::sta();
        let hwnd = HWND(hwnd as *mut c_void);
        let done = (|| {
            let qa = ShellFolder::parse(&format!("shell:{}", nav::QUICK_ACCESS)).ok()?;
            let items = qa.enumerate().ok()?;
            let item = items.iter().find(|i| i.parsing_name().eq_ignore_ascii_case(&target))?;
            ContextMenu::for_items(&qa, &[item], hwnd)
                .ok()?
                .invoke_verb(hwnd, &verb, false)
                .ok()
        })();
        unsafe {
            PostMessageW(
                Some(hwnd),
                WM_QUICK_ACCESS_DONE,
                WPARAM(done.is_some() as usize),
                LPARAM(0),
            )
        }
        .ok();
    });
}

/// The item's icon as a `px`-pixel square. The system's small icon keeps the size of the display scale the process
/// started at; scaled to another scale it shows other artwork than a fresh start (#33), so the icon is extracted at `px`.
fn small_icon(pidl: &Pidl, px: i32) -> Option<HICON> {
    use windows::Win32::UI::Shell::SHGFI_ICONLOCATION;
    let mut fi = SHFILEINFOW::default();
    let size = size_of::<SHFILEINFOW>() as u32;
    let p = PCWSTR(pidl.as_ptr() as *const u16);
    unsafe {
        SHGetFileInfoW(
            p,
            FILE_FLAGS_AND_ATTRIBUTES(0),
            Some(&mut fi),
            size,
            SHGFI_PIDL | SHGFI_ICONLOCATION,
        )
    };
    if let Some(h) = icon_at(&fi.szDisplayName, fi.iIcon, px) {
        return Some(h);
    }
    let flags = SHGFI_PIDL | SHGFI_ICON | SHGFI_SMALLICON;
    unsafe {
        SHGetFileInfoW(
            PCWSTR(pidl.as_ptr() as *const u16),
            FILE_FLAGS_AND_ATTRIBUTES(0),
            Some(&mut fi),
            size_of::<SHFILEINFOW>() as u32,
            flags,
        )
    };
    (!fi.hIcon.is_invalid()).then_some(fi.hIcon)
}

/// Icon `index` of icon file `file` (a NUL-terminated path) at `px` pixels; None for no file (an icon the shell draws
/// itself) or no size.
fn icon_at(file: &[u16], index: i32, px: i32) -> Option<HICON> {
    use windows::Win32::UI::Shell::SHDefExtractIconW;
    if px <= 0 || file.first().is_none_or(|&c| c == 0) {
        return None;
    }
    let mut h = HICON::default();
    let ok = unsafe {
        SHDefExtractIconW(
            PCWSTR(file.as_ptr()),
            index,
            0,
            Some(&mut h),
            None,
            px as u32,
        )
    }
    .is_ok();
    (ok && !h.is_invalid()).then_some(h)
}

pub(crate) fn known_folder(id: &GUID) -> Option<String> {
    unsafe {
        let p = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const c_void));
        s
    }
}

/// SFGAO_FILESYSTEM (the app does not pull in System_SystemServices for one constant).
const SFGAO_FILESYSTEM: u32 = 0x4000_0000;

/// Places on the desktop root that are neither devices nor shown elsewhere in the sidebar: This PC, Network,
/// Control Panel, Libraries, Gallery (the root also lists Home and the Recycle Bin, which are rows already).
const NOT_DEVICES: [&str; 5] = [
    ui::THIS_PC,
    "::{F02C1A0D-BE21-4350-88B0-7367FC96EF3C}",
    "::{26EE0668-A00A-44D7-9371-BEB064C98683}",
    "::{031E4825-7B94-4DC3-B131-E946B44C8DD5}",
    GALLERY,
];

/// The Gallery place of Windows 11.
const GALLERY: &str = "::{E88865EA-0E1C-4E20-9AA6-EDCD0212C87C}";

/// `path` is `dir` or inside it (case-insensitive).
fn is_under(path: &str, dir: &str) -> bool {
    let (p, d) = (
        path.to_lowercase(),
        dir.to_lowercase().trim_end_matches('\\').to_string(),
    );
    p == d || p.starts_with(&format!("{d}\\"))
}

/// Quick Access's frequent (not pinned) folders, as Explorer's jump list shows them. Slow: call off the UI thread.
pub(crate) fn frequent_folders() -> Vec<String> {
    let Ok(qa) = ShellFolder::parse(&format!("shell:{}", nav::QUICK_ACCESS)) else {
        return Vec::new();
    };
    let items = qa.enumerate().unwrap_or_default();
    items
        .iter()
        .filter(|i| {
            crate::source::named_folder(i) && i.property_bool(&home::IS_PINNED) == Some(false)
        })
        .map(|i| i.parsing_name())
        .collect()
}

fn sidebar_rows(bookmarks: &[(String, String)], hwnd: isize) -> SidebarRows {
    let dpi = unsafe { GetDpiForWindow(HWND(hwnd as *mut c_void)) };
    let mut b = SidebarRows {
        icon_px: scale(16, dpi),
        ..Default::default()
    };
    if let Ok(home) = ShellFolder::parse(settings::HOME_START) {
        b.add(
            "",
            home.name.clone(),
            home.parsing_name.clone(),
            &home.pidl,
            Kind::Place,
            false,
        );
    }
    // Gallery right under Home, when this Windows has one (Windows 11): it lists the pictures of the user's libraries.
    // Only parsed here: listing it takes a fifth of a second, which opening it pays.
    if let Ok(gallery) = ShellFolder::parse(GALLERY) {
        b.add(
            "",
            gallery.name.clone(),
            gallery.parsing_name.clone(),
            &gallery.pidl,
            Kind::Place,
            false,
        );
    }
    // A bookmark that does not answer at once (a share that is down, a folder that is gone) keeps its place plain.
    let root = ShellFolder::desktop().map(|d| d.pidl);
    for ((label, target), place) in bookmarks.iter().zip(bookmark_places(bookmarks, hwnd)) {
        match (place, &root) {
            (Some((name, pidl)), _) => b.add(
                "side.favorites",
                label.clone(),
                name,
                &pidl,
                Kind::Bookmark {
                    label: label.clone(),
                    stored_target: target.clone(),
                },
                true,
            ),
            (None, Ok(root)) => b.add_plain(label.clone(), target.clone(), root),
            (None, Err(_)) => {}
        }
    }
    // Quick Access in the shell's order and names, the pins (known folders, the Recycle Bin, the user's) before the
    // frequent folders, as Explorer lists them. Its recent files are left out, a .zip among them: the shell calls
    // that a folder too.
    if let Ok(qa) = ShellFolder::parse(&format!("shell:{}", nav::QUICK_ACCESS)) {
        let items = qa.enumerate().unwrap_or_default();
        let folders: Vec<(&ShellItem, bool)> = items
            .iter()
            .filter(|i| crate::source::named_folder(i))
            .map(|i| (i, i.property_bool(&home::IS_PINNED) != Some(false)))
            .collect();
        for pinned in [true, false] {
            for (item, _) in folders.iter().filter(|(_, p)| *p == pinned) {
                let kind = if pinned { Kind::Pinned } else { Kind::Frequent };
                b.add(
                    "side.favorites",
                    item.display_name(),
                    item.parsing_name(),
                    &qa.child_pidl(item),
                    kind,
                    true,
                );
            }
        }
    }
    // The Recycle Bin is always a Favorites row; the dedupe skips it when Quick Access pinned it.
    if let Ok(f) = ShellFolder::parse("shell:RecycleBinFolder") {
        b.add(
            "side.favorites",
            f.name.clone(),
            f.parsing_name.clone(),
            &f.pidl,
            Kind::Place,
            true,
        );
    }
    let cloud = ui::cloud_roots();
    if let Ok(pc) = ShellFolder::parse("shell:MyComputerFolder") {
        // This PC itself heads its section, as Explorer's navigation pane node does.
        b.add(
            "side.this_pc",
            pc.name.clone(),
            pc.parsing_name.clone(),
            &pc.pidl,
            Kind::Place,
            false,
        );
        // Drives, phones and other devices; not the user folders This PC shows too.
        let mut items: Vec<ShellItem> = pc.enumerate().unwrap_or_default();
        items.retain(|i| {
            let p = i.parsing_name();
            i.attributes(SFGAO_FILESYSTEM) == 0 || (p.len() == 3 && p.ends_with(":\\"))
        });
        items.sort_by_key(|i| i.parsing_name());
        for d in &items {
            b.add(
                "side.this_pc",
                d.display_name(),
                d.parsing_name(),
                &pc.child_pidl(d),
                Kind::Place,
                false,
            );
        }
        // Devices: what the desktop root adds besides files and the shell's own places (Phone Link phones, Linux).
        if let Some(root) = pc.parent() {
            let desktops: Vec<String> = [FOLDERID_Desktop, FOLDERID_PublicDesktop]
                .iter()
                .filter_map(known_folder)
                .collect();
            let profile = known_folder(&FOLDERID_Profile).unwrap_or_default();
            for item in root
                .enumerate()
                .unwrap_or_default()
                .iter()
                .filter(|i| i.is_folder() && !i.is_hidden())
            {
                let (p, label) = (item.parsing_name(), item.display_name());
                let skip = NOT_DEVICES.iter().any(|n| p.eq_ignore_ascii_case(n))
                    || desktops.iter().any(|d| is_under(&p, d))
                    || p.eq_ignore_ascii_case(&profile)
                    || cloud.iter().any(|(l, _)| l.eq_ignore_ascii_case(&label));
                if !skip {
                    b.add(
                        "side.devices",
                        label,
                        p,
                        &root.child_pidl(item),
                        Kind::Place,
                        true,
                    );
                }
            }
        }
    }
    for (label, path) in cloud {
        if let Ok(f) = ShellFolder::parse(path) {
            b.add(
                "side.cloud",
                label.clone(),
                f.parsing_name.clone(),
                &f.pidl,
                Kind::Place,
                false,
            );
        }
    }
    // Libraries, as one row, when the shell has any (Explorer's nav pane option is not read).
    if let Ok(f) = ShellFolder::parse("shell:Libraries")
        && f.enumerate().is_ok_and(|v| !v.is_empty())
    {
        b.add(
            "",
            f.name.clone(),
            f.parsing_name.clone(),
            &f.pidl,
            Kind::Place,
            false,
        );
    }
    if let Ok(f) = ShellFolder::parse("shell:NetworkPlacesFolder") {
        b.add(
            "side.network",
            f.name.clone(),
            f.parsing_name.clone(),
            &f.pidl,
            Kind::Place,
            false,
        );
    }
    b
}

/// The width each of `n` side-by-side left panes, `gap` apart, gets when the splitter after them is dragged to `x`.
fn pane_width_at(x: i32, n: i32, gap: i32) -> i32 {
    (x - (n - 1).max(0) * gap) / n.max(1)
}

fn hit(r: &RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

unsafe fn split_at(app: *mut App, x: i32, y: i32) -> Option<Split> {
    let p = &(*app).panes;
    if hit(&p.split_tree, x, y) {
        Some(Split::Tree)
    } else if hit(&p.split_preview, x, y) {
        Some(Split::Preview)
    } else if crate::dual::on(app).is_some_and(|d| hit(&d.split, x, y)) {
        Some(Split::Dual)
    } else {
        crate::column_browser::divider_at(app, x, y).map(Split::Column)
    }
}

/// Splitter hit zones already belong to the workspace plan. Paint just
/// their central separator, leaving the wider resize target unchanged.
pub(crate) unsafe fn paint_dividers(
    app: *mut App,
    dc: windows::Win32::Graphics::Gdi::HDC,
    dpi: u32,
) {
    let a = &*app;
    let t = &a.theme;
    for gap in [a.panes.split_tree, a.panes.split_preview] {
        theme::paint_divider(dc, gap, true, t, dpi);
    }
    if let Some(d) = a.dual.as_ref().filter(|d| d.on) {
        let r = d.split;
        theme::paint_divider(dc, r, r.bottom - r.top >= r.right - r.left, t, dpi);
    }
    crate::column_browser::paint_dividers(app, dc, dpi);
}

/// WM_SETCURSOR over the main window's own client area: the resize cursor on a splitter.
pub(crate) unsafe fn on_set_cursor(app: *mut App) -> bool {
    let mut pt = POINT::default();
    let _ = GetCursorPos(&mut pt);
    // MapWindowPoints honors mirrored (WS_EX_LAYOUTRTL) client coordinates,
    // unlike ScreenToClient. Mouse LPARAM and projected hit rects use this
    // same coordinate space.
    let _ = MapWindowPoints(None, Some((*app).hwnd), std::slice::from_mut(&mut pt));
    if let Some(s) = (*app).panes.drag.or_else(|| split_at(app, pt.x, pt.y)) {
        let across = matches!(s, Split::Dual)
            && crate::dual::on(app)
                .is_some_and(|d| d.split.bottom - d.split.top < d.split.right - d.split.left);
        if let Ok(c) = LoadCursorW(None, if across { IDC_SIZENS } else { IDC_SIZEWE }) {
            SetCursor(Some(c));
        }
        return true;
    }
    false
}

fn point(lparam: LPARAM) -> (i32, i32) {
    (lparam.0 as i16 as i32, (lparam.0 >> 16) as i16 as i32)
}

pub(crate) unsafe fn on_button_down(app: *mut App, lparam: LPARAM) {
    let (x, y) = point(lparam);
    if let Some(s) = split_at(app, x, y) {
        if let Split::Column(i) = s
            && !crate::column_browser::begin_resize(app, i, x)
        {
            return;
        }
        (*app).panes.drag = Some(s);
        SetCapture((*app).hwnd);
    }
}

pub(crate) unsafe fn on_button_double_click(app: *mut App, lparam: LPARAM) {
    let (x, y) = point(lparam);
    if let Some(Split::Column(i)) = split_at(app, x, y)
        && crate::column_browser::reset_widths(app, i)
    {
        ui::layout(app);
    }
}

pub(crate) unsafe fn on_mouse_move(app: *mut App, lparam: LPARAM) {
    let Some(split) = (*app).panes.drag else {
        return;
    };
    let (x, y) = point(lparam);
    if matches!(split, Split::Column(_)) {
        match crate::column_browser::resize_to(app, x) {
            Some(true) => ui::layout(app),
            Some(false) => {}
            None => cancel_column_drag(app),
        }
        return;
    }
    let a = &mut *app;
    let dpi = GetDpiForWindow(a.hwnd) as i32;
    let mut rc = RECT::default();
    let _ = GetClientRect(a.hwnd, &mut rc);
    match split {
        Split::Tree => {
            let n = a.session.show_sidebar as i32
                + (a.session.show_tree && a.panes.tree.is_some()) as i32;
            let w = pane_width_at(x, n, a.panes.gap);
            // Stored at 100 % text: the inverse of the preferred input's growth in `layout`.
            a.session.tree_width =
                clamp_width(w * 96 * 100 / dpi / left_growth(theme::text_scale()));
        }
        Split::Preview => a.session.preview_width = clamp_width((rc.right - x) * 96 / dpi),
        Split::Dual => crate::dual::drag_to(app, x, y),
        Split::Column(_) => unreachable!(),
    }
    ui::layout(app);
}

/// End only the transient column capture when its tab/path/geometry changes.
pub(crate) unsafe fn cancel_column_drag(app: *mut App) {
    if matches!((*app).panes.drag, Some(Split::Column(_))) {
        finish_drag(app, false);
    } else {
        crate::column_browser::end_resize(app);
    }
}

/// WM_LBUTTONUP and WM_CAPTURECHANGED end a drag. Only traditional pane
/// preferences are persisted; hierarchy widths are tab-local intent.
pub(crate) unsafe fn end_drag(app: *mut App) {
    finish_drag(app, true);
}

unsafe fn finish_drag(app: *mut App, reconcile: bool) {
    if let Some(split) = (*app).panes.drag.take() {
        if matches!(split, Split::Column(_)) {
            crate::column_browser::end_resize(app);
        }
        if GetCapture() == (*app).hwnd {
            let _ = ReleaseCapture();
        }
        if matches!(split, Split::Column(_)) {
            if reconcile {
                // Drop capture-only frozen pitches exactly once, outside
                // the synchronous ReleaseCapture/WM_CAPTURECHANGED chain.
                SetTimer(Some((*app).hwnd), crate::TIMER_RELAYOUT, 1, None);
            }
        } else {
            nav::session_changed(app);
        }
    }
}

// ---- preview -------------------------------------------------------------------------------------

/// Selection changed: refresh the preview once the selection settles.
pub(crate) unsafe fn schedule_preview(app: *mut App) {
    if inspector_visible(app) {
        SetTimer(Some((*app).hwnd), TIMER_PREVIEW, 150, None);
        stop_hover(app);
    }
}

/// The pointer moved over a list item (None: it is over empty space). Every move restarts the timer, so the
/// prefetch only fires once the pointer has been still.
pub(crate) unsafe fn set_hover(app: *mut App, item: Option<usize>) {
    (*app).panes.hover = item;
    let _ = KillTimer(Some((*app).hwnd), TIMER_HOVER);
    if item.is_some() && (*app).session.show_preview && inspector_visible(app) {
        SetTimer(
            Some((*app).hwnd),
            TIMER_HOVER,
            (*app).profile.hover_preview_ms,
            None,
        );
    }
}

/// Selection change and navigation cancel a pending prefetch.
pub(crate) unsafe fn stop_hover(app: *mut App) {
    (*app).panes.hover = None;
    let _ = KillTimer(Some((*app).hwnd), TIMER_HOVER);
}

/// TIMER_HOVER: warm the preview cache for the item still under the pointer. The work runs on a thread; nothing is shown.
pub(crate) unsafe fn prefetch_hovered(app: *mut App) {
    let Some(i) = (*app).panes.hover else { return };
    let Some(item) = listing(app).and_then(|l| l.items.get(i).map(|it| (l, it))) else {
        return;
    };
    let (l, item) = item;
    let parsing = item.parsing_name();
    if item.is_folder() || !ui::is_fs_path(&parsing) {
        return;
    }
    let path = PathBuf::from(&parsing);
    if !fm_core::preview::prefetchable(path.extension().and_then(|e| e.to_str()).unwrap_or("")) {
        return;
    }
    preview_pane::prefetch(
        path,
        l.folder.child_pidl(item),
        preview_pane::request_size((*app).panes.preview),
    );
}

/// The focused item if it is selected, else the first selected one; None without a selection.
unsafe fn focused_selected(app: *mut App) -> Option<usize> {
    let list = (*app).list;
    if SendMessageW(list, LVM_GETSELECTEDCOUNT, None, None).0 == 0 {
        return None;
    }
    let mut i = SendMessageW(
        list,
        LVM_GETNEXTITEM,
        Some(WPARAM(usize::MAX)),
        Some(LPARAM(LVNI_FOCUSED as isize)),
    )
    .0;
    let selected = |i: isize| {
        SendMessageW(
            list,
            LVM_GETITEMSTATE,
            Some(WPARAM(i as usize)),
            Some(LPARAM(LVIS_SELECTED.0 as isize)),
        )
        .0 != 0
    };
    if i < 0 || !selected(i) {
        i = SendMessageW(
            list,
            LVM_GETNEXTITEM,
            Some(WPARAM(usize::MAX)),
            Some(LPARAM(LVNI_SELECTED as isize)),
        )
        .0;
    }
    usize::try_from(i).ok()
}

fn subject_of(l: &Listing, item: &ShellItem) -> preview_pane::Subject {
    subject_in(&l.folder.folder, &l.folder.pidl, item)
}

/// `subject_of` for `item` of the folder `folder` at `pidl`.
fn subject_in(folder: &IShellFolder, pidl: &Pidl, item: &ShellItem) -> preview_pane::Subject {
    let parsing = item.parsing_name();
    let (_, type_col) = size_and_type_columns(folder);
    preview_pane::Subject {
        path: ui::is_fs_path(&parsing).then(|| PathBuf::from(&parsing)),
        abs_pidl: unsafe {
            Pidl::from_raw(windows::Win32::UI::Shell::ILCombine(
                Some(pidl.as_ptr()),
                Some(item.pidl.as_ptr()),
            ))
        },
        name: item.display_name(),
        is_folder: item.is_folder(),
        size: if item.is_folder() { None } else { item.size() },
        type_text: type_col.map(|c| item.detail(c)).unwrap_or_default(),
    }
}

/// Shows the focused (else first) selected item, or nothing without a selection.
pub(crate) unsafe fn update_preview(app: *mut App) {
    if !inspector_visible(app) {
        (*app).panes.remote.stop();
        return;
    }
    let mut copying = None;
    if (*app).session.show_details {
        update_details(app);
    } else if (*app).session.show_preview {
        let subject = (|| {
            if let Some(Source::Archive(a)) = source(app) {
                return member_subject(app, a, focused_selected(app)?);
            }
            if let Some(Source::Sftp(v)) = source(app) {
                return crate::sftp_view::preview(app, v, focused_selected(app)?);
            }
            if let Some(Source::Search(_)) = source(app) {
                return search_subject(app, focused_selected(app)?).map(|(_, s)| s);
            }
            let i = focused_selected(app)?;
            let l = listing(app)?;
            if crate::connect::is_ftp(&l.folder.parsing_name) {
                // Copies first: the shell calls that follow may pump, and what runs then may replace the listing.
                let row = ListRow {
                    i,
                    folder: l.folder.folder.clone(),
                    pidl: l.folder.pidl.clone(),
                    item: l.items.get(i)?.clone(),
                };
                return remote_subject(
                    app,
                    row,
                    (crate::connect::redact(&l.folder.parsing_name), l.id),
                    &mut copying,
                );
            }
            Some(subject_of(l, l.items.get(i)?))
        })();
        preview_pane::show((*app).panes.preview, subject);
    }
    // The selection moved on, the folder changed or the pane closed: a copy for another file stops.
    if (*app)
        .panes
        .remote
        .active
        .as_ref()
        .is_some_and(|(k, _)| copying.as_ref() != Some(k))
    {
        (*app).panes.remote.stop();
    }
}

/// Row `i` of a listing, copied out of it: the folder's object and PIDL, and the item.
struct ListRow {
    i: usize,
    folder: IShellFolder,
    pidl: Pidl,
    item: ShellItem,
}

/// The extension the preview's copy of FTP file `name` gets, so the pane reads it as what it is: a picture or text
/// within MEMBER_MAX (as an archive member), with a plain extension (letters and digits). None for any other file.
pub(crate) fn remote_ext(name: &str, size: Option<u64>) -> Option<String> {
    use fm_core::preview;
    let ext = std::path::Path::new(name).extension()?.to_str()?;
    let plain = ext.len() <= 16 && ext.chars().all(|c| c.is_ascii_alphanumeric());
    let shown = preview::is_image(ext) || preview::kind(ext) == preview::Kind::Text;
    (plain && shown && size.is_none_or(|n| n <= archive_view::MEMBER_MAX))
        .then(|| ext.to_ascii_lowercase())
}

/// What the preview shows of `row` of an FTP folder: a picture or text file once a worker has copied it (`Remote`),
/// through the shell's own stream for it; until then nothing (the shell's thumbnail of an FTP item would be read on
/// this thread). `at`: the folder's parsing name without the password, and the listing's id. `copying` gets the
/// remote file the preview waits for.
unsafe fn remote_subject(
    app: *mut App,
    row: ListRow,
    at: (String, u64),
    copying: &mut Option<String>,
) -> Option<preview_pane::Subject> {
    let ListRow {
        i,
        folder,
        pidl,
        item,
    } = row;
    let mut subject = subject_in(&folder, &pidl, &item);
    let ext = (!subject.is_folder)
        .then(|| remote_ext(&item.file_name(), subject.size))
        .flatten();
    // The calls above may have let a reload in: shown only while the row still holds this item.
    source::same_row(app, (*app).active, i, &pidl, &item.pidl)?;
    let Some(ext) = ext else {
        return subject.is_folder.then_some(subject);
    };
    let name = item.file_name();
    // What the listing says of it now: a copy of the same file as listed before it changed is never shown.
    let modified = item
        .property_time(&PKEY_DATE_MODIFIED)
        .map(|t| (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime));
    let key = format!("{}\n{name}\n{:?}\n{modified:?}", at.0, subject.size);
    let r = &mut (*app).panes.remote;
    r.of_listing(at.1);
    if let Some((path, _)) = r.copies.get(&key) {
        (subject.abs_pidl, subject.path, subject.name) =
            (archive_view::path_pidl(path)?, Some(path.clone()), name);
        return Some(subject);
    }
    *copying = Some(key.clone());
    if r.active.as_ref().is_some_and(|(k, _)| *k == key) {
        return None;
    }
    let dir = r.dir()?;
    r.stop();
    r.made += 1;
    let path = dir.join(format!("{}.{ext}", r.made));
    let stop = std::sync::Arc::new(AtomicBool::new(false));
    r.active = Some((key.clone(), stop.clone()));
    let (abs, hwnd, listing) = (subject.abs_pidl, (*app).hwnd.0 as isize, at.1);
    std::thread::spawn(move || {
        use std::os::windows::fs::OpenOptionsExt;
        let _com = ComInit::sta();
        let stopped = || stop.load(Ordering::Relaxed);
        let copied = fm_core::item::copy_stream(&abs, archive_view::MEMBER_MAX, &path, &stopped)
            .is_ok()
            && !stopped();
        // Held from here on: others may read it, never write, rename or delete it.
        let held = copied
            .then(|| {
                std::fs::OpenOptions::new()
                    .read(true)
                    .share_mode(windows::Win32::Storage::FileSystem::FILE_SHARE_READ.0)
                    .open(&path)
                    .ok()
            })
            .flatten();
        let given_back = match held {
            Some(file) => REMOTE_COPY
                .post_while(
                    hwnd,
                    WM_REMOTE_COPY,
                    (key, listing, path.clone(), file),
                    || !stopped(),
                )
                .err()
                .map(|v| drop(v.3)),
            None => Some(()),
        };
        if given_back.is_some() {
            let _ = std::fs::remove_file(&path);
        }
    });
    None
}

/// Search row `i` as its item (parsed again on this thread) and what the panes show of it.
unsafe fn search_subject(app: *mut App, i: usize) -> Option<(ShellItem, preview_pane::Subject)> {
    let Some(Source::Search(s)) = source(app) else {
        return None;
    };
    let r = s.rows.get(i)?;
    let item = source::search_item(app, i)?;
    let parsing = item.parsing_name();
    let subject = preview_pane::Subject {
        path: ui::is_fs_path(&parsing).then(|| PathBuf::from(&parsing)),
        abs_pidl: source::row_pidl(r),
        name: item.display_name(),
        is_folder: r.is_folder,
        size: r.bytes,
        type_text: r.kind.clone(),
    };
    Some((item, subject))
}

/// Archive row `i` once extracted under `archive_view::show_dir`: pictures and text only. One not extracted yet is
/// extracted on a worker, which asks for the preview again when done; until then, and for other members, nothing.
unsafe fn member_subject(
    app: *mut App,
    a: &source::ArchiveView,
    i: usize,
) -> Option<preview_pane::Subject> {
    let e = a.rows.get(i)?;
    if !archive_view::showable(e, true) {
        return None;
    }
    let root = archive_view::show_dir(&a.listing.archive);
    let Some(path) = archive_view::cached_member(&root, e) else {
        let (archive, e, hwnd) = (a.listing.archive.clone(), e.clone(), (*app).hwnd.0 as isize);
        std::thread::spawn(move || {
            // Only a file of the listed size: anything else would ask again forever.
            let done =
                archive_view::extract_into(&archive, &e, &archive_view::show_dir(&archive)).is_ok();
            if done {
                // As the preview timer firing: the UI thread shows the selection again.
                let _ = PostMessageW(
                    Some(HWND(hwnd as *mut c_void)),
                    WM_TIMER,
                    WPARAM(TIMER_PREVIEW),
                    LPARAM(0),
                );
            }
        });
        return None;
    };
    Some(preview_pane::Subject {
        abs_pidl: archive_view::path_pidl(&path)?,
        path: Some(path),
        name: e.name.clone(),
        is_folder: false,
        size: Some(e.size),
        type_text: archive_view::ArchiveListing::detail(e, 2),
    })
}

// ---- details -------------------------------------------------------------------------------------

/// What the details pane is about: the folder, one item or several.
pub(crate) enum Info {
    Folder {
        name: String,
        count: usize,
    },
    One {
        name: String,
        type_text: String,
        size: Option<u64>,
        modified: Option<String>,
        created: Option<String>,
    },
    Many {
        count: usize,
        bytes: Option<u64>,
    },
}

pub(crate) fn details_text(info: &Info) -> preview_pane::DetailsText {
    let size = |b: u64| statusbar::format_size(b);
    match info {
        Info::Folder { name, count } => preview_pane::DetailsText {
            heading: name.clone(),
            sub: trn("status.items", *count as u64),
            rows: Vec::new(),
        },
        Info::One {
            name,
            type_text,
            size: bytes,
            modified,
            created,
        } => {
            let mut rows = Vec::new();
            rows.extend(bytes.map(|b| (tr("preview.size"), size(b))));
            rows.extend(modified.clone().map(|m| (tr("preview.date_modified"), m)));
            rows.extend(created.clone().map(|c| (tr("preview.date_created"), c)));
            preview_pane::DetailsText {
                heading: name.clone(),
                sub: type_text.clone(),
                rows,
            }
        }
        Info::Many { count, bytes } => preview_pane::DetailsText {
            heading: trf("preview.items_selected", &[("n", count)]),
            sub: String::new(),
            rows: bytes.map(|b| (tr("preview.total_size"), size(b))).into_iter().collect(),
        },
    }
}

const PKEY_DATE_MODIFIED: windows::Win32::Foundation::PROPERTYKEY =
    windows::Win32::Foundation::PROPERTYKEY {
        fmtid: GUID::from_u128(0xB725F130_47EF_101A_A5F1_02608C9EEBAC),
        pid: 14,
    };
const PKEY_DATE_CREATED: windows::Win32::Foundation::PROPERTYKEY =
    windows::Win32::Foundation::PROPERTYKEY {
        fmtid: GUID::from_u128(0xB725F130_47EF_101A_A5F1_02608C9EEBAC),
        pid: 15,
    };

/// A UTC FILETIME as the local short date and time.
fn format_time(ft: &windows::Win32::Foundation::FILETIME) -> Option<String> {
    let mut flags = FDTF_SHORTDATE | FDTF_SHORTTIME;
    let mut buf = [0u16; 128];
    let n = unsafe { SHFormatDateTimeW(ft, Some(&mut flags as *mut u32), &mut buf) };
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    (n > 0).then(|| preview_pane::strip_marks(&String::from_utf16_lossy(&buf[..end])))
}

/// The details pane for the selection: text from the listing's items, the picture and the dimensions from workers.
pub(crate) unsafe fn update_details(app: *mut App) {
    // The load's completion schedules the refresh.
    if cur(app).loading.is_some() {
        return;
    }
    let selected = SendMessageW((*app).list, LVM_GETSELECTEDCOUNT, None, None).0 as usize;
    let l = listing(app);
    // A folder's item, or a search result's; with whether its folder is on the network.
    let one = if selected == 1 {
        focused_selected(app).and_then(|i| match source(app) {
            Some(Source::Shell(l)) => l.items.get(i).map(|it| {
                (
                    it.clone(),
                    subject_of(l, it),
                    ui::is_remote(&l.folder.parsing_name),
                )
            }),
            Some(Source::Search(_)) => search_subject(app, i).map(|(it, s)| (it, s, false)),
            _ => None,
        })
    } else {
        None
    };
    let (info, subject, dims) = if selected >= 2 {
        (
            Info::Many {
                count: selected,
                bytes: ui::selected_bytes(app, selected),
            },
            None,
            false,
        )
    } else if let Some((item, sub, remote_folder)) = one {
        let remote = remote_folder || ui::is_remote(&item.parsing_name());
        let dims = !sub.is_folder
            && !remote
            && sub.path.as_ref().is_some_and(|p| {
                fm_core::preview::is_image(p.extension().and_then(|e| e.to_str()).unwrap_or(""))
            });
        let time = |key| item.property_time(key).and_then(|t| format_time(&t));
        let info = Info::One {
            name: sub.name.clone(),
            type_text: sub.type_text.clone(),
            size: sub.size,
            modified: time(&PKEY_DATE_MODIFIED),
            created: time(&PKEY_DATE_CREATED),
        };
        (info, (!remote).then_some(sub), dims)
    } else {
        let info = Info::Folder {
            name: l.map_or_else(|| cur(app).name.clone(), |l| l.folder.name.clone()),
            count: source(app).map_or(0, |s| s.len()),
        };
        let subject =
            l.filter(|l| !ui::is_remote(&l.folder.parsing_name))
                .map(|l| preview_pane::Subject {
                    path: ui::is_fs_path(&l.folder.parsing_name)
                        .then(|| PathBuf::from(&l.folder.parsing_name)),
                    abs_pidl: l.folder.pidl.clone(),
                    name: l.folder.name.clone(),
                    is_folder: true,
                    size: None,
                    type_text: String::new(),
                });
        (info, subject, false)
    };
    preview_pane::show_details((*app).panes.preview, subject, details_text(&info), dims);
}

/// Shell column indices of System.Size and System.ItemTypeText (column titles are localized, keys are not).
pub(crate) fn size_and_type_columns(folder: &IShellFolder) -> (Option<u32>, Option<u32>) {
    // PKEY_Size is (STORAGE, 12), PKEY_ItemTypeText is (SUMMARY, 11).
    const STORAGE: GUID = GUID::from_u128(0xB725F130_47EF_101A_A5F1_02608C9EEBAC);
    const SUMMARY: GUID = GUID::from_u128(0x28636AA6_953D_11D2_B5D6_00C04FD918D0);
    let (mut size, mut kind) = (None, None);
    let Ok(f2) = folder.cast::<IShellFolder2>() else {
        return (None, None);
    };
    for c in 0..128 {
        let mut key = windows::Win32::Foundation::PROPERTYKEY::default();
        if unsafe { f2.MapColumnToSCID(c, &mut key) }.is_err() {
            break;
        }
        match (key.fmtid, key.pid) {
            (STORAGE, 12) => size = size.or(Some(c)),
            (SUMMARY, 11) => kind = kind.or(Some(c)),
            _ => {}
        }
        if size.is_some() && kind.is_some() {
            break;
        }
    }
    (size, kind)
}

/// "12 KB", "12.345 KB", "1,024 bytes" -> bytes. Separators are dropped whatever the locale.
// shortcut: a decimal size ("1,5 MB") reads as 15 MB; Explorer's Size column shows whole KB for files
#[cfg(test)]
mod bookmark_remove_tests {
    use super::remove_bookmark;

    #[test]
    fn a_refused_persist_keeps_the_bookmark() {
        let mut bookmarks = vec![
            ("Report #1".to_string(), "C:\\reports".to_string()),
            ("中文 报告".to_string(), "C:\\cn".to_string()),
        ];
        let before = bookmarks.clone();
        assert!(!remove_bookmark(&mut bookmarks, "Report #1", || false));
        assert_eq!(bookmarks, before);
    }

    #[test]
    fn a_persisted_removal_drops_only_that_label() {
        let mut bookmarks = vec![
            ("Report #1".to_string(), "C:\\reports".to_string()),
            ("中文 报告".to_string(), "C:\\cn".to_string()),
        ];
        assert!(remove_bookmark(&mut bookmarks, "Report #1", || true));
        assert_eq!(bookmarks, [("中文 报告".to_string(), "C:\\cn".to_string())]);
    }
}

#[cfg(test)]
#[path = "panes_tests.rs"]
mod tests;

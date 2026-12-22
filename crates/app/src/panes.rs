//! Side panes: the places sidebar and the shell's folder tree (either, both or none) left of the list, the preview right
//! of it, and the splitters between them: the 8 px gaps around the content cards.
//! Pane visibility and widths live in the session (widths in 96-DPI pixels; the sidebar uses the tree's width).

use std::sync::atomic::{AtomicBool, Ordering};

use rexplorer_core::i18n::{tr, trf, trn};
use rexplorer_core::tree::{self, TreePane};
use windows::Win32::Graphics::Gdi::ScreenToClient;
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
use crate::sidebar::{self, Row};
use crate::ui::Entry;

/// A folder was picked in the tree; it waits in TREE_SELECT.
pub(crate) const WM_TREE_SELECT: u32 = WM_APP + 3;
pub(crate) static TREE_SELECT: crate::mailbox::Mailbox<Box<Pidl>> = crate::mailbox::Mailbox::new();
/// The sidebar worker built its rows; they wait in SIDEBAR_ROWS.
pub(crate) const WM_SIDEBAR_ROWS: u32 = WM_APP + 8;
pub(crate) static SIDEBAR_ROWS: crate::mailbox::Mailbox<Box<SidebarRows>> =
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
    /// The left region currently solves as an overlay (window too narrow to dock).
    pub left_overlay: bool,
    /// The overlay is explicitly open; closed is the default so a narrow window
    /// never has navigation permanently covering the files.
    pub overlay_open: bool,
    /// Index for index with the sidebar's rows.
    pub sidebar_places: Vec<Place>,
    /// The list item under the pointer and whether a WM_MOUSELEAVE is pending for it.
    pub hover: Option<usize>,
    pub hover_tracking: bool,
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
                .join(format!("rexplorer-ftp-{}-{nonce:016x}", std::process::id()));
            self.dir = rexplorer_core::item::private_dir(&dir).is_ok().then_some(dir);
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
    let app_ptr = app as usize;
    let plan: tree::PlanDrop =
        Box::new(move |data, dest| Some(list::record_drop(app_ptr, data, dest)));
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
            .unwrap_or_else(rexplorer_core::import_explorer::expand_to_open_folder);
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
            .map(|s| rexplorer_core::com::take_cotaskmem_string(s))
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

/// Folder tree: shown right of the sidebar, or alone when the sidebar is off.
pub(crate) unsafe fn toggle_tree(app: *mut App) {
    let s = &mut (*app).session;
    s.show_tree = !s.show_tree;
    if s.show_tree {
        ensure_tree(app);
        sync_tree(app);
    }
    show_left(app);
}

/// Ctrl+B: the sidebar on or off; the tree stays as it is.
pub(crate) unsafe fn toggle_sidebar(app: *mut App) {
    // In overlay territory Ctrl+B opens/closes the floating navigation; the
    // session's docked preference is not touched.
    if (*app).panes.left_overlay {
        (*app).panes.overlay_open = !(*app).panes.overlay_open;
        if (*app).panes.overlay_open {
            let _ = ShowWindow((*app).sidebar, SW_SHOW);
        }
        ui::layout(app);
        return;
    }
    let s = &mut (*app).session;
    s.show_sidebar = !s.show_sidebar;
    show_left(app);
}

/// Esc closes an open navigation overlay; true when it did.
pub(crate) unsafe fn close_overlay(app: *mut App) -> bool {
    if (*app).panes.left_overlay && (*app).panes.overlay_open {
        (*app).panes.overlay_open = false;
        ui::layout(app);
        return true;
    }
    false
}

/// Shows the left panes the session asks for (the sidebar, the tree, both or none) and lays out.
pub(crate) unsafe fn show_left(app: *mut App) {
    let s = &(*app).session;
    let (tree, side) = (s.show_tree, s.show_sidebar);
    if let Some(t) = &(*app).panes.tree {
        let _ = ShowWindow(t.hwnd(), if tree { SW_SHOW } else { SW_HIDE });
    }
    let _ = ShowWindow((*app).sidebar, if side { SW_SHOW } else { SW_HIDE });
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
    let a = &mut *app;
    (a.session.show_preview, a.session.show_details) =
        right_panes(a.session.show_preview, a.session.show_details, which);
    let any = a.session.show_preview || a.session.show_details;
    // Releases a hosted preview handler and leaves details mode.
    preview_pane::show(a.panes.preview, None);
    let _ = ShowWindow(a.panes.preview, if any { SW_SHOW } else { SW_HIDE });
    ui::layout(app);
    // With both panes off it shows nothing, and stops a copy made for the preview.
    update_preview(app);
    commands::update(app);
    nav::session_changed(app);
    // The keys move no focus, so a screen reader hears the change through the pane, shown or hidden.
    let shown = if which == RightPane::Preview {
        (*app).session.show_preview
    } else {
        (*app).session.show_details
    };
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

/// Places the left pane, the list card and the preview card in the band `top..bottom` of a client `w` wide.
/// All widths come from the layout solver (logical px, converted here at the render
/// boundary): stored drag widths are preferred inputs, the solver clamps them to the
/// region bounds, and a region that cannot dock without breaking the main minimum
/// overlays the card instead of squeezing it. The left pane runs to the window's edge
/// (it is part of the frame); the cards keep the solved gap from everything.
pub(crate) unsafe fn layout(app: *mut App, top: i32, bottom: i32, w: i32) {
    let a = &mut *app;
    let dpi = GetDpiForWindow(a.hwnd);
    let h = (bottom - top).max(0);
    // Copied out: the dual placement below reborrows `app`, so no session borrow may live across it.
    let (show_sidebar, show_tree, tree_width, preview_width) = (
        a.session.show_sidebar,
        a.session.show_tree,
        a.session.tree_width,
        a.session.preview_width,
    );
    a.panes.split_tree = RECT::default();
    a.panes.split_preview = RECT::default();
    let n = show_sidebar as i32 + (show_tree && a.panes.tree.is_some()) as i32;
    let inspector = a.session.show_preview || a.session.show_details;
    let sol = crate::layout::solve(&crate::layout::Input {
        width: w * 96 / dpi.max(1) as i32,
        height: h * 96 / dpi.max(1) as i32,
        font_em: theme::font_em(),
        measured_line: theme::line(dpi) * 96 / dpi.max(1) as i32,
        density: crate::nav::listing(app).and_then(|l| l.density).unwrap_or_else(|| {
            crate::layout::Density::resolve(&a.profile.density, a.profile.compact_view)
        }),
        left_count: n,
        nav_label: nav_label_width(app, dpi),
        // Stored at 100 % text; the preferred input grows with the text as before.
        left_preferred: (tree_width > 0)
            .then(|| tree_width * left_growth(theme::text_scale()) / 100),
        inspector,
        inspector_preferred: (preview_width > 0).then_some(preview_width),
        grid_view: a.views.view.px() > 0,
        measurements: Default::default(),
    });
    // Applied-geometry snapshot for the diag log (no paths, no file names):
    // what the solver decided, readable when a layout looks wrong.
    rexplorer_core::diag::event(
        "geometry",
        format!(
            "w={} left={:?}/{} inspector={:?}/{} main={}",
            sol.main.right(),
            sol.left.mode,
            sol.left.width,
            sol.inspector.mode,
            sol.inspector.width,
            sol.main.w
        ),
    );
    let px = |dip: i32| dip * dpi as i32 / 96;
    let gap = px(sol.gap);
    a.panes.gap = gap;
    // A small solved pad around the folder content: the card never sits flush
    // against the sidebar, the chrome, or the window edge.
    let pad = px(sol.spacing.content_pad);
    let main = RECT {
        left: px(sol.main.x) + pad,
        top: top + pad,
        right: px(sol.main.right()) - pad,
        bottom: top + h - pad,
    };
    // The card first: overlay regions float over it and must end up above it.
    let card = crate::dual::place(app, main);
    let a = &mut *app;
    let (left, top, cw, ch) = (
        card.left,
        card.top,
        card.right - card.left,
        card.bottom - card.top,
    );
    let _ = MoveWindow(a.list, left, top, cw, ch, true);
    let _ = MoveWindow(a.home, left, top, cw, ch, true);
    let _ = MoveWindow(a.usage, left, top, cw, ch, true);
    a.panes.list_rect = card;
    if let Some(b) = &a.browser {
        let _ = b.set_rect(a.panes.list_rect);
        // Explorer's own window paints itself: a (jagged) region is the only way to round it.
        theme::round_corners(b.hwnd(), theme::card_radius(dpi));
    }
    if inspector {
        let pw = px(if sol.inspector.mode == crate::layout::RegionMode::Dock {
            sol.inspector.width
        } else {
            sol.inspector.overlay_width
        });
        let right = w - px(sol.spacing.outer_x);
        let _ = MoveWindow(a.panes.preview, right - pw, top, pw, h, true);
        a.panes.split_preview = RECT {
            left: right - pw - gap,
            top,
            right: right - pw,
            bottom,
        };
        if sol.inspector.mode == crate::layout::RegionMode::Overlay {
            let _ = SetWindowPos(
                a.panes.preview,
                Some(HWND_TOP),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE,
            );
        }
    }
    a.panes.left_overlay = sol.left.mode == crate::layout::RegionMode::Overlay;
    if a.panes.left_overlay && !a.panes.overlay_open {
        let _ = ShowWindow(a.sidebar, SW_HIDE);
        if let Some(t) = a.panes.tree.as_ref() {
            let _ = ShowWindow(t.hwnd(), SW_HIDE);
        }
    }
    // The sidebar, then the tree right of it; both take the one solved width, and the splitter after the last sizes both.
    if n > 0 && !(a.panes.left_overlay && !a.panes.overlay_open) {
        let tw = px(if sol.left.mode == crate::layout::RegionMode::Dock {
            sol.left.width
        } else {
            sol.left.overlay_width
        });
        let mut x = 0;
        if show_sidebar {
            let _ = MoveWindow(a.sidebar, x, top, tw, h, true);
            if sol.left.mode == crate::layout::RegionMode::Overlay {
                let _ = SetWindowPos(
                    a.sidebar,
                    Some(HWND_TOP),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE,
                );
            }
            x += tw + gap;
        }
        if show_tree {
            if let Some(t) = a.panes.tree.as_ref() {
                t.set_rect(RECT {
                    left: x,
                    top,
                    right: x + tw,
                    bottom,
                });
            }
            x += tw + gap;
        }
        a.panes.split_tree = RECT {
            left: x - gap,
            top,
            right: x,
            bottom,
        };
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
    /// A profile bookmark, by its label.
    Bookmark(String),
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
        self.rows.push(Row {
            section,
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
            section: tr("side.favorites"),
            label: label.clone(),
            target,
            icon,
            pinned: false,
            plain: true,
        });
        self.places.push(Place {
            kind: Kind::Bookmark(label),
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
    let folder_like = || rexplorer_core::archive::is_rar(p) || ShellFolder::parse(target).is_ok();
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
        if let Err(rows) = SIDEBAR_ROWS.post(hwnd, WM_SIDEBAR_ROWS, rows) {
            for i in rows.rows.iter().filter_map(|r| r.icon) {
                let _ = unsafe { DestroyIcon(i) };
            }
        }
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

#[allow(clippy::boxed_local)] // the Box is the posted message payload
pub(crate) unsafe fn on_sidebar_rows(app: *mut App, rows: Box<SidebarRows>) {
    let SidebarRows { rows, places, .. } = *rows;
    (*app).panes.sidebar_places = places;
    sidebar::set_rows((*app).sidebar, rows);
    let a = &*app;
    if let Some(t) = a.tabs.get(a.active) {
        sidebar::select(
            a.sidebar,
            t.loading.as_ref().map_or(&t.name, |l| &l.parsing),
        );
    }
    if SIDEBAR_AGAIN.swap(false, Ordering::SeqCst) {
        refresh_sidebar(app);
    }
}

const SIDE_OPEN: usize = 1;
const SIDE_TAB: usize = 2;
const SIDE_WINDOW: usize = 3;
const SIDE_PIN: usize = 4;
const SIDE_REMOVE: usize = 5;

/// Our own entries of a sidebar row's menu, and the canonical verbs of the shell's entries that must not show: ours
/// stand for them (Open stays in rexplorer), or a click on a sidebar row must never delete, cut or rename the folder.
fn side_menu(kind: &Kind) -> (Vec<Entry>, Vec<&'static str>) {
    let mut own = vec![
        Entry::new(SIDE_OPEN, tr("tb.action_open"), 0xE8E5),
        Entry::new(SIDE_TAB, tr("side.open_tab"), 0),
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
        Kind::Bookmark(_) => vec![Entry::new(SIDE_PIN, tr("side.remove_bookmark"), 0)],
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
    let (mut own, hide) = side_menu(&kind);
    let alive = answers(&target);
    // Read before the shell runs a Paste into this folder: only the names free now.
    let paste_pairs = if alive && ui::is_fs_path(&target) && commands::clipboard_has_files() {
        list::plan_transfer(&rexplorer_core::dragdrop::clipboard_paths(), &target)
    } else {
        Vec::new()
    };
    // A mapped drive that does not answer still gets its menu (Disconnect): its parent is This PC, not the share.
    let shell = (alive || target.len() == 3)
        .then(|| ShellFolder::split_pidl(&pidl))
        .flatten()
        .and_then(|(parent, item)| ContextMenu::for_items(&parent, &[&item], hwnd).ok());
    let picked = match shell {
        Some(mut menu) => {
            for verb in hide {
                menu.hide_verb(verb);
            }
            own.push(Entry::sep());
            match list::track_menu(app, menu, &own, pt) {
                Ok(Picked::Own(id)) => Some(id),
                Ok(Picked::Invoked(verb)) => {
                    if verb.eq_ignore_ascii_case("paste") {
                        (*app).undo.record(rexplorer_core::undo::Op::Transfer(paste_pairs));
                    }
                    sidebar_changed(app);
                    None
                }
                _ => None,
            }
        }
        // The shell gave no menu for the item: ours still show.
        None => ui::pick_entries(app, &own, pt.x, pt.y),
    };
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
        (Some(SIDE_PIN), Kind::Bookmark(label)) => {
            views::remove_profile_key(&(*app).profile.name, &format!("bookmark.{label}"));
            (*app).profile.bookmarks.retain(|(l, _)| *l != label);
            sidebar_changed(app);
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
                tr("side.favorites"),
                label.clone(),
                name,
                &pidl,
                Kind::Bookmark(label.clone()),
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
                    tr("side.favorites"),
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
            tr("side.favorites"),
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
            tr("side.this_pc"),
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
                tr("side.this_pc"),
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
                        tr("side.devices"),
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
                tr("side.cloud"),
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
            tr("side.network"),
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
        None
    }
}

/// WM_SETCURSOR over the main window's own client area: the resize cursor on a splitter.
pub(crate) unsafe fn on_set_cursor(app: *mut App) -> bool {
    let mut pt = POINT::default();
    let _ = GetCursorPos(&mut pt);
    let _ = ScreenToClient((*app).hwnd, &mut pt);
    if let Some(s) = split_at(app, pt.x, pt.y) {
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
        (*app).panes.drag = Some(s);
        SetCapture((*app).hwnd);
    }
}

pub(crate) unsafe fn on_mouse_move(app: *mut App, lparam: LPARAM) {
    let a = &mut *app;
    let Some(split) = a.panes.drag else { return };
    let (x, y) = point(lparam);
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
    }
    ui::layout(app);
}

/// WM_LBUTTONUP and WM_CAPTURECHANGED end a drag; the new width goes to the session.
pub(crate) unsafe fn end_drag(app: *mut App) {
    if (*app).panes.drag.take().is_some() {
        if GetCapture() == (*app).hwnd {
            let _ = ReleaseCapture();
        }
        nav::session_changed(app);
    }
}

// ---- preview -------------------------------------------------------------------------------------

/// Selection changed: refresh the preview once the selection settles.
pub(crate) unsafe fn schedule_preview(app: *mut App) {
    if (*app).session.show_preview || (*app).session.show_details {
        SetTimer(Some((*app).hwnd), TIMER_PREVIEW, 150, None);
        stop_hover(app);
    }
}

/// The pointer moved over a list item (None: it is over empty space). Every move restarts the timer, so the
/// prefetch only fires once the pointer has been still.
pub(crate) unsafe fn set_hover(app: *mut App, item: Option<usize>) {
    (*app).panes.hover = item;
    let _ = KillTimer(Some((*app).hwnd), TIMER_HOVER);
    if item.is_some() && (*app).session.show_preview {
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
    if !rexplorer_core::preview::prefetchable(
        path.extension().and_then(|e| e.to_str()).unwrap_or(""),
    ) {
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
    use rexplorer_core::preview;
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
        let copied =
            rexplorer_core::item::copy_stream(&abs, archive_view::MEMBER_MAX, &path, &stopped)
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
    let ready = |p: &std::path::Path| std::fs::metadata(p).is_ok_and(|m| m.len() == e.size);
    let path = archive_view::show_dir(&a.listing.archive).join(&e.parent).join(&e.name);
    if !ready(&path) {
        let (archive, e, hwnd) = (a.listing.archive.clone(), e.clone(), (*app).hwnd.0 as isize);
        std::thread::spawn(move || {
            // Only a file of the listed size: anything else would ask again forever.
            let done = archive_view::extract_into(&archive, &e, &archive_view::show_dir(&archive))
                .is_ok_and(|p| std::fs::metadata(p).is_ok_and(|m| m.len() == e.size));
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
    }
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
                rexplorer_core::preview::is_image(
                    p.extension().and_then(|e| e.to_str()).unwrap_or(""),
                )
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
mod tests {
    use super::*;

    #[test]
    fn regions_come_from_the_solver_not_a_local_share() {
        // The pane widths `layout` places are the solver's: stored widths are preferred
        // inputs clamped to region bounds, and a region that cannot dock overlays.
        let solve = |width, left_preferred, inspector| {
            crate::layout::solve(&crate::layout::Input {
                width,
                height: 800,
                font_em: 13.0,
                measured_line: 0,
                density: crate::layout::Density::Balanced,
                left_count: 1,
                nav_label: 112,
                left_preferred,
                inspector,
                inspector_preferred: Some(360),
                grid_view: false,
                measurements: Default::default(),
            })
        };
        let sol = solve(1240, Some(220), true);
        assert_eq!(
            (sol.left.width, sol.inspector.width),
            (220, 360),
            "stored widths kept when they fit the bounds"
        );
        assert_eq!(
            solve(1240, Some(600), false).left.width,
            sol.left.max,
            "dragged past max clamps"
        );
        let narrow = solve(500, Some(220), true);
        assert_eq!(narrow.inspector.mode, crate::layout::RegionMode::Overlay);
        assert!(
            narrow.main.w >= narrow.main_min
                || narrow.left.mode == crate::layout::RegionMode::Overlay
        );
    }

    #[test]
    fn the_splitter_follows_the_pointer_with_one_or_two_left_panes() {
        assert_eq!(pane_width_at(200, 1, 8), 200);
        // Sidebar 0..200, gap, tree 208..408: the splitter at 408.
        assert_eq!(pane_width_at(408, 2, 8), 200);
        assert_eq!(pane_width_at(200, 0, 8), 200, "no pane counts as one");
    }

    #[test]
    fn one_folder_under_two_pidls_counts_once() {
        let _com = ComInit::sta();
        let desk = ShellFolder::parse(&known_folder(&FOLDERID_Desktop).unwrap()).unwrap();
        let mut root = desk.parent().unwrap();
        while !root.pidl.is_empty() {
            root = root.parent().unwrap();
        }
        unsafe {
            assert!(
                !ILIsEqual(root.pidl.as_ptr(), desk.pidl.as_ptr()).as_bool(),
                "the namespace root and This PC's path differ as pidls"
            );
            assert!(same_folder(&root.pidl, &desk.pidl), "but name one folder");
            let temp = ShellFolder::parse(&std::env::temp_dir().to_string_lossy()).unwrap();
            assert!(!same_folder(&temp.pidl, &desk.pidl));
            let pc = ShellFolder::parse("::{20D04FE0-3AEA-1069-A2D8-08002B30309D}").unwrap();
            assert!(
                !same_folder(
                    &pc.pidl,
                    &ShellFolder::parse("::{645FF040-5081-101B-9F08-00AA002F954E}").unwrap().pidl
                ),
                "no path: pidls only"
            );
        }
    }

    // env: real shell/font state of this machine; gated where the machine cannot provide it.
    #[test]
    fn sidebar_rows_of_this_machine() {
        let _com = ComInit::mta();
        // Some Windows installs have no Home namespace; sidebar_rows omits the row there.
        if ShellFolder::parse(settings::HOME_START).is_err() {
            return;
        }
        let gone = std::env::temp_dir()
            .join(format!("rexplorer-gone-bookmark-{}", std::process::id()))
            .display()
            .to_string();
        let marks = [
            ("My downloads".to_string(), "shell:Downloads".to_string()),
            ("Gone".to_string(), gone.clone()),
        ];
        // The first build gives a bookmark 300 ms; a loaded test run may need longer, so wait for Downloads' answer here.
        let t = Instant::now();
        while bookmark_places(&marks[..1], 0)[0].is_none() && t.elapsed() < Duration::from_secs(10)
        {
            std::thread::sleep(Duration::from_millis(20));
        }
        let SidebarRows { rows, places, .. } = sidebar_rows(&marks, 0);
        let kinds: Vec<&Kind> = places.iter().map(|p| &p.kind).collect();
        let names: Vec<(&str, &str)> =
            rows.iter().map(|r| (r.section, r.target.as_str())).collect();
        assert_eq!(rows.len(), kinds.len());
        assert_eq!(
            (rows[0].section, rows[0].target.as_str()),
            ("", nav::HOME),
            "Home first, without a header: {names:?}"
        );
        // Gallery sits right under Home when the shell has one, then come the bookmarks.
        let gallery = ShellFolder::parse(GALLERY).is_ok();
        assert_eq!(
            rows.get(1).is_some_and(|r| r.target.eq_ignore_ascii_case(GALLERY)),
            gallery,
            "Gallery row iff it parses: {names:?}"
        );
        let b = 1 + usize::from(gallery);
        assert_eq!(
            (rows[b].label.as_str(), kinds[b]),
            ("My downloads", &Kind::Bookmark("My downloads".into())),
            "then bookmarks"
        );
        // A bookmark to nothing keeps its row: its label, a plain folder icon, no PIDL of its own.
        assert_eq!(
            (
                rows[b + 1].label.as_str(),
                rows[b + 1].target.as_str(),
                rows[b + 1].plain,
                kinds[b + 1]
            ),
            ("Gone", gone.as_str(), true, &Kind::Bookmark("Gone".into()))
        );
        assert!(!rows[b].plain && places[b + 1].pidl.is_empty());
        let downloads = rows[b].target.to_lowercase();
        assert_eq!(
            rows.iter().filter(|r| r.target.to_lowercase() == downloads).count(),
            1,
            "Quick Access does not repeat it"
        );
        let recycle = "::{645FF040-5081-101B-9F08-00AA002F954E}";
        // The Recycle Bin is listed once, under Favorites: pinned by Quick Access (a per-user choice) or added after it.
        let bins: Vec<usize> = rows
            .iter()
            .enumerate()
            .filter(|(_, r)| r.target.eq_ignore_ascii_case(recycle))
            .map(|(i, _)| i)
            .collect();
        assert_eq!(bins.len(), 1, "Recycle Bin once: {names:?}");
        assert_eq!(rows[bins[0]].section, "Favorites");
        // Favorites holds folders only (Quick Access also lists recent files, and a .zip among them is a folder to
        // the shell), every pin before the first frequent folder, and only pins carry the mark.
        let favorites: Vec<usize> =
            (0..rows.len()).filter(|&i| rows[i].section == "Favorites").collect();
        assert!(
            favorites.iter().all(|&i| !std::path::Path::new(&rows[i].target).is_file()),
            "no files: {names:?}"
        );
        let quick: Vec<&Kind> = favorites
            .iter()
            .map(|&i| kinds[i])
            .filter(|k| matches!(k, Kind::Pinned | Kind::Frequent))
            .collect();
        assert!(
            quick.is_sorted_by_key(|k| **k == Kind::Frequent),
            "pins first: {quick:?}"
        );
        assert!(rows.iter().zip(&kinds).all(|(r, k)| r.pinned == (**k == Kind::Pinned)));
        assert!(matches!(kinds[bins[0]], Kind::Pinned | Kind::Place));
        assert!(
            rows.iter().zip(&places).all(|(r, p)| r.plain || !p.pidl.is_empty()),
            "every row but a plain one keeps its absolute PIDL"
        );
        let libs = ShellFolder::parse("shell:Libraries")
            .and_then(|f| f.enumerate())
            .is_ok_and(|v| !v.is_empty());
        assert_eq!(
            rows.iter()
                .any(|r| r.target.eq_ignore_ascii_case("::{031E4825-7B94-4DC3-B131-E946B44C8DD5}")),
            libs,
            "Libraries row iff the shell has libraries"
        );
        assert!(
            rows.iter().any(|r| r.section == "This PC" && r.target == "C:\\"),
            "drives: {names:?}"
        );
        assert!(
            !rows
                .iter()
                .any(|r| r.section == "This PC" && r.target.len() > 3 && ui::is_fs_path(&r.target)),
            "no user folders under This PC"
        );
        assert!(
            rows.iter()
                .filter(|r| r.section == "Devices")
                .all(|r| !NOT_DEVICES.contains(&r.target.as_str()))
        );
        assert_eq!(rows.last().map(|r| r.section), Some("Network"));
        assert!(rows.iter().all(|r| r.icon.is_some()));
        for i in rows.iter().filter_map(|r| r.icon) {
            let _ = unsafe { DestroyIcon(i) };
        }
    }

    #[test]
    fn a_file_bookmark_opens_its_folder_and_nothing_else_does() {
        let _c = rexplorer_core::com::ComInit::sta();
        let dir = std::env::temp_dir().join(format!("rexplorer-file-row-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (file, zip) = (dir.join("a.txt"), dir.join("e.zip"));
        std::fs::write(&file, b"x").unwrap();
        std::fs::write(&zip, [b"PK\x05\x06".as_slice(), &[0u8; 18]].concat()).unwrap();
        let d = dir.display().to_string();
        let got = |p: &std::path::Path| file_row_folder(&p.display().to_string());
        let stream = format!("{}:y.cmd", file.display());
        let results = (
            got(&file),
            got(&dir),
            got(&zip),
            file_row_folder(&stream),
            file_row_folder("shell:Downloads"),
            file_row_folder(r"\\srv\s\a.txt"),
        );
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(
            results,
            (Some(d), None, None, None, None, None),
            "a file: its folder; a folder, a .zip, a stream, a shell name, a share: no"
        );
    }

    #[test]
    fn sidebar_menu_entries_by_kind() {
        for kind in [Kind::Place, Kind::Bookmark("b".into()), Kind::Pinned, Kind::Frequent] {
            let (own, hide) = side_menu(&kind);
            let ids: Vec<usize> = own.iter().map(|e| e.id).collect();
            assert!(
                ids.starts_with(&[SIDE_OPEN, SIDE_TAB, SIDE_WINDOW]),
                "{kind:?}: {ids:?}"
            );
            assert_eq!(ids.contains(&SIDE_PIN), kind != Kind::Place, "{kind:?}");
            assert_eq!(
                ids.contains(&SIDE_REMOVE),
                kind == Kind::Frequent,
                "{kind:?}"
            );
            for v in [
                "open",
                "opennewtab",
                "opennewwindow",
                "opennewprocess",
                "explore",
                "rename",
                "delete",
                "cut",
            ] {
                assert!(hide.contains(&v), "{kind:?} hides {v}");
            }
            let pins = ["pintohome", "unpinfromhome", "removefromhome"];
            assert_eq!(
                pins.iter().all(|v| hide.contains(v)),
                matches!(kind, Kind::Pinned | Kind::Frequent),
                "{kind:?}"
            );
            assert_eq!(
                pins.iter().any(|v| hide.contains(v)),
                matches!(kind, Kind::Pinned | Kind::Frequent),
                "{kind:?}"
            );
        }
    }

    #[test]
    fn under_a_directory() {
        assert!(is_under(r"C:\Users\v\Desktop\x", r"c:\users\v\desktop"));
        assert!(is_under(r"C:\Users\v\Desktop", r"C:\Users\v\Desktop\"));
        assert!(!is_under(r"C:\Users\v\Desktop2", r"C:\Users\v\Desktop"));
        assert!(!is_under(
            "::{B2B4A4D1-2754-4140-A2EB-9A76D9D7CDC6}",
            r"C:\Users\v\Desktop"
        ));
    }

    #[test]
    fn toggling_a_right_pane_says_which_and_whether_it_shows() {
        use RightPane::*;
        assert_eq!(toggled_note(Preview, true), "Preview pane shown");
        assert_eq!(toggled_note(Preview, false), "Preview pane hidden");
        assert_eq!(toggled_note(Details, true), "Details pane shown");
        assert_eq!(toggled_note(Details, false), "Details pane hidden");
    }

    #[test]
    fn right_panes_exclude_each_other() {
        use RightPane::*;
        assert_eq!(right_panes(false, false, Preview), (true, false));
        assert_eq!(right_panes(false, false, Details), (false, true));
        assert_eq!(right_panes(true, false, Details), (false, true));
        assert_eq!(right_panes(false, true, Preview), (true, false));
        assert_eq!(right_panes(true, false, Preview), (false, false));
        assert_eq!(right_panes(false, true, Details), (false, false));
    }

    #[test]
    fn details_text_rows() {
        let one = |size, modified: Option<&str>, created: Option<&str>| {
            details_text(&Info::One {
                name: "a.png".into(),
                type_text: "PNG File".into(),
                size,
                modified: modified.map(Into::into),
                created: created.map(Into::into),
            })
        };
        let t = one(Some(1536), Some("m"), None);
        assert_eq!((t.heading.as_str(), t.sub.as_str()), ("a.png", "PNG File"));
        assert_eq!(
            t.rows,
            vec![("Size", "1.5 KB".to_string()), ("Date modified", "m".to_string())]
        );
        let t = one(None, Some("m"), Some("c"));
        assert_eq!(
            t.rows,
            vec![("Date modified", "m".to_string()), ("Date created", "c".to_string())]
        );
        let t = details_text(&Info::Many {
            count: 3,
            bytes: Some(2048),
        });
        assert_eq!(
            (t.heading.as_str(), t.sub.as_str()),
            ("3 items selected", "")
        );
        assert_eq!(t.rows, vec![("Total size", "2.0 KB".to_string())]);
        assert!(
            details_text(&Info::Many {
                count: 3,
                bytes: None
            })
            .rows
            .is_empty()
        );
        for (n, sub) in [(0, "0 items"), (1, "1 item"), (12, "12 items")] {
            let t = details_text(&Info::Folder {
                name: "Docs".into(),
                count: n,
            });
            assert_eq!((t.heading.as_str(), t.sub.as_str()), ("Docs", sub));
            assert!(t.rows.is_empty());
        }
    }

    #[test]
    fn format_time_is_local_text() {
        use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
        use windows::Win32::System::Time::SystemTimeToFileTime;
        let st = SYSTEMTIME {
            wYear: 2024,
            wMonth: 6,
            wDay: 15,
            wHour: 12,
            ..Default::default()
        };
        let mut ft = FILETIME::default();
        unsafe { SystemTimeToFileTime(&st, &mut ft).unwrap() };
        let text = format_time(&ft).expect("a date");
        assert!(text.contains("2024"), "{text}");
        assert!(
            !text
                .chars()
                .any(|c| matches!(c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}')),
            "{text:?}"
        );
    }

    #[test]
    fn widths_clamp() {
        assert_eq!(clamp_width(10), 120);
        assert_eq!(clamp_width(300), 300);
        assert_eq!(clamp_width(5000), 600);
    }

    #[test]
    fn storage_columns_of_a_filesystem_folder() {
        let _com = ComInit::sta();
        let f = ShellFolder::parse(&std::env::temp_dir().display().to_string()).unwrap();
        let (size, kind) = size_and_type_columns(&f.folder);
        assert!(
            size.is_some() && kind.is_some(),
            "size={size:?} type={kind:?}"
        );
        assert_ne!(size, kind);
    }

    #[test]
    fn an_ftp_file_is_copied_for_the_preview_with_only_a_plain_extension_of_its_name() {
        assert_eq!(remote_ext("a.txt", Some(10)).as_deref(), Some("txt"));
        assert_eq!(
            remote_ext("p.PNG", Some(archive_view::MEMBER_MAX)).as_deref(),
            Some("png"),
            "a picture up to the limit"
        );
        assert_eq!(
            remote_ext("p.png", Some(archive_view::MEMBER_MAX + 1)),
            None,
            "larger than an archive member may be"
        );
        assert_eq!(
            remote_ext("doc.pdf", Some(1)),
            None,
            "only pictures and text"
        );
        for bad in ["", "txt", "x.", "x.t?t", "x.tx t", "x.txt:s"] {
            assert_eq!(remote_ext(bad, Some(1)), None, "{bad:?}");
        }
        // The copy's name is the app's own: a device name or a path in the server's name is never on disk.
        assert_eq!(remote_ext("NUL.txt", None).as_deref(), Some("txt"));
        assert_eq!(remote_ext("..\\COM1.jpg", None).as_deref(), Some("jpg"));
    }

    #[test]
    fn the_copies_are_of_one_listing_and_cannot_be_written_over() {
        use std::os::windows::fs::OpenOptionsExt;
        let mut r = Remote::default();
        let dir = r.dir().expect("a fresh folder");
        assert!(dir.file_name().is_some_and(|n| {
            n.to_string_lossy()
                .starts_with(&format!("rexplorer-ftp-{}-", std::process::id()))
        }));
        r.of_listing(7);
        let path = dir.join("1.txt");
        std::fs::write(&path, "remote text").unwrap();
        let file = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(windows::Win32::Storage::FileSystem::FILE_SHARE_READ.0)
            .open(&path)
            .unwrap();
        r.copies.insert("ftp://h/docs/\na.txt".into(), (path.clone(), file));
        assert!(
            std::fs::write(&path, "replaced").is_err(),
            "nothing else writes a copy while it is kept"
        );
        assert!(
            std::fs::remove_file(&path).is_err()
                && std::fs::rename(&path, dir.join("2.txt")).is_err()
        );
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "remote text",
            "the pane reads it"
        );
        assert!(
            !r.copies.contains_key("ftp://h/docs/\nA.txt"),
            "a name that differs in case is another file"
        );
        r.of_listing(7);
        assert_eq!(r.copies.len(), 1);
        r.of_listing(8);
        assert!(
            r.copies.is_empty() && !path.exists(),
            "another listing (F5) copies again"
        );
        let _ = std::fs::remove_dir_all(dir);
    }
}

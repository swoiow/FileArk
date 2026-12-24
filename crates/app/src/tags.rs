//! Tags and notes on file system items (crates\core\src\tags.rs has the file's format and its rules): this window's copy
//! of tags.txt, the commands "Tags and note..." and "Remove tags and note", their Undo, and the entries following an item
//! renamed or moved (by filebox, or seen by a shell change notification of a folder a tab shows).
//!
//! The file lives beside folders.txt and is kept as folders.txt is: read when it changed since this window last read or
//! wrote it (a listing shown, the window activated, a command), and written once per change, read again first with
//! this window's changes replayed over it, so two windows never undo each other. A cell reads memory only.
//! shortcut: the file is read and written on the UI thread, as folders.txt is; it is small (20,000 items at most) and in
//! the profile folder. Move it to a worker if a profile on a slow share makes that felt.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use fm_core::i18n::tr;
use fm_core::tags::{self, Change, ColorLabel, Parsed, Saved, Tagged, Tags};
use fm_core::undo::Op;

use super::*;
use crate::own_cols::Own;

#[derive(Default)]
pub(crate) struct Store {
    tags: Tags,
    has_colors: bool,
    color_revision: u64,
    // Bounded, visible-row-only cache. Never persist display geometry or PIDLs.
    color_cache: std::collections::HashMap<(u64, u64, usize), Option<tags::ColorLabel>>,
    // A watched rename can be the first half of an editor saving via a backup.
    recent: Vec<(std::time::Instant, String, String, tags::Entry)>,
    /// Changes not written yet (the file could not be read or written): replayed over it at the next write.
    pending: Vec<Change>,
    /// tags.txt is from a newer filebox: nothing of it is shown and nothing is written to it.
    newer: bool,
    /// The file's last write time when this window last read or wrote it (Some(None): not there); None: never read.
    seen: Option<Option<SystemTime>>,
}

/// Why a change was not saved.
#[derive(Debug, PartialEq)]
pub(crate) enum Refused {
    Newer,
    /// The file could not be read or written: the change stays in this window and goes with the next write.
    Unsaved,
    /// No new change was accepted; existing disk and pending edits remain intact.
    Limit,
}

pub(crate) fn file() -> PathBuf {
    crate::session::folders_path().with_file_name("tags.txt")
}

fn modified(p: &Path) -> Option<SystemTime> {
    std::fs::metadata(p).and_then(|m| m.modified()).ok()
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

enum Disk {
    Read(Tags),
    Newer,
    TooLarge,
    /// Refused or locked: left alone.
    Unreadable,
}

fn read(p: &Path) -> Disk {
    match fm_core::settings::read_bytes_limited(p, tags::MAX_STORE_BYTES) {
        Ok(b) => match Tags::parse(&b) {
            Parsed::Items(t) => Disk::Read(t),
            Parsed::Newer(_) => Disk::Newer,
            Parsed::TooLarge => Disk::TooLarge,
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Disk::Read(Tags::default()),
        Err(e) if e.kind() == std::io::ErrorKind::FileTooLarge => Disk::TooLarge,
        Err(_) => Disk::Unreadable,
    }
}

/// Serialize read/modify/write across processes. Only a short wait on the UI thread.
fn lock_store(p: &Path) -> std::io::Result<std::fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    if let Some(dir) = p.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let open = || {
        std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .share_mode(0)
            .open(p.with_extension("lock"))
    };
    for _ in 0..10 {
        match open() {
            // ERROR_SHARING_VIOLATION: another window holds it for its own write.
            Err(e) if e.raw_os_error() == Some(32) => {
                std::thread::sleep(std::time::Duration::from_millis(3))
            }
            result => return result,
        }
    }
    open()
}

/// Stable, localized display names; independent of persisted color keys.
pub(crate) fn color_name(label: Option<ColorLabel>) -> &'static str {
    tr(match label {
        None => "dlg.tags.color.none",
        Some(ColorLabel::Red) => "dlg.tags.color.red",
        Some(ColorLabel::Orange) => "dlg.tags.color.orange",
        Some(ColorLabel::Yellow) => "dlg.tags.color.yellow",
        Some(ColorLabel::Green) => "dlg.tags.color.green",
        Some(ColorLabel::Blue) => "dlg.tags.color.blue",
        Some(ColorLabel::Purple) => "dlg.tags.color.purple",
        Some(ColorLabel::Gray) => "dlg.tags.color.gray",
    })
}

/// Shared single color-dot painter for icon badges, Details and sidebar.
pub(crate) unsafe fn draw_color_dot(
    dc: HDC,
    marker: crate::layout::ColorMarker,
    label: ColorLabel,
    theme: &Theme,
    fill: u32,
    contrast_ink: u32,
) {
    let r = ui::native_rect(marker.rect);
    let side = marker.rect.w;
    if side < 3 || marker.rect.h != side {
        return;
    }
    // COLORREF (BGR). Two restrained bases provide contrast on light/dark
    // surfaces; contrast themes retain a system-native text marker.
    let palette = match label {
        ColorLabel::Red => (0x3636BE, 0x8080F3),
        ColorLabel::Orange => (0x2565A8, 0x62B9FA),
        ColorLabel::Yellow => (0x138098, 0x6BE5FA),
        ColorLabel::Green => (0x4C7B28, 0x88CA7D),
        ColorLabel::Blue => (0xBA662F, 0xF2B077),
        ColorLabel::Purple => (0xA54A82, 0xE9A7D4),
        ColorLabel::Gray => (0x686868, 0xB0B0B0),
    };
    let color = if theme.contrast.is_some() {
        contrast_ink
    } else if theme::contrast_ratio(palette.0, fill) >= theme::contrast_ratio(palette.1, fill) {
        palette.0
    } else {
        palette.1
    };
    if crate::line_icons::draw_square(dc, &r, side, |pixels, stride| {
        raster_color_dot(pixels, stride, side, marker.rim_eighths, color, fill)
    }) {
        return;
    }
    // Resource failure, nested paint or unsupported DC: retain a native
    // solid circle inside precisely the same rectangle.
    let circle = |r: RECT, ink: u32| {
        use windows::Win32::Foundation::COLORREF;
        use windows::Win32::Graphics::Gdi::{
            CreateSolidBrush,
            Ellipse,
            GetStockObject,
            NULL_PEN,
            SelectObject,
        };
        let brush = CreateSolidBrush(COLORREF(ink));
        if brush.is_invalid() {
            return;
        }
        let old = SelectObject(dc, brush.into());
        let pen = SelectObject(dc, GetStockObject(NULL_PEN));
        let _ = Ellipse(dc, r.left, r.top, r.right, r.bottom);
        SelectObject(dc, pen);
        SelectObject(dc, old);
        let _ = DeleteObject(brush.into());
    };
    if marker.rim_eighths > 0 && side >= 5 {
        circle(r, fill);
        circle(
            RECT {
                left: r.left + 1,
                top: r.top + 1,
                right: r.right - 1,
                bottom: r.bottom - 1,
            },
            color,
        );
    } else {
        circle(r, color);
    }
}

/// A circular, symmetric 4x4 coverage raster. Samples and rim use eighths
/// of a physical pixel; output BGRA is premultiplied for AlphaBlend.
/// A standalone dot has no knockout rim; the icon badge uses a thin halo
/// in the actual row fill, without obscuring other icon pixels.
fn raster_color_dot(
    pixels: &mut [u8],
    stride: usize,
    side: i32,
    rim_eighths: i32,
    color: u32,
    halo: u32,
) -> bool {
    if !(3..=128).contains(&side) {
        return false;
    }
    let width = side as usize * 4;
    if stride < width
        || pixels.len() < (side as usize - 1).saturating_mul(stride).saturating_add(width)
    {
        return false;
    }
    let outer = side * 4;
    let inner = (outer - rim_eighths.clamp(0, outer - 1)).max(1);
    let outer2 = outer * outer;
    let inner2 = inner * inner;
    let rgb = |value: u32| [(value >> 16) & 255, (value >> 8) & 255, value & 255];
    let (ink, edge) = (rgb(color), rgb(halo));
    for y in 0..side {
        for x in 0..side {
            let (mut inner_hits, mut outer_hits) = (0u32, 0u32);
            for sy in [1, 3, 5, 7] {
                for sx in [1, 3, 5, 7] {
                    let dx = x * 8 + sx - outer;
                    let dy = y * 8 + sy - outer;
                    let d2 = dx * dx + dy * dy;
                    outer_hits += u32::from(d2 <= outer2);
                    inner_hits += u32::from(d2 <= inner2);
                }
            }
            let rim = outer_hits - inner_hits;
            let p = y as usize * stride + x as usize * 4;
            for c in 0..3 {
                pixels[p + c] = ((ink[c] * inner_hits + edge[c] * rim + 8) / 16) as u8;
            }
            pixels[p + 3] = ((outer_hits * 255 + 8) / 16) as u8;
        }
    }
    true
}

#[derive(Default)]
pub(crate) struct DirectoryColors {
    pub revision: u64,
    pub colors: std::collections::HashMap<String, ColorLabel>,
}

impl DirectoryColors {
    pub(crate) fn color(&self, path: &str) -> Option<ColorLabel> {
        self.colors.get(&tags::key(path)).copied()
    }
}

impl Store {
    pub(crate) fn color_revision(&self) -> u64 {
        self.color_revision
    }

    pub(crate) fn directory_colors(&self, folder: &str) -> DirectoryColors {
        DirectoryColors {
            revision: self.color_revision,
            colors: self.tags.directory_colors(folder),
        }
    }

    pub(crate) fn get(&self, path: &str) -> Option<&tags::Entry> {
        self.tags.get(path)
    }

    /// The `tag:` search's copy of the tags (no notes).
    pub(crate) fn tagged(&self) -> Tagged {
        self.tags.tagged()
    }

    /// The worker receives only matching stored paths, never the tag store or notes.
    pub(crate) fn colored_paths(&self, color: tags::ColorLabel) -> Vec<String> {
        self.tags.colored_paths(color)
    }

    /// A cell of the Tags or Note column for `path`: the tags, or the note's first line.
    pub(crate) fn cell(&self, own: Own, path: &str) -> String {
        let Some(e) = self.tags.get(path) else {
            return String::new();
        };
        match own {
            Own::Tags => e.tags.join(", "),
            Own::Note => e.note.lines().next().unwrap_or_default().to_string(),
            Own::Sha256 | Own::Compare | Own::Color => String::new(),
        }
    }

    /// Reads the file again when it changed since this window read or wrote it; whether what is shown changed.
    pub(crate) fn fresh(&mut self) -> bool {
        self.fresh_at(&file())
    }

    fn fresh_at(&mut self, p: &Path) -> bool {
        let changed = self.read_at(p);
        if changed {
            self.refresh_colors();
        }
        changed
    }

    fn refresh_colors(&mut self) {
        self.color_revision = self.color_revision.wrapping_add(1);
        self.has_colors = self.tags.has_colors();
        self.color_cache.clear();
    }

    fn read_at(&mut self, p: &Path) -> bool {
        let m = modified(p);
        if self.seen == Some(m) {
            return false;
        }
        match read(p) {
            Disk::Read(mut t) => {
                let at = now();
                for c in &self.pending {
                    t.apply(c, at);
                }
                (self.tags, self.newer, self.seen) = (t, false, Some(m));
                true
            }
            Disk::Newer => {
                (self.tags, self.newer, self.seen) = (Tags::default(), true, Some(m));
                true
            }
            Disk::TooLarge | Disk::Unreadable => false,
        }
    }

    /// Applies `changes` and writes the file: read again first, the changes not written yet and these replayed over it.
    /// Ok(whether anything changed); nothing changed, nothing written.
    pub(crate) fn commit(&mut self, changes: Vec<Change>) -> std::result::Result<bool, Refused> {
        self.commit_at(&file(), changes)
    }

    fn commit_at(&mut self, p: &Path, changes: Vec<Change>) -> std::result::Result<bool, Refused> {
        let result = self.commit_inner(p, changes);
        self.refresh_colors();
        result
    }

    /// Keep failed writes replayable, but never accumulate an unlimited
    /// optimistic queue if the backing file remains locked or damaged.
    fn fits(pending: &[Change], changes: &[Change]) -> bool {
        let count = pending.len().saturating_add(changes.len());
        if count > tags::MAX_ITEMS {
            return false;
        }
        let size = pending.iter().chain(changes).fold(0usize, |total, c| {
            let bytes = match c {
                Change::Set { path, tags, note } => path
                    .len()
                    .saturating_add(note.len())
                    .saturating_add(tags.len().saturating_mul(size_of::<String>()))
                    .saturating_add(tags.iter().fold(0usize, |n, tag| n.saturating_add(tag.len()))),
                Change::SetColor { path, .. } => path.len(),
                Change::Move { from, to } => from.len().saturating_add(to.len()),
            };
            total.saturating_add(bytes).saturating_add(size_of::<Change>())
        });
        size <= tags::MAX_STORE_BYTES
    }

    fn defer(&mut self, changes: Vec<Change>, at: u64) -> std::result::Result<bool, Refused> {
        if !Self::fits(&self.pending, &changes) {
            return Err(Refused::Limit);
        }
        let mut next = self.tags.clone();
        let mut changed = false;
        for c in &changes {
            changed |= next.apply(c, at);
        }
        if !changed {
            return Ok(false);
        }
        if next.format().is_none() {
            return Err(Refused::Limit);
        }
        self.tags = next;
        self.pending.extend(changes);
        Err(Refused::Unsaved)
    }

    fn commit_inner(
        &mut self,
        p: &Path,
        changes: Vec<Change>,
    ) -> std::result::Result<bool, Refused> {
        let at = now();
        if !Self::fits(&[], &changes) {
            return Err(Refused::Limit);
        }
        let _lock = match lock_store(p) {
            Ok(lock) => lock,
            Err(_) => return self.defer(changes, at),
        };
        let mut base = match read(p) {
            Disk::Read(t) => t,
            Disk::Newer => {
                (self.tags, self.newer, self.seen) = (Tags::default(), true, Some(modified(p)));
                return Err(Refused::Newer);
            }
            Disk::TooLarge => return Err(Refused::Limit),
            Disk::Unreadable => return self.defer(changes, at),
        };
        self.newer = false;
        let mut changed = false;
        for c in self.pending.iter().chain(&changes) {
            changed |= base.apply(c, at);
        }
        if !changed {
            // Already so on disk (another window wrote it, or the same move came twice): nothing to write.
            (self.tags, self.seen) = (base, Some(modified(p)));
            self.pending.clear();
            return Ok(false);
        }
        let Some(text) = base.format() else {
            return Err(Refused::Limit);
        };
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let written = fm_core::settings::write_atomic(p, text).is_ok();
        if written {
            self.tags = base;
            self.pending.clear();
            self.seen = Some(modified(p));
            Ok(true)
        } else if Self::fits(&self.pending, &changes) {
            self.tags = base;
            self.pending.extend(changes);
            Err(Refused::Unsaved)
        } else {
            Err(Refused::Limit)
        }
    }
}

unsafe fn store<'a>(app: *mut App) -> &'a mut Store {
    &mut (*app).tags
}

/// The color marker uses the same store as tags and notes, but a bounded
/// projection of only visible rows. A cache miss may call the Shell; never
/// hold a listing or store reference across that call. Err means the row
/// changed while the Shell pumped messages; the renderer must abandon it.
pub(crate) unsafe fn row_color(
    app: *mut App,
    p: &crate::dual::PaneRef,
    row: usize,
) -> std::result::Result<Option<tags::ColorLabel>, ()> {
    if !store(app).has_colors {
        return Ok(None);
    }
    let Some(src) = nav::source_of(app, p.tab) else {
        return Ok(None);
    };
    let item = match src {
        Source::Shell(l) if !nav::is_home(l) && ui::is_fs_path(&l.folder.parsing_name) => {
            l.items.get(row)
        }
        Source::Search(s) => s.rows.get(row).map(|r| &r.item),
        _ => None,
    };
    let Some(item) = item else {
        return Ok(None);
    };
    let generation = src.content_generation();
    let key = (generation.0, generation.1, item.pidl.as_ptr() as usize);
    if let Some(&color) = store(app).color_cache.get(&key) {
        return Ok(color);
    }
    let item = item.clone();
    let identity = crate::context_menu::row(src, row).ok_or(())?;
    let tab = (&*app)
        .tabs
        .get(p.tab)
        .and_then(crate::context_menu::TabIdentity::capture)
        .ok_or(())?;
    let path = item.parsing_name();
    if !(&*app).tabs.get(p.tab).is_some_and(|t| tab.matches(t))
        || nav::source_of(app, p.tab)
            .and_then(|s| crate::context_menu::row(s, row))
            .as_ref()
            != Some(&identity)
        || crate::dual::pane_of(app, p.list)
            .is_none_or(|other| other.tab != p.tab || other.views.view != p.views.view)
    {
        return Err(());
    }
    let s = store(app);
    let color = s.get(&path).and_then(|e| e.color);
    if s.color_cache.len() >= 512 {
        s.color_cache.clear();
    }
    s.color_cache.insert(key, color);
    Ok(color)
}

/// Redraws the cells from the store: both lists of dual pane, which may show the same files.
pub(crate) const TIMER_COLORS: usize = 19;

unsafe fn color_projection_stale(app: *mut App, tab: usize) -> bool {
    let revision = (*app).tags.color_revision();
    nav::listing_of(app, tab).is_some_and(|l| nav::colors_stale(l, revision))
        || matches!(nav::source_of(app, tab), Some(Source::Search(s)) if s.color.is_some() && s.color_revision != revision)
}

/// Reproject edited labels in visible listings on their own panes, outside
/// tag dialogs and custom paint. Parked tabs reproject before being shown.
pub(crate) unsafe fn on_color_timer(app: *mut App) {
    if (*app).depth > 1 || crate::dual::lent(app) || !GetCapture().0.is_null() {
        SetTimer(Some((*app).hwnd), TIMER_COLORS, 50, None);
        return;
    }
    let refresh = |app: *mut App| {
        if cur(app).loading.is_none() && color_projection_stale(app, (*app).active) {
            if matches!(nav::source(app), Some(Source::Search(s)) if s.color.is_some()) {
                crate::source::refresh_colors(app);
            } else {
                crate::list::refilter(app, |_| {});
            }
        }
    };
    refresh(app);
    if crate::dual::other_tab(app).is_some_and(|t| color_projection_stale(app, t)) {
        crate::dual::lend(app, refresh);
    }
}

unsafe fn schedule_projection(app: *mut App) {
    if color_projection_stale(app, (*app).active)
        || crate::dual::other_tab(app).is_some_and(|t| color_projection_stale(app, t))
    {
        SetTimer(Some((*app).hwnd), TIMER_COLORS, 50, None);
    }
}

unsafe fn repaint(app: *mut App) {
    schedule_projection(app);
    for list in std::iter::once((*app).list).chain(crate::dual::other_list(app)) {
        let _ = InvalidateRect(Some(list), None, false);
    }
}

/// The window was activated or a listing shown: the file read again if another window wrote it, the list redrawn then.
pub(crate) unsafe fn fresh(app: *mut App) {
    if store(app).fresh() {
        repaint(app);
    } else {
        schedule_projection(app);
    }
}

/// SFGAO_FILESYSTEM: a search result inside an archive has a path-like name without it.
const SFGAO_FILESYSTEM: u32 = 0x4000_0000;

/// The selected items that can carry tags: file system items of a real folder (not This PC's drives, not a zip's
/// members: one check of the folder, as `list::selected_paths` does) or of search results (not the Recycle Bin's).
/// None when nothing is selected or one of them cannot.
pub(crate) unsafe fn selection(app: *mut App) -> Option<Vec<String>> {
    let rows = crate::list::selected_indices((*app).list);
    if rows.is_empty() || cur(app).loading.is_some() {
        return None;
    }
    let paths: Vec<String> = match crate::nav::source(app)? {
        Source::Shell(l) if !nav::is_home(l) && Path::new(&l.folder.parsing_name).is_dir() => rows
            .iter()
            .filter_map(|&i| l.items.get(i))
            .map(|it| it.parsing_name())
            .collect(),
        Source::Search(s) => rows
            .iter()
            .filter_map(|&i| s.rows.get(i))
            .filter(|r| r.item.attributes(SFGAO_FILESYSTEM) != 0)
            .map(|r| r.item.parsing_name())
            .collect(),
        _ => return None,
    };
    (paths.len() == rows.len()
        && paths.iter().all(|p| tags::path_ok(p) && !fm_core::menu::in_recycle_bin(p)))
    .then_some(paths)
}

/// Whether "Remove tags and note" has something to remove in the selection.
pub(crate) unsafe fn can_remove(app: *mut App) -> bool {
    selection(app).is_some_and(|ps| {
        ps.iter()
            .any(|p| store(app).get(p).is_some_and(|e| !e.tags.is_empty() || !e.note.is_empty()))
    })
}

/// Saves `changes`, recorded for Undo as one entry; the list redrawn. Says why when they could not be saved.
unsafe fn change(app: *mut App, changes: Vec<Change>) {
    store(app).fresh();
    let before = store(app).tags.saved_changes(&changes);
    match store(app).commit(changes) {
        Ok(false) => {}
        Ok(true) => (*app).undo.record(Op::Tags(before)),
        Err(Refused::Unsaved) => {
            (*app).undo.record(Op::Tags(before));
            message((*app).hwnd, tr("err.tags_unsaved"));
        }
        Err(Refused::Newer) => message((*app).hwnd, tr("dlg.tags.status.newer")),
        Err(Refused::Limit) => message((*app).hwnd, tr("err.tags_limit")),
    }
    repaint(app);
}

/// Ctrl+Shift+T and the menus' "Tags and note...": the dialog for the selection, its changes saved as one Undo entry.
pub(crate) unsafe fn edit(app: *mut App) {
    let Some(paths) = selection(app) else {
        let _ = MessageBeep(MB_OK);
        return;
    };
    store(app).fresh();
    let s = store(app);
    let items: Vec<crate::tags_dialog::Item> = s.tags.saved(&paths).0;
    let colors = paths.iter().map(|p| s.get(p).and_then(|e| e.color)).collect();
    let (used, read_only) = (s.tags.all_tags(), s.newer);
    let Some(changes) =
        crate::tags_dialog::run((*app).hwnd, &(*app).theme, items, colors, used, read_only)
    else {
        return;
    };
    if !changes.is_empty() {
        change(app, changes);
    }
}

/// "Remove tags and note" on the selection, as one Undo entry.
pub(crate) unsafe fn remove(app: *mut App) {
    let Some(paths) = selection(app) else {
        let _ = MessageBeep(MB_OK);
        return;
    };
    store(app).fresh();
    let changes: Vec<Change> = paths
        .into_iter()
        .filter(|p| store(app).get(p).is_some_and(|e| !e.tags.is_empty() || !e.note.is_empty()))
        .map(|path| Change::Set {
            path,
            tags: Vec::new(),
            note: String::new(),
        })
        .collect();
    if changes.is_empty() {
        let _ = MessageBeep(MB_OK);
        return;
    }
    change(app, changes);
}

/// Undo (or Redo) of a tags entry: puts `saved` back; what it replaced, for the opposite stack (empty when refused).
pub(crate) unsafe fn put_back(app: *mut App, saved: &Saved) -> Vec<Op> {
    store(app).fresh();
    let changes = saved.changes();
    let before = store(app).tags.saved_changes(&changes);
    let done = match store(app).commit(changes) {
        Ok(_) => vec![Op::Tags(before)],
        Err(Refused::Unsaved) => {
            message((*app).hwnd, tr("err.tags_unsaved"));
            vec![Op::Tags(before)]
        }
        Err(Refused::Newer) => {
            message((*app).hwnd, tr("dlg.tags.status.newer"));
            Vec::new()
        }
        Err(Refused::Limit) => {
            message((*app).hwnd, tr("err.tags_limit"));
            Vec::new()
        }
    };
    repaint(app);
    done
}

/// Items filebox renamed or moved (from, to): their entries, and those below a folder, follow. Quiet: the rename
/// itself is what the person did, and a failed write is tried again with the next change.
pub(crate) unsafe fn moved(app: *mut App, pairs: &[(String, String)]) {
    // Most renames touch nothing tagged: one look at the file's time, and no read of it then.
    store(app).fresh();
    let s = store(app);
    let changes: Vec<Change> = pairs
        .iter()
        .filter(|(f, t)| tags::path_ok(f) && tags::path_ok(t) && s.tags.any_at_or_below(f))
        .map(|(from, to)| Change::Move {
            from: from.clone(),
            to: to.clone(),
        })
        .collect();
    if !changes.is_empty() && store(app).commit(changes).is_ok_and(|c| c) {
        repaint(app);
    }
}

/// The renames and moves among undo operations just done.
pub(crate) fn moves_of(ops: &[Op]) -> Vec<(String, String)> {
    ops.iter()
        .flat_map(|op| match op {
            Op::Rename { from, to, .. } => vec![(from.clone(), to.clone())],
            Op::Moved(v) => v.iter().map(|(f, t, _)| (f.clone(), t.clone())).collect(),
            _ => Vec::new(),
        })
        .collect()
}

/// WM_SHELL_CHANGE / WM_SHELL_GONE: a rename (or a move within a volume, which the shell reports as one) of an item, or
/// of a folder, in a folder a tab watches.
pub(crate) unsafe fn on_change(app: *mut App, event: u32, items: &[fm_core::com::Pidl]) {
    use windows::Win32::UI::Shell::{
        SHCNE_RENAMEFOLDER,
        SHCNE_RENAMEITEM,
        SHGetNameFromIDList,
        SIGDN_DESKTOPABSOLUTEPARSING,
    };
    let s = store(app);
    if event & (SHCNE_RENAMEITEM.0 | SHCNE_RENAMEFOLDER.0) != 0
        && let [old, new] = items
    {
        let name = |p: &fm_core::com::Pidl| {
            SHGetNameFromIDList(p.as_ptr(), SIGDN_DESKTOPABSOLUTEPARSING)
                .ok()
                .map(|s| fm_core::com::take_cotaskmem_string(s))
        };
        if let (Some(from), Some(to)) = (name(old), name(new)) {
            s.fresh();
            let tracked = event & SHCNE_RENAMEITEM.0 != 0
                && s.get(&from).is_some()
                && !from.eq_ignore_ascii_case(&to);
            moved(app, &[(from.clone(), to.clone())]);
            if tracked && let Some(entry) = store(app).get(&to).cloned() {
                store(app).recent.push((std::time::Instant::now(), from, to, entry));
            }
        }
    }
    if !store(app).recent.is_empty() && store(app).recover_saves(&file()) {
        repaint(app);
    }
}

impl Store {
    fn recover_saves(&mut self, file: &Path) -> bool {
        self.fresh_at(file);
        let mut back = Vec::new();
        self.recent.retain(|(when, original, backup, entry)| {
            if when.elapsed().as_secs() >= 10
                || self.tags.get(backup) != Some(entry)
                || self.tags.get(original).is_some()
            {
                return false;
            }
            // A normal rename, even if a new file takes the former name, keeps its tags.
            if matches!(Path::new(backup).try_exists(), Ok(false)) && Path::new(original).is_file()
            {
                back.push(Change::Move {
                    from: backup.clone(),
                    to: original.clone(),
                });
                return false;
            }
            true
        });
        !back.is_empty() && self.commit_at(file, back).is_ok_and(|changed| changed)
    }
}

#[cfg(test)]
#[path = "tags_tests.rs"]
mod tests;

//! What a tab shows: a shell folder, the inside of a .rar archive, search results, or the embedded Explorer
//! view for folders that exist but cannot be listed. One small set of functions dispatches over them.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use fm_core::archive::{self, Entry};
use fm_core::browser::{self, EmbeddedBrowser};
use fm_core::i18n::{tr, trf};
use fm_core::query::Query;
use fm_core::search::{self, Hit};
use fm_core::tags::ColorLabel;
use fm_core::{usn, wsearch};
use windows::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL};
use windows::Win32::UI::Shell::Common::{ITEMIDLIST, SHCOLSTATE_TYPE_STR};
use windows::Win32::UI::Shell::{
    BFFM_INITIALIZED,
    BFFM_SETSELECTIONW,
    BIF_NEWDIALOGSTYLE,
    BIF_RETURNONLYFSDIRS,
    BROWSEINFOW,
    ILClone,
    ILIsEqual,
    ILRemoveLastID,
    IShellFolder,
    SHBindToParent,
    SHBrowseForFolderW,
    SHGFI_USEFILEATTRIBUTES,
    SHGetNameFromIDList,
    SHParseDisplayName,
    SIGDN_FILESYSPATH,
};
use windows::core::Interface;

use super::*;
use crate::archive_view::ArchiveListing;
use crate::mailbox::Mailbox;
use crate::nav::{Crumb, Listing, Loaded, Show, Target, cur, go, source};

/// Search results are in SEARCH_BATCH.
pub(crate) const WM_SEARCH_BATCH: u32 = WM_APP + 4;
pub(crate) static SEARCH_BATCH: Mailbox<Box<SearchBatch>> = Mailbox::new();
/// The embedded browser finished a navigation; where to is in BROWSER_NAV.
pub(crate) const WM_BROWSER_NAV: u32 = WM_APP + 5;
pub(crate) static BROWSER_NAV: Mailbox<Box<Pidl>> = Mailbox::new();
/// A worker failed (archive extraction): the text in WORKER_ERROR is shown as an error box.
pub(crate) const WM_WORKER_ERROR: u32 = WM_APP + 6;
pub(crate) static WORKER_ERROR: Mailbox<String> = Mailbox::new();
/// Most results the volume index returns per search; also the most rows a duplicate search lists.
pub(crate) const USN_LIMIT: usize = 5000;

/// Bounded shared cache; concurrent misses use the existing fallback search.
pub(crate) type UsnCache = Arc<usn::IndexCache>;

// One per tab and never copied: a Box would add a hop to every row the list reads.
#[allow(clippy::large_enum_variant)]
pub(crate) enum Source {
    Shell(Listing),
    Archive(ArchiveView),
    Search(SearchListing),
    /// The folder exists but cannot be listed: the embedded Explorer view shows it.
    Browser(BrowserPlace),
    /// More > Disk usage: the folder's sizes as a map (`usage.rs`); no list rows.
    Usage(crate::usage::UsageView),
    Sftp(crate::sftp_view::SftpView),
}

/// One directory of an archive, rows cached (the listing sorts on every `rows()` call).
pub(crate) struct ArchiveView {
    pub listing: ArchiveListing,
    pub rows: Vec<Entry>,
    pub icons: Vec<i32>,
}

pub(crate) struct SearchRow<I = ShellItem> {
    pub item: I,
    pub name: String,
    pub folder: String,
    pub kind: String,
    pub size: String,
    pub is_folder: bool,
    /// Packed system icon index of the file itself (see `ShellItem::icon_index`).
    pub icon: i32,
    pub bytes: Option<u64>,
    /// The containing folder's absolute PIDL, to parse it again on the UI thread.
    pub folder_pidl: Pidl,
    /// A duplicate search's set the row belongs to (`Dups::labels`); 0 in a search.
    pub set: usize,
    pub duplicate_stamp: Option<std::time::SystemTime>,
}

impl<I> SearchRow<I> {
    fn map_item<J>(self, map: impl FnOnce(I) -> J) -> SearchRow<J> {
        let SearchRow {
            item,
            name,
            folder,
            kind,
            size,
            is_folder,
            icon,
            bytes,
            folder_pidl,
            set,
            duplicate_stamp,
        } = self;
        SearchRow {
            item: map(item),
            name,
            folder,
            kind,
            size,
            is_folder,
            icon,
            bytes,
            folder_pidl,
            set,
            duplicate_stamp,
        }
    }
}

impl SearchRow {
    /// Retain the child and containing-folder PIDLs, not the worker's COM interface.
    pub(crate) fn into_wire(self) -> SearchRow<Pidl> {
        self.map_item(|item| item.pidl)
    }
}

/// Bind at most once per consecutive folder in a batch, only in the receiving apartment.
/// A vanished/unbindable folder cannot supply an actionable SearchRow.
pub(crate) fn bind_search_rows(rows: Vec<SearchRow<Pidl>>) -> Vec<SearchRow> {
    let mut last: Option<(Pidl, Option<IShellFolder>)> = None;
    let mut skipped = 0;
    let rows = rows
        .into_iter()
        .filter_map(|row| {
            if last.as_ref().is_none_or(|(p, _)| {
                !unsafe { ILIsEqual(p.as_ptr(), row.folder_pidl.as_ptr()) }.as_bool()
            }) {
                last = Some((
                    row.folder_pidl.clone(),
                    ShellFolder::bind_pidl(&row.folder_pidl).ok(),
                ));
            }
            let Some(parent) = last.as_ref().and_then(|(_, f)| f.as_ref()).cloned() else {
                skipped += 1;
                return None;
            };
            Some(row.map_item(|pidl| ShellItem { parent, pidl }))
        })
        .collect();
    if skipped != 0 {
        fm_core::diag::event(
            "search-bind",
            format!("{skipped} results could not be bound"),
        );
    }
    rows
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SearchOutcome {
    Complete,
    Capped,
    Cancelled,
    Partial,
}

pub(crate) struct SearchListing {
    pub needle: String,
    /// A global color collection is a result view, not a folder search.
    pub color: Option<ColorLabel>,
    /// Store revision used for the collection snapshot.
    pub color_revision: u64,
    pub root: Pidl,
    pub root_parsing: String,
    pub root_editing: String,
    pub root_crumbs: Vec<Crumb>,
    pub rows: Vec<SearchRow>,
    pub icons: Vec<i32>,
    /// Sorted column and whether descending; None is arrival order.
    pub sort: Option<(usize, bool)>,
    pub generation: u64,
    pub running: bool,
    /// "Current folder only": the root folder alone is searched, not what is below it. Kept by every search this tab
    /// makes from these results.
    pub shallow: bool,
    /// Set for the results of "Find duplicates" (no needle): files with the same contents, in sets.
    pub dups: Option<crate::dups::Dups>,
    pub(crate) cancel: Arc<AtomicBool>,
    pub(crate) outcome: Option<SearchOutcome>,
    pub(crate) retired: Arc<AtomicBool>,
}

impl SearchListing {
    /// The tab's title: the search's text, or "Duplicates".
    pub fn title(&self) -> String {
        if self.dups.is_some() {
            tr("tabs.dups").to_string()
        } else if let Some(color) = self.color {
            color_title(color)
        } else {
            trf("tabs.search", &[("needle", &self.needle)])
        }
    }

    pub fn stop(&mut self) {
        self.retire();
        if self.running {
            self.outcome = Some(SearchOutcome::Cancelled);
        }
        self.running = false;
    }

    fn retire(&self) {
        self.cancel.store(true, Ordering::Relaxed);
        self.retired.store(true, Ordering::Release);
        SEARCH_BATCH.forget_where(|batch| batch.generation == self.generation);
        SEARCH_DISPATCH.with(|q| {
            if let Some(q) = q.borrow_mut().as_mut() {
                q.retain(|batch| batch.generation != self.generation);
            }
        });
        if self.dups.is_some() {
            crate::dups::forget(self.generation);
        }
    }
}

impl Drop for SearchListing {
    fn drop(&mut self) {
        self.retire();
    }
}

pub(crate) struct BrowserPlace {
    pub pidl: Pidl,
    pub name: String,
    pub parsing: String,
    pub editing: String,
}

impl BrowserPlace {
    pub fn of(f: &ShellFolder) -> BrowserPlace {
        BrowserPlace {
            pidl: f.pidl.clone(),
            name: f.name.clone(),
            parsing: f.parsing_name.clone(),
            editing: f.editing_name.clone(),
        }
    }
}

pub(crate) struct SearchBatch {
    generation: u64,
    rows: Vec<SearchRow<Pidl>>,
    outcome: Option<SearchOutcome>,
}

fn col(index: u32, title: &str, width_chars: i32, right_align: bool) -> Column {
    Column {
        index,
        title: title.to_string(),
        width_chars,
        right_align,
        kind: SHCOLSTATE_TYPE_STR,
    }
}

fn parent_pidl(p: &Pidl) -> Option<Pidl> {
    if p.is_empty() {
        return None;
    }
    let mut p = p.clone();
    unsafe { ILRemoveLastID(Some(p.as_mut_ptr())) }.as_bool().then_some(p)
}

/// Folder options > Show file extensions: off hides the extension in the Name column of files.
pub(crate) static SHOW_EXT: AtomicBool = AtomicBool::new(true);

/// `a.tar.gz` -> `a.tar`; a leading dot is part of the name (`.gitignore` stays).
fn strip_ext(name: &str) -> &str {
    match name.rfind('.') {
        Some(i) if i > 0 => &name[..i],
        _ => name,
    }
}

/// Name column text of `e` under Show file extensions, and what a rename puts after the edited text to make the
/// whole file name (None: the text is the shell's display name, which renames as it is).
pub(crate) fn name_cell(e: &ShellItem) -> (String, Option<String>) {
    thread_local!(static NEVER: std::cell::RefCell<HashMap<String, bool>> = Default::default());
    let shown = e.in_folder_name();
    if named_folder(e) {
        return (shown, None);
    }
    let never = |ext: &str| {
        NEVER.with_borrow_mut(|m| {
            *m.entry(ext.to_lowercase())
                .or_insert_with(|| fm_core::item::never_shows_ext(ext))
        })
    };
    file_name_cell(
        shown,
        &e.file_name(),
        SHOW_EXT.load(Ordering::Relaxed),
        never,
    )
}

/// The shell's display name already follows Explorer's own "hide extensions": the extension comes from the file
/// name and is cut or added only where the display name disagrees with `show`.
fn file_name_cell(
    shown: String,
    file: &str,
    show: bool,
    never_shown: impl FnOnce(&str) -> bool,
) -> (String, Option<String>) {
    let ext = &file[strip_ext(file).len()..];
    let has = !ext.is_empty() && shown.ends_with(ext);
    if !show && has {
        (
            shown[..shown.len() - ext.len()].to_string(),
            Some(ext.to_string()),
        )
    } else if show
        && !ext.is_empty()
        && !has
        && file.strip_suffix(ext) == Some(shown.as_str())
        && !never_shown(ext)
    {
        (file.to_string(), Some(String::new()))
    } else {
        (shown, None)
    }
}

/// A folder by name: archives (.zip) are folders to the shell but files by name.
pub(crate) fn named_folder(e: &ShellItem) -> bool {
    let (folder, stream) = (
        windows::Win32::System::SystemServices::SFGAO_FOLDER.0,
        windows::Win32::System::SystemServices::SFGAO_STREAM.0,
    );
    let attrs = e.attributes(folder | stream);
    attrs & folder != 0 && attrs & stream == 0
}

/// Where a rename's selection of `e`'s Name cell ends: before the extension the cell shows, None for all of it.
pub(crate) fn rename_stem(e: &ShellItem) -> Option<usize> {
    if named_folder(e) {
        return None;
    }
    stem_len(&name_cell(e).0, &e.file_name())
}

/// The extension of `e` when its Name cell shows it (a file, extensions shown), else empty.
pub(crate) fn shown_ext(e: &ShellItem) -> String {
    if named_folder(e) {
        return String::new();
    }
    let file = e.file_name();
    let ext = &file[strip_ext(&file).len()..];
    if name_cell(e).0.ends_with(ext) {
        ext.to_string()
    } else {
        String::new()
    }
}

/// UTF-16 length of `shown` before the extension of `file` (its file name), when `shown` ends with it: rename
/// selects only that, as Explorer does.
pub(crate) fn stem_len(shown: &str, file: &str) -> Option<usize> {
    let ext = &file[strip_ext(file).len()..];
    let stem = shown.strip_suffix(ext).filter(|s| !ext.is_empty() && !s.is_empty())?;
    Some(stem.encode_utf16().count())
}

impl Source {
    /// Identity of the visible content for measurement caches: (source
    /// generation, in-place revision). A same-count replacement or filter
    /// split changes it even when `len` and the columns do not.
    pub fn content_generation(&self) -> (u64, u64) {
        use std::collections::hash_map::DefaultHasher;
        use std::hash::{Hash, Hasher};
        let hashed = |s: &str| {
            let mut h = DefaultHasher::new();
            s.hash(&mut h);
            h.finish()
        };
        match self {
            Source::Shell(l) => (l.id, l.content_gen),
            Source::Search(s) => (s.generation, s.rows.len() as u64),
            Source::Archive(a) => (hashed(&a.listing.editing_name()), a.rows.len() as u64),
            Source::Sftp(v) => (hashed(&v.url()), v.rows.len() as u64),
            Source::Browser(_) | Source::Usage(_) => (0, 0),
        }
    }

    pub fn len(&self) -> usize {
        match self {
            Source::Shell(l) => l.items.len(),
            Source::Archive(a) => a.rows.len(),
            Source::Sftp(v) => v.rows.len(),
            Source::Search(s) => s.rows.len(),
            Source::Browser(_) | Source::Usage(_) => 0,
        }
    }

    /// Text of row `i`, column `sub` (header position). Only for a source nothing can replace while a shell call
    /// pumps messages; the window's own listing goes through `row_text`.
    pub fn text(&self, i: usize, sub: usize) -> String {
        match self {
            Source::Shell(l) => match (l.items.get(i), cell_of(l, i, sub)) {
                (Some(e), Some(cell)) => cell.get().cloned().unwrap_or_else(|| {
                    let text = shell_text(e, column_of(l, sub));
                    // set, not get_or_init: a shell call that pumps messages may ask for this cell again meanwhile
                    let _ = cell.set(text.clone());
                    text
                }),
                _ => String::new(),
            },
            Source::Archive(a) => {
                a.rows.get(i).map(|e| ArchiveListing::detail(e, sub)).unwrap_or_default()
            }
            Source::Sftp(v) => v
                .rows
                .get(i)
                .map(|e| crate::sftp_view::SftpView::detail(e, sub))
                .unwrap_or_default(),
            Source::Search(s) => s
                .rows
                .get(i)
                .map(|r| match sub {
                    // shortcut: names follow Show file extensions as of the search; F5 runs it again after a change
                    0 => r.name.clone(),
                    1 => r.folder.clone(),
                    2 => r.kind.clone(),
                    _ => r.size.clone(),
                })
                .unwrap_or_default(),
            Source::Browser(_) | Source::Usage(_) => String::new(),
        }
    }

    pub fn columns(&self) -> Vec<Column> {
        match self {
            // Preserve Shell's semantic date/integer type for width protection.
            Source::Shell(l) => l.columns.clone(),
            Source::Archive(_) | Source::Sftp(_) => {
                vec![
                    col(0, tr("col.name"), 40, false),
                    col(1, tr("col.date_modified"), 20, false),
                    col(2, tr("col.type"), 20, false),
                    col(3, tr("col.size"), 12, true),
                ]
            }
            Source::Search(_) => vec![
                col(0, tr("col.name"), 40, false),
                col(1, tr("col.folder"), 60, false),
                col(2, tr("col.type"), 20, false),
                col(3, tr("col.size"), 12, true),
            ],
            Source::Browser(_) | Source::Usage(_) => Vec::new(),
        }
    }

    /// `columns().len()` without building them (asked per tile paint).
    pub fn column_count(&self) -> usize {
        match self {
            Source::Shell(l) => l.columns.len(),
            Source::Archive(_) | Source::Search(_) | Source::Sftp(_) => 4,
            Source::Browser(_) | Source::Usage(_) => 0,
        }
    }

    pub fn title(&self) -> String {
        match self {
            Source::Shell(l) => l.folder.name.clone(),
            Source::Archive(a) => a.listing.title(),
            Source::Sftp(v) => v.title(),
            Source::Search(s) => s.title(),
            Source::Browser(b) => b.name.clone(),
            Source::Usage(u) => u.title(),
        }
    }

    /// What the address bar shows; a search shows the folder it searches.
    pub fn editing_name(&self) -> String {
        match self {
            Source::Shell(l) => l.folder.editing_name.clone(),
            Source::Archive(a) => a.listing.editing_name(),
            Source::Sftp(v) => v.url(),
            Source::Search(s) if s.color.is_some() => s.title(),
            Source::Search(s) => s.root_editing.clone(),
            Source::Browser(b) => b.editing.clone(),
            Source::Usage(u) => u.editing.clone(),
        }
    }

    /// The name the session and the recent list keep; it loads this place again (a search: its folder).
    pub fn parsing_name(&self) -> String {
        match self {
            Source::Shell(l) => l.folder.parsing_name.clone(),
            Source::Archive(a) => a.listing.editing_name(),
            Source::Sftp(v) => v.url(),
            Source::Search(s) if s.color.is_some() => String::new(),
            Source::Search(s) => s.root_parsing.clone(),
            Source::Browser(b) => b.parsing.clone(),
            Source::Usage(u) => u.parsing.clone(),
        }
    }

    /// What Ctrl+Shift+E opens in Explorer: an archive's own folder, else the place itself.
    pub fn explorer_name(&self) -> String {
        match self {
            Source::Archive(a) => {
                a.listing.archive.parent().map(|p| p.display().to_string()).unwrap_or_default()
            }
            // Explorer has no SFTP; a handler another program registered for sftp: is never started from here.
            Source::Sftp(_) => String::new(),
            _ => self.parsing_name(),
        }
    }

    /// Where back/forward return to, and what a duplicated tab opens.
    pub fn location(&self) -> Target {
        match self {
            Source::Shell(l) => Target::Pidl(l.folder.pidl.clone()),
            Source::Archive(a) => Target::Name(a.listing.editing_name()),
            Source::Sftp(v) => Target::Name(v.url()),
            Source::Search(s) => Target::Pidl(s.root.clone()),
            Source::Browser(b) => Target::Pidl(b.pidl.clone()),
            Source::Usage(u) => Target::Pidl(u.pidl.clone()),
        }
    }

    /// Up: the containing folder; at an archive's root its folder; from a search the folder searched.
    pub fn parent(&self) -> Option<Target> {
        match self {
            // Home and Quick Access sit on the desktop root; Up goes to This PC, as in Explorer.
            Source::Shell(l)
                if [nav::HOME, nav::QUICK_ACCESS]
                    .iter()
                    .any(|h| l.folder.parsing_name.eq_ignore_ascii_case(h)) =>
            {
                Some(Target::Name(ui::THIS_PC.to_string()))
            }
            Source::Shell(l) => l.folder.parent_pidl().map(Target::Pidl),
            Source::Archive(a) => {
                archive_parent(&a.listing.archive, &a.listing.dir).map(Target::Name)
            }
            Source::Sftp(v) => v.parent(),
            Source::Search(s) => Some(Target::Pidl(s.root.clone())),
            Source::Browser(b) => parent_pidl(&b.pidl).map(Target::Pidl),
            // As from search results: the folder itself.
            Source::Usage(u) => Some(Target::Pidl(u.pidl.clone())),
        }
    }
}

/// Row `i`'s cell for header position `sub`; the row's cells are allocated on first use.
fn cell_of(l: &Listing, i: usize, sub: usize) -> Option<&std::cell::OnceCell<String>> {
    l.cells.get(i).and_then(|row| {
        row.get_or_init(|| vec![std::cell::OnceCell::new(); l.columns.len().max(1)].into())
            .get(sub)
    })
}

/// The shell column behind header position `sub`; None for the Name cell.
fn column_of(l: &Listing, sub: usize) -> Option<u32> {
    (sub > 0).then(|| l.columns[sub].index)
}

/// A shell row's cell text: its Name cell or a shell detail. Shell calls, which may pump messages.
fn shell_text(e: &ShellItem, column: Option<u32>) -> String {
    column.map_or_else(|| name_cell(e).0, |c| e.detail(c))
}

/// Text of row `i`, column `sub` of the active tab. A shell row's cell is worked out from copies of its item, with no
/// borrow of the listing held: the shell calls may pump messages, and a reload, a search batch or a tab change may
/// replace or drop the listing meanwhile. The text is kept only when the row still holds that item.
pub(crate) unsafe fn row_text(app: *mut App, i: usize, sub: usize) -> String {
    row_text_in(app, &mut dual::focused(app), i, sub)
}

/// `row_text` of a row of pane `p`'s tab.
pub(crate) unsafe fn row_text_in(
    app: *mut App,
    p: &mut dual::PaneRef,
    i: usize,
    sub: usize,
) -> String {
    if let Some(t) = crate::places::tile_text(app, p, i, sub) {
        return t;
    }
    let (item, folder, column) = match nav::source_of(app, p.tab) {
        Some(Source::Shell(l)) => {
            let (Some(e), Some(cell)) = (l.items.get(i), cell_of(l, i, sub)) else {
                return String::new();
            };
            // Not kept in the row's cells: a value still pending changes when it arrives.
            if let Some(own) = column_of(l, sub).and_then(crate::own_cols::Own::of) {
                let e = e.clone();
                return crate::own_cols::text(app, p, own, i, &e);
            }
            if let Some(t) = cell.get() {
                return t.clone();
            }
            (e.clone(), l.folder.pidl.clone(), column_of(l, sub))
        }
        Some(s) => return s.text(i, sub),
        None => return String::new(),
    };
    let text = shell_text(&item, column);
    if let Some(cell) =
        same_row(app, p.tab, i, &folder, &item.pidl).and_then(|l| cell_of(l, i, sub))
    {
        let _ = cell.set(text.clone());
    }
    text
}

/// Tab `t`'s listing, when it is still of `folder` and row `i` still holds `child`.
pub(crate) unsafe fn same_row<'a>(
    app: *mut App,
    t: usize,
    i: usize,
    folder: &Pidl,
    child: &Pidl,
) -> Option<&'a mut Listing> {
    let a = &mut *app;
    match a.tabs.get_mut(t)?.source.as_mut()? {
        Source::Shell(l)
            if same_pidl(&l.folder.pidl, folder)
                && l.items.get(i).is_some_and(|e| same_pidl(&e.pidl, child)) =>
        {
            Some(l)
        }
        _ => None,
    }
}

/// Whether two PIDLs hold the same bytes (a copy of an item matches it; another item, or the same one renamed, not).
pub(crate) fn same_pidl(a: &Pidl, b: &Pidl) -> bool {
    pidl_bytes(a) == pidl_bytes(b)
}

/// A PIDL's bytes: equal for a copy of an item, different for another item or the same one changed on disk.
pub(crate) fn pidl_bytes(p: &Pidl) -> &[u8] {
    use windows::Win32::UI::Shell::ILGetSize;
    let n = unsafe { ILGetSize(Some(p.as_ptr())) } as usize;
    if n == 0 {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(p.as_ptr() as *const u8, n) }
    }
}

// ---- archives ------------------------------------------------------------------------------------

/// Up from directory `dir` ("" = root) of `archive`: the parent directory, the archive's root, or its folder.
fn archive_parent(archive: &Path, dir: &str) -> Option<String> {
    match dir.rfind('\\') {
        Some(k) => Some(format!("{}\\{}", archive.display(), &dir[..k])),
        None if !dir.is_empty() => Some(archive.display().to_string()),
        None => archive.parent().map(|p| p.display().to_string()),
    }
}

/// Worker side: lists the archive and builds the crumbs (the archive's folder, the archive, its directories).
pub(crate) fn load_archive(
    archive: &Path,
    dir: &str,
) -> std::result::Result<Loaded, archive::ArchiveError> {
    let listing = archive_view::open(archive, dir)?;
    let rows: Vec<Entry> = listing.rows().into_iter().cloned().collect();
    let mut crumbs = archive
        .parent()
        .and_then(|p| ShellFolder::parse(&p.display().to_string()).ok())
        .map(|f| nav::crumbs_of(&f))
        .unwrap_or_default();
    let mut path = archive.display().to_string();
    let name = archive
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    crumbs.push(Crumb {
        name: name.clone(),
        parsing: path.clone(),
        pidl: None,
    });
    for part in listing.dir.split('\\').filter(|p| !p.is_empty()) {
        path = format!("{path}\\{part}");
        crumbs.push(Crumb {
            name: part.to_string(),
            parsing: path.clone(),
            pidl: None,
        });
    }
    let icon = sys_icon(&name, false);
    let icons = vec![ICON_UNKNOWN; rows.len()];
    Ok(Loaded {
        source: Source::Archive(ArchiveView {
            listing,
            rows,
            icons,
        }),
        crumbs,
        icon,
        unsorted: false,
    })
}

/// System image list and small icon index for a name, by extension only (no disk access).
pub(crate) fn type_icon(name: &str, dir: bool) -> (usize, i32) {
    let mut fi = SHFILEINFOW::default();
    let attr = if dir {
        FILE_ATTRIBUTE_DIRECTORY
    } else {
        FILE_ATTRIBUTE_NORMAL
    };
    let h = HSTRING::from(name);
    let flags = SHGFI_USEFILEATTRIBUTES | SHGFI_SYSICONINDEX | SHGFI_SMALLICON;
    let himl = unsafe {
        SHGetFileInfoW(
            PCWSTR(h.as_ptr()),
            attr,
            Some(&mut fi),
            size_of::<SHFILEINFOW>() as u32,
            flags,
        )
    };
    (himl, fi.iIcon)
}

/// `type_icon`, with the opening app's icon in place of the shell's blank page (that app's exe is read from disk).
pub(crate) fn sys_icon(name: &str, dir: bool) -> (usize, i32) {
    let (himl, index) = type_icon(name, dir);
    (
        himl,
        fm_core::icons::app_fallback(index, || name.to_string()),
    )
}

/// Icon-theme icon, else the system icon for the name (the system list goes into the ListView on first use).
unsafe fn name_icon(app: *mut App, p: &mut dual::PaneRef, name: &str, dir: bool) -> i32 {
    if let Some(i) = views::theme_icon_for(p.views, name, dir) {
        return i;
    }
    let (himl, index) = sys_icon(name, dir);
    if himl != 0 && !p.views.small_set {
        views::set_small_source_in(app, p, HIMAGELIST(himl as isize));
    }
    index
}

/// `item`'s system icon with its overlays, packed (`ShellItem::icon_index`). `FILEBOX_SLOW_ICON_MS` makes the
/// lookup of a file whose name holds `slow-icon` take that long first: the smoke checks' stand-in for a cold file.
pub(crate) fn shell_icon(item: &ShellItem, folder: &Pidl) -> i32 {
    static SLOW: std::sync::OnceLock<Option<u64>> = std::sync::OnceLock::new();
    if let Some(ms) = *SLOW
        .get_or_init(|| std::env::var("FILEBOX_SLOW_ICON_MS").ok().and_then(|v| v.parse().ok()))
        && item.in_folder_name().to_lowercase().contains("slow-icon")
    {
        std::thread::sleep(std::time::Duration::from_millis(ms));
    }
    item.icon_index(folder).1
}

/// Details-view small icon of row `i` of pane `p`'s tab, cached per row.
pub(crate) unsafe fn small_icon(app: *mut App, p: &mut dual::PaneRef, i: usize) -> i32 {
    // A shell row's icon comes from shell calls that may pump messages: worked out from copies as in `row_text`.
    if let Some(Source::Shell(l)) = nav::source_of(app, p.tab) {
        let (Some(&known), Some(item)) = (l.icons.get(i), l.items.get(i)) else {
            return 0;
        };
        if known != ICON_UNKNOWN {
            return known;
        }
        let (id, item, folder) = (
            item.pidl.as_ptr() as usize,
            item.clone(),
            l.folder.pidl.clone(),
        );
        // A theme's icon goes by name; the shell's own is looked up on the worker: a slow file holds only the worker.
        let icon = match views::theme_icon(p.views, &item) {
            Some(icon) => icon,
            None => match &mut p.views.row_icons {
                Some(worker) => return worker.ask(i, id, &item, &folder),
                None => shell_icon(&item, &folder),
            },
        };
        if let Some(slot) =
            same_row(app, p.tab, i, &folder, &item.pidl).and_then(|l| l.icons.get_mut(i))
        {
            *slot = icon;
        }
        return icon;
    }
    let a = &mut *app;
    let Some(tab) = a.tabs.get_mut(p.tab) else {
        return 0;
    };
    let (cache, name, dir, own): (&mut Vec<i32>, String, bool, Option<i32>) = match &mut tab.source
    {
        Some(Source::Archive(a)) => {
            let Some(e) = a.rows.get(i) else { return 0 };
            (&mut a.icons, e.name.clone(), e.is_dir, None)
        }
        Some(Source::Sftp(v)) => {
            let Some(e) = v.rows.get(i) else { return 0 };
            (&mut v.icons, e.name.clone(), e.dir, None)
        }
        Some(Source::Search(s)) => {
            let Some(r) = s.rows.get(i) else { return 0 };
            (&mut s.icons, r.name.clone(), r.is_folder, Some(r.icon))
        }
        _ => return 0,
    };
    let Some(slot) = cache.get_mut(i) else {
        return 0;
    };
    if *slot == ICON_UNKNOWN {
        *slot = match own {
            // A search row has its file's own system icon already; the name only decides on a theme or on the list source.
            Some(icon) => views::theme_icon_for(p.views, &name, dir).unwrap_or_else(|| {
                if !p.views.small_set {
                    name_icon(app, p, &name, dir);
                }
                icon
            }),
            None => name_icon(app, p, &name, dir),
        };
    }
    *slot
}

/// WM_ROW_ICON: a row's icon from the worker, into its row when that still holds the item it was asked for.
pub(crate) unsafe fn on_row_icon(app: *mut App) {
    let Some(f) = crate::row_icons::FOUND.take((*app).hwnd) else {
        return;
    };
    // Into each pane that shows the folder (each has its own worker; both panes may show one folder).
    let tabs: Vec<usize> =
        [Some((*app).active), dual::other_tab(app)].into_iter().flatten().collect();
    for t in tabs {
        let Some(slot) =
            same_row(app, t, f.row, &f.folder, &f.child).and_then(|l| l.icons.get_mut(f.row))
        else {
            continue;
        };
        *slot = f.icon;
        for p in dual::panes_showing(app, t) {
            // Most types look as their placeholder did: only a row whose icon changes is drawn again.
            if p.views.row_icons.as_mut().and_then(|r| r.answered(f.row)) != Some(f.icon) {
                SendMessageW(
                    p.list,
                    LVM_REDRAWITEMS,
                    Some(WPARAM(f.row)),
                    Some(LPARAM(f.row as isize)),
                );
            }
        }
    }
}

/// The archive popup: extract everything into a picked folder, or next to the archive.
pub(crate) unsafe fn archive_menu(app: *mut App, pt: POINT) {
    let Some(snapshot) = crate::context_menu::Snapshot::capture(app, false) else {
        return;
    };
    let Some(Source::Archive(a)) = source(app) else {
        return;
    };
    let archive = a.listing.archive.clone();
    let entries = crate::context_menu::arrange(
        "context.archive",
        vec![
            (
                "cmd.extract_all",
                crate::ui::Entry::new(1, tr("menu.source.extract_all_to"), 0),
            ),
            (
                "cmd.extract_here",
                crate::ui::Entry::new(2, tr("menu.source.extract_here"), 0),
            ),
        ],
    );
    let picked = ui::pick_entries(app, &entries, pt.x, pt.y);
    if !snapshot.current(app) {
        return;
    }
    let dest = match picked {
        Some(1) => pick_folder((*app).hwnd, archive.parent().unwrap_or(&archive)),
        Some(2) => archive.parent().map(|p| p.to_path_buf()),
        _ => None,
    };
    let Some(dest) = dest else { return };
    run_job((*app).hwnd.0 as isize, archive, ArchiveJob::Extract(dest));
}

/// Work on an archive that may need its password: open a member with its app, or extract everything.
pub(crate) enum ArchiveJob {
    Open(Entry),
    Extract(PathBuf),
}

/// A job needs the archive's password; (archive, whether the one given was wrong, the job) waits in
/// ARCHIVE_PASSWORD. The UI thread asks for it and runs the job again.
pub(crate) const WM_ARCHIVE_PASSWORD: u32 = WM_APP + 12;
pub(crate) static ARCHIVE_PASSWORD: Mailbox<Box<(PathBuf, bool, ArchiveJob)>> = Mailbox::new();

/// Runs `job` on a worker; an error goes back to window `hwnd` as a message box, a missing or wrong password as
/// WM_ARCHIVE_PASSWORD.
pub(crate) fn run_job(hwnd: isize, archive: PathBuf, job: ArchiveJob) {
    let kind = match &job {
        ArchiveJob::Open(_) => crate::jobs::Kind::ArchiveOpen,
        ArchiveJob::Extract(_) => crate::jobs::Kind::ArchiveExtract,
    };
    let Some(running) = crate::jobs::start(kind) else {
        return;
    };
    let started = std::thread::Builder::new().name("archive-job".into()).spawn(move || {
        let _running = running;
        let _com = ComInit::sta();
        let r: std::result::Result<(), archive_view::Error> = match &job {
            ArchiveJob::Open(e) => archive_view::open(&archive, "")
                .map_err(archive_view::Error::from)
                .and_then(|l| l.extract_for_open(e))
                .and_then(|p| instance::open_default_app(&p).map_err(archive_view::Error::from)),
            ArchiveJob::Extract(dest) => {
                archive::extract_all(&archive, dest, &crate::jobs::closing)
                    .map_err(archive_view::Error::from)
            }
        };
        let Err(err) = r else { return };
        if matches!(
            &err,
            archive_view::Error::Archive(archive::ArchiveError::Cancelled)
        ) {
            return;
        }
        let wrong = match &err {
            archive_view::Error::Archive(archive::ArchiveError::PasswordMissing) => Some(false),
            archive_view::Error::Archive(archive::ArchiveError::PasswordWrong) => Some(true),
            _ => None,
        };
        if let Some(wrong) = wrong {
            let _ = ARCHIVE_PASSWORD.post_while(
                hwnd,
                WM_ARCHIVE_PASSWORD,
                Box::new((archive, wrong, job)),
                || !crate::jobs::closing(),
            );
            return;
        }
        let text = match &job {
            ArchiveJob::Open(e) => trf("err.open", &[("name", &e.name), ("error", &err)]),
            ArchiveJob::Extract(_) => trf(
                "err.extract",
                &[("name", &archive.display()), ("error", &err)],
            ),
        };
        post_worker_error(hwnd, "archive", text);
    });
    if let Err(e) = started {
        post_worker_error(hwnd, "archive-start", e.to_string());
    }
}

/// No job may open an ownerless error dialog. A late error can otherwise
/// hold the operation guard indefinitely after the owner window is gone.
pub(crate) fn post_worker_error(hwnd: isize, kind: &'static str, text: String) {
    if crate::jobs::closing()
        || WORKER_ERROR
            .post_while(hwnd, WM_WORKER_ERROR, text, || !crate::jobs::closing())
            .is_err()
    {
        // Error text may carry user paths or remote names; diagnose only the owner/type.
        crash::log(&format!(
            "job: {kind} error could not reach the owner window"
        ));
    }
}

/// WM_ARCHIVE_PASSWORD: asks, and runs the job again with the password typed; Cancel drops it.
#[allow(clippy::boxed_local)] // the Box is the posted message payload
pub(crate) unsafe fn on_archive_password(app: *mut App, ask: Box<(PathBuf, bool, ArchiveJob)>) {
    let (archive, wrong, job) = *ask;
    if let Some(pw) = ask_password(app, &archive, wrong) {
        archive::set_password(&archive, pw);
        run_job((*app).hwnd.0 as isize, archive, job);
    }
}

/// The themed password prompt for `archive` (`wrong`: the last one was refused). The typed text goes straight
/// into the `Password`, which zeroes it when dropped; None when cancelled or left empty.
pub(crate) unsafe fn ask_password(
    app: *mut App,
    archive: &Path,
    wrong: bool,
) -> Option<archive::Password> {
    let name = archive
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let form = crate::connect::Form {
        title: tr("dlg.password_title").into(),
        note: Some(trf(
            if wrong {
                "dlg.password_wrong"
            } else {
                "dlg.password_note"
            },
            &[("name", &name)],
        )),
        labels: &["dlg.password_label"],
        masked: Some(0),
        ok: tr("dlg.password_ok").into(),
    };
    let text = crate::connect::form((*app).hwnd, &(*app).theme, &form)?.into_iter().next()?;
    let pw = archive::Password::from_wide(text);
    (!pw.is_empty()).then_some(pw)
}

/// `op` on this (UI) thread, asking for `archive`'s password while it needs one; None when the user cancels.
pub(crate) unsafe fn with_password<T>(
    app: *mut App,
    archive: &Path,
    op: impl Fn() -> std::result::Result<T, archive_view::Error>,
) -> Option<std::result::Result<T, archive_view::Error>> {
    loop {
        match op() {
            Err(e)
                if matches!(
                    e,
                    archive_view::Error::Archive(
                        archive::ArchiveError::PasswordMissing
                            | archive::ArchiveError::PasswordWrong
                    )
                ) =>
            {
                let wrong = matches!(
                    e,
                    archive_view::Error::Archive(archive::ArchiveError::PasswordWrong)
                );
                let pw = ask_password(app, archive, wrong)?;
                archive::set_password(archive, pw);
            }
            r => return Some(r),
        }
    }
}

/// The folder dialog of "Extract all to...", opened on `start` (the archive's folder, as Explorer's Extract all offers).
unsafe fn pick_folder(owner: HWND, start: &Path) -> Option<PathBuf> {
    unsafe extern "system" fn select(hwnd: HWND, msg: u32, _: LPARAM, start: LPARAM) -> i32 {
        if msg == BFFM_INITIALIZED {
            SendMessageW(hwnd, BFFM_SETSELECTIONW, Some(WPARAM(1)), Some(start));
        }
        0
    }
    // The API's fixed MAX_PATH display-name buffer; the path itself comes from SHGetNameFromIDList below.
    let mut name = [0u16; 260];
    let title = HSTRING::from(tr("dlg.extract_title"));
    let start = HSTRING::from(start.as_os_str());
    let bi = BROWSEINFOW {
        hwndOwner: owner,
        pszDisplayName: PWSTR(name.as_mut_ptr()),
        lpszTitle: PCWSTR(title.as_ptr()),
        ulFlags: BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE,
        lpfn: Some(select),
        lParam: LPARAM(start.as_ptr() as isize),
        ..Default::default()
    };
    let p = SHBrowseForFolderW(&bi);
    if p.is_null() {
        return None;
    }
    let p = Pidl::from_raw(p);
    // Shell-allocated, so a path over 260 characters is not cut (SHGetPathFromIDListW's buffer is MAX_PATH).
    let path = SHGetNameFromIDList(p.as_ptr(), SIGDN_FILESYSPATH).ok()?;
    Some(PathBuf::from(fm_core::com::take_cotaskmem_string(path)))
}

// ---- activation ----------------------------------------------------------------------------------

/// History is a suggestion, not a launch capability. Rebind the current
/// local file at activation: a deleted path or a replacement directory must
/// not be forwarded to a generic command/link launcher.
fn history_file_hit(path: &str) -> Option<Hit> {
    crate::visits::key(path)?;
    if !ui::is_fixed_drive(path) || !std::fs::metadata(path).ok()?.is_file() {
        return None;
    }
    hit_for_path(Path::new(path)).filter(|hit| !hit.item.is_folder())
}

/// Use the same Shell-item default verb as an ordinary file row (no raw
/// command line or extra process-launch route).
pub(crate) fn open_history_file(hwnd: HWND, path: &str) -> bool {
    let Some(hit) = history_file_hit(path) else {
        return false;
    };
    ShellFolder::from_pidl(&hit.pidl)
        .and_then(|folder| ContextMenu::for_items(&folder, &[&hit.item], hwnd))
        .and_then(|menu| menu.invoke_default(hwnd))
        .is_ok()
}

/// Enter / double-click on row `index`: open a folder (or a .rar) in place, or the file with its default app.
pub(crate) unsafe fn activate(app: *mut App, index: usize) {
    let hwnd = (*app).hwnd;
    match source(app) {
        Some(Source::Shell(l)) => {
            let Some(item) = l.items.get(index) else {
                return;
            };
            let parsing = item.parsing_name();
            if archive::is_rar(Path::new(&parsing)) && ui::is_fs_path(&parsing) {
                go(app, Target::Name(parsing), nav::History::Push);
            } else if item.is_folder() {
                go(
                    app,
                    Target::Pidl(l.folder.child_pidl(item)),
                    nav::History::Push,
                );
            } else if let Ok(menu) = ContextMenu::for_items(&l.folder, &[item], hwnd) {
                // The shell shows its own error UI when a file cannot be opened.
                if menu.invoke_default(hwnd).is_ok()
                    && crate::visits::record(crate::visits::Kind::File, &parsing)
                {
                    SetTimer(Some(hwnd), TIMER_SESSION, 2000, None);
                }
            }
        }
        Some(Source::Archive(a)) => {
            let Some(e) = a.rows.get(index).cloned() else {
                return;
            };
            let archive = a.listing.archive.clone();
            if e.is_dir {
                go(
                    app,
                    Target::Name(format!("{}\\{}", archive.display(), e.path)),
                    nav::History::Push,
                );
                return;
            }
            run_job(hwnd.0 as isize, archive, ArchiveJob::Open(e));
        }
        Some(Source::Sftp(_)) => crate::sftp_view::open(app, index),
        Some(Source::Search(s)) => {
            let Some(r) = s.rows.get(index) else { return };
            let parsing = r.item.parsing_name();
            keep_shown_search(app);
            if r.is_folder || (archive::is_rar(Path::new(&parsing)) && ui::is_fs_path(&parsing)) {
                go(app, Target::Name(parsing), nav::History::Push);
            } else if let Some(menu) = list::selection_menu(app, &[index])
                && menu.invoke_default(hwnd).is_ok()
                && crate::visits::record(crate::visits::Kind::File, &parsing)
            {
                SetTimer(Some(hwnd), TIMER_SESSION, 2000, None);
            }
        }
        _ => {}
    }
}

/// The shell menu for search rows: rows of one folder get that folder (parsed again) as their menu's parent, rows of
/// several folders one menu over their absolute PIDLs.
pub(crate) unsafe fn search_menu(app: *mut App, rows: &[usize]) -> Option<ContextMenu> {
    let Some(Source::Search(s)) = source(app) else {
        return None;
    };
    let picked: Vec<&SearchRow> = rows.iter().filter_map(|&i| s.rows.get(i)).collect();
    let first = picked.first()?;
    if picked.iter().any(|r| r.folder != first.folder) {
        let items: Vec<(&Pidl, &ShellItem)> =
            picked.iter().map(|r| (&r.folder_pidl, &r.item)).collect();
        return ContextMenu::for_scattered(&items, (*app).hwnd).ok();
    }
    let folder = ShellFolder::parse(&first.folder).ok()?;
    let items: Vec<&ShellItem> = picked.iter().map(|r| &r.item).collect();
    ContextMenu::for_items(&folder, &items, (*app).hwnd).ok()
}

// ---- search --------------------------------------------------------------------------------------

/// A re-run of search results (F5, the reload after an undo) keeps the order the user picked; a new search starts in
/// arrival order.
fn kept_sort(push: bool, old: Option<&Source>) -> Option<(usize, bool)> {
    match old {
        Some(Source::Search(s)) if !push => s.sort,
        _ => None,
    }
}

/// Starts searching tab `t`'s folder (or the folder its search covers) for `needle` on a worker thread.
/// `push` records the previous place in the history; a re-run (F5) does not.
#[allow(clippy::needless_borrow)] // the explicit borrow of a raw-pointer field silences rustc's dangerous_implicit_autorefs
pub(crate) unsafe fn start_search(app: *mut App, t: usize, needle: &str, push: bool) {
    if (&(*app).tabs)
        .get(t)
        .is_some_and(|tab| matches!(&tab.source, Some(Source::Search(s)) if s.color.is_some()))
    {
        return;
    }
    start_search_or_color(app, t, needle, push, None);
}

fn color_title(color: ColorLabel) -> String {
    format!(
        "{}: {}",
        tr("side.colors"),
        crate::tags::color_name(Some(color))
    )
}

/// A click starts a global collection; clicking the same color refreshes it.
pub(crate) unsafe fn start_color(app: *mut App, color: ColorLabel, push: bool) {
    let push = push && !matches!(source(app), Some(Source::Search(s)) if s.color == Some(color));
    start_search_or_color(app, (*app).active, "", push, Some(color));
}

/// Delayed invalidation after a tag edit; never refresh an ordinary folder
/// that the user has navigated to in the meantime.
pub(crate) unsafe fn refresh_colors(app: *mut App) {
    if let Some(Source::Search(s)) = source(app)
        && s.color_revision != (*app).tags.color_revision()
        && let Some(color) = s.color
    {
        start_color(app, color, false);
    }
}

#[allow(clippy::needless_borrow)]
unsafe fn start_search_or_color(
    app: *mut App,
    t: usize,
    needle: &str,
    push: bool,
    color: Option<ColorLabel>,
) {
    let needle = needle.trim().to_string();
    // Search results this replaces are kept with where the list was (Tab::leave).
    if push && t == (*app).active && (!needle.is_empty() || color.is_some()) {
        nav::save_view_state(app);
    }
    let query = Query::parse(&needle);
    if color.is_none() && query.is_empty() {
        return;
    }
    // Refresh the one metadata owner. Color uses a path-only snapshot, not
    // the search index or the directory walker.
    crate::tags::fresh(app);
    let color_revision = (*app).tags.color_revision();
    let paths = color.map(|c| (*app).tags.colored_paths(c));
    let query = if color.is_none() {
        query.with_deep((*app).profile.search_contents).with_tags((*app).tags.tagged())
    } else {
        query
    };
    // A collection opened from a special view (archive, map, SFTP, etc.)
    // needs a harmless Shell fallback for Up/session restoration.
    let fallback = if color.is_some()
        && !(&(*app).tabs)
            .get(t)
            .is_some_and(|tab| matches!(tab.source, Some(Source::Shell(_) | Source::Search(_))))
    {
        ShellFolder::desktop().ok()
    } else {
        None
    };
    let Some(tab) = (&mut (*app).tabs).get_mut(t) else {
        return;
    };
    let (root, root_parsing, root_editing, root_crumbs) = match &tab.source {
        Some(Source::Shell(l)) => (
            l.folder.pidl.clone(),
            l.folder.parsing_name.clone(),
            l.folder.editing_name.clone(),
            tab.crumbs.clone(),
        ),
        Some(Source::Search(s)) => (
            s.root.clone(),
            s.root_parsing.clone(),
            s.root_editing.clone(),
            s.root_crumbs.clone(),
        ),
        _ => {
            let Some(f) = fallback else {
                let _ = MessageBeep(MB_OK);
                return;
            };
            (f.pidl, f.parsing_name, f.editing_name, Vec::new())
        }
    };
    (*app).generation += 1;
    let generation = (*app).generation;
    // A load still in flight for this tab no longer lands here, nor does a change reload already armed, nor (for a
    // background tab) the watch on the folder it searches.
    tab.pending = 0;
    if color.is_some() {
        tab.latest.store(generation, Ordering::Relaxed);
        tab.column_pick = None;
        tab.column_transition = None;
    }
    tab.loading = None;
    tab.dirty = false;
    tab.watch = None;
    let old = tab.source.take();
    let sort = kept_sort(push, old.as_ref());
    let shallow = matches!(&old, Some(Source::Search(s)) if s.shallow);
    if let (true, Some(o)) = (push, old) {
        let left = tab.leave(o);
        tab.back.push(left);
        tab.forward.clear();
    } // else a previous search stops as it drops
    let cancel = Arc::new(AtomicBool::new(false));
    tab.crumbs = root_crumbs.clone();
    let title = color.map_or_else(|| trf("tabs.search", &[("needle", &needle)]), color_title);
    tab.crumbs.push(Crumb {
        name: title.clone(),
        parsing: String::new(),
        pidl: None,
    });
    tab.name = root_parsing.clone();
    // The drive's index and the Windows index answer for everything below a folder: a search of one folder skips them.
    let drive = root_parsing.chars().next().filter(|_| {
        color.is_none()
            && !shallow
            && usn::is_elevated()
            && root_parsing.len() == 3
            && root_parsing.ends_with(":\\")
    });
    let root_path = root_parsing.clone();
    let retired = Arc::new(AtomicBool::new(false));
    let s = SearchListing {
        needle: needle.clone(),
        color,
        color_revision,
        root: root.clone(),
        root_parsing,
        root_editing,
        root_crumbs,
        rows: Vec::new(),
        icons: Vec::new(),
        sort,
        generation,
        running: true,
        shallow,
        dups: None,
        cancel: cancel.clone(),
        outcome: None,
        retired: retired.clone(),
    };
    tabs::set_title((*app).strip, t, &title);
    tab.source = Some(Source::Search(s));
    if push {
        tab.transient_view = None;
    }
    if t == (*app).active {
        nav::show(app, Show::Fresh(Vec::new()));
        SetTimer(Some((*app).hwnd), TIMER_SKELETON, 120, None);
    }
    nav::session_changed(app);

    let hwnd = (*app).hwnd.0 as isize;
    if drive.is_some() && !query.has_content() {
        SetTimer(
            Some((*app).hwnd),
            crate::TIMER_USN_TRIM,
            usn::CACHE_IDLE_MS,
            None,
        );
    }
    let usn_cache = (*app).usn.clone();
    let p = &(*app).profile;
    let scope = search::Scope {
        system: p.search_system,
        archives: p.search_archives,
        recursive: !shallow,
        hidden: p.show_hidden,
        protected: p.show_protected,
    };
    let wanted = retired.clone();
    if crate::jobs::submit_search(
        move || !wanted.load(Ordering::Acquire),
        move || {
            let com = ComInit::mta();
            let post = |rows: Vec<SearchRow>, outcome: Option<SearchOutcome>| {
                let wanted = || !crate::jobs::closing() && !retired.load(Ordering::Acquire);
                let mut batch = Box::new(SearchBatch {
                    generation,
                    rows: rows.into_iter().map(SearchRow::into_wire).collect(),
                    outcome,
                });
                // A full Win32 message queue is transient. Hold at most this
                // bounded batch until delivery or retirement; a lost terminal
                // message otherwise leaves the tab's search spinner running.
                while wanted() {
                    match SEARCH_BATCH.post_bounded(hwnd, WM_SEARCH_BATCH, batch, wanted, 32) {
                        Ok(()) => return true,
                        Err(returned) => batch = returned,
                    }
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
                false
            };
            if !com.ok() {
                post(Vec::new(), Some(SearchOutcome::Partial));
                return;
            }
            if let Some(paths) = paths {
                let outcome = color_rows(paths, &cancel, |hits| post(rows_of(hits), None));
                post(Vec::new(), Some(outcome));
                return;
            }
            let mut n = 0usize;
            let capped = std::cell::Cell::new(false);
            let partial = std::cell::Cell::new(false);
            let mut sink = |mut hits: Vec<Hit>| {
                if cancel.load(Ordering::Relaxed) {
                    return;
                }
                let keep = search_admission(n, hits.len());
                hits.truncate(keep);
                n += keep;
                if n == USN_LIMIT {
                    capped.set(true);
                    cancel.store(true, Ordering::Relaxed);
                }
                if !hits.is_empty() && !post(rows_of(hits), None) {
                    partial.set(true);
                    cancel.store(true, Ordering::Relaxed);
                }
            };
            // The drive's own index knows names only: a `content:` term goes elsewhere, and plain words are never read
            // there (the Windows index and the walk look in contents).
            let names_only = query.clone().with_deep(false);
            // One canonical seen set for every producer (volume index, Windows
            // index, walk): a hit any of them gave is never listed again.
            let mut found = HashSet::new();
            let indexed = drive.is_some_and(|d| {
                !query.has_content()
                    && usn_search(&usn_cache, d, &names_only, scope, &cancel, &mut |hits| {
                        found.extend(hits.iter().map(|h| seen_key(&h.item.parsing_name())));
                        sink(hits)
                    })
                    .is_ok()
            });
            let index = (!cancel.load(Ordering::Relaxed) && ui::is_fs_path(&root_path))
                .then(wsearch::Index::open)
                .and_then(|r| r.ok())
                .filter(|ix| !shallow && ix.covers(&root_path));
            let walk = match &index {
                Some(ix) => {
                    let mut ask = |pass| {
                        ix.query(&root_path, &query, pass, &cancel, &mut |paths| {
                            sink(index_hits(paths, scope, &mut found))
                        })
                    };
                    index_part(
                        &query,
                        indexed,
                        scope.archives,
                        &mut ask,
                        &|| ix.excluded_below(&root_path),
                        &cancel,
                    )
                }
                // Without the Windows index: as an index that answers nothing.
                None => {
                    let none = || windows::core::Error::from(windows::Win32::Foundation::E_FAIL);
                    index_part(
                        &query,
                        indexed,
                        scope.archives,
                        &mut |_| Err(none()),
                        &|| Err(none()),
                        &cancel,
                    )
                }
            };
            let roots = match walk {
                Walk::Root => vec![root],
                Walk::Folders(dirs) => dirs
                    .iter()
                    .filter_map(|d| match ShellFolder::parse(d) {
                        Ok(f) => Some(f.pidl),
                        Err(_) => {
                            partial.set(true);
                            None
                        }
                    })
                    .collect(),
            };
            for r in &roots {
                if cancel.load(Ordering::Relaxed) {
                    break;
                }
                if search::walk(r, &query, scope, &cancel, &mut |hits| {
                    sink(dedup_hits(hits, &mut found))
                })
                .is_err()
                {
                    partial.set(true);
                }
            }
            let outcome = if partial.get() {
                SearchOutcome::Partial
            } else if capped.get() {
                SearchOutcome::Capped
            } else if cancel.load(Ordering::Relaxed) {
                SearchOutcome::Cancelled
            } else {
                SearchOutcome::Complete
            };
            post(Vec::new(), Some(outcome));
        },
    )
    .is_err()
    {
        on_search_batch(
            app,
            Box::new(SearchBatch {
                generation,
                rows: Vec::new(),
                outcome: Some(SearchOutcome::Partial),
            }),
        );
    }
}

fn search_admission(accepted: usize, offered: usize) -> usize {
    offered.min(USN_LIMIT.saturating_sub(accepted))
}

/// Resolve only explicit tagged items, off the UI thread. A stale record
/// stays in Tags (a disconnected drive may reappear), not in actionable rows.
fn color_rows(
    paths: Vec<String>,
    cancel: &AtomicBool,
    mut sink: impl FnMut(Vec<Hit>) -> bool,
) -> SearchOutcome {
    let mut batch = Vec::new();
    let mut n = 0;
    let mut partial = false;
    for path in paths {
        if cancel.load(Ordering::Relaxed) {
            return SearchOutcome::Cancelled;
        }
        if !fm_core::tags::path_ok(&path)
            || path.starts_with(r"\\.\")
            || fm_core::menu::in_recycle_bin(&path)
        {
            continue;
        }
        match std::fs::symlink_metadata(&path) {
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => {
                partial = true;
                continue;
            }
        }
        let Some(hit) = hit_for_path(Path::new(&path)) else {
            partial = true;
            continue;
        };
        if n == USN_LIMIT {
            return if batch.is_empty() || sink(batch) {
                SearchOutcome::Capped
            } else {
                SearchOutcome::Cancelled
            };
        }
        batch.push(hit);
        n += 1;
        if batch.len() == 64 && !sink(std::mem::take(&mut batch)) {
            return SearchOutcome::Cancelled;
        }
    }
    if cancel.load(Ordering::Relaxed) || (!batch.is_empty() && !sink(batch)) {
        SearchOutcome::Cancelled
    } else if partial {
        SearchOutcome::Partial
    } else {
        SearchOutcome::Complete
    }
}

/// Search options > "Current folder only" / "All subfolders" on the active tab's results: set, and searched again at once.
pub(crate) unsafe fn set_scope(app: *mut App, shallow: bool) {
    let needle = match &mut cur(app).source {
        Some(Source::Search(s)) if s.color.is_none() && s.shallow != shallow => {
            s.shallow = shallow;
            s.needle.clone()
        }
        _ => return,
    };
    start_search(app, (*app).active, &needle, false);
}

/// What a search walks after the indexes: its whole folder, or only these folders (none at all when the indexes
/// answered for everything).
#[derive(Clone, Debug, PartialEq)]
enum Walk {
    Root,
    Folders(Vec<String>),
}

/// The Windows Search index's part of a search of a folder it covers, `indexed` when the drive's own index already gave
/// the names. `ask` puts one question to it (Err: it could not answer), `left_out` names the folders below that its
/// rules leave out (AppData in a profile). Names come first, then a second question adds the files whose contents hold
/// the words. Archives are walked into, which the index does not do. A failed names question walks the whole folder,
/// as without the index; so does a failed contents question when the contents are read (`content:`, or a plain word
/// with "Search file contents" on; else a plain word keeps the names it has). The drive's own index knows names only:
/// after it, contents still read are asked of the Windows index and the left-out folders walked. Otherwise only the
/// left-out folders are walked. Once `cancel` is set (the result limit, or a newer search) nothing more is asked or walked.
fn index_part(
    query: &Query,
    indexed: bool,
    archives: bool,
    ask: &mut dyn FnMut(wsearch::Pass) -> Result<()>,
    left_out: &dyn Fn() -> Result<Vec<String>>,
    cancel: &AtomicBool,
) -> Walk {
    let stopped = || cancel.load(Ordering::Relaxed);
    let served = indexed
        || stopped()
        || !archives && (!wsearch::names_pass_useful(query) || ask(wsearch::Pass::Names).is_ok());
    let contents =
        stopped() || !wsearch::contents_pass_useful(query) || ask(wsearch::Pass::Contents).is_ok();
    if stopped() {
        Walk::Folders(Vec::new())
    } else if !served || !contents && query.reads_contents() {
        Walk::Root
    } else if indexed && !query.reads_contents() {
        Walk::Folders(Vec::new())
    } else {
        left_out().map_or(Walk::Root, Walk::Folders)
    }
}

/// The canonical identity of a search hit in the one seen set every producer
/// shares. A file-system path canonicalizes (on-disk case, links and 8.3 or
/// junction spellings resolved), so the same file named by the volume index,
/// the Windows index and an overlapping walk root is one row, while two
/// files that differ only in case (a case-sensitive folder) stay two. A
/// name that is not a plain file-system path (inside an archive, a shell
/// namespace place) keys by its exact parsing name.
fn seen_key(parsing: &str) -> String {
    std::fs::canonicalize(parsing)
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| parsing.to_string())
}

/// Index paths not seen yet that the search lists (`search::listed`), as hits.
fn index_hits(paths: Vec<String>, scope: search::Scope, found: &mut HashSet<String>) -> Vec<Hit> {
    paths
        .into_iter()
        .filter_map(|p| hit_for_path(Path::new(&p)))
        .filter(|h| {
            search::listed(&h.item, scope) && found.insert(seen_key(&h.item.parsing_name()))
        })
        .collect()
}

/// Walk hits no producer gave yet; each kept hit joins the seen set, so
/// overlapping excluded roots walked in turn cannot repeat a row either.
fn dedup_hits(hits: Vec<Hit>, found: &mut HashSet<String>) -> Vec<Hit> {
    hits.into_iter()
        .filter(|h| found.insert(seen_key(&h.item.parsing_name())))
        .collect()
}

/// Elevated search of a whole NTFS volume through a bounded MFT snapshot.
fn usn_search(
    cache: &UsnCache,
    drive: char,
    query: &Query,
    scope: search::Scope,
    cancel: &AtomicBool,
    sink: &mut dyn FnMut(Vec<Hit>),
) -> Result<()> {
    let index = cache.get(drive, cancel)?;
    // A superseded search must not scan a whole index it no longer needs.
    if cancel.load(Ordering::Relaxed) {
        return Ok(());
    }
    let mut batch = Vec::new();
    for path in index.paths(query, cancel) {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        if let Some(hit) = hit_for_path(&path).filter(|h| search::listed(&h.item, scope)) {
            batch.push(hit);
        }
        if batch.len() >= 256 {
            sink(std::mem::take(&mut batch));
        }
    }
    if !batch.is_empty() {
        sink(batch);
    }
    // If the volume changed while these hits were produced, the snapshot
    // cannot certify completeness. The shared seen set deduplicates fallback hits.
    if !cancel.load(Ordering::Relaxed) && !index.is_current()? {
        return Err(windows::Win32::Foundation::ERROR_RETRY.to_hresult().into());
    }
    Ok(())
}

/// A filesystem path as a shell item of its parent folder.
pub(crate) fn hit_for_path(path: &Path) -> Option<Hit> {
    unsafe {
        let wide = HSTRING::from(path.as_os_str());
        let mut abs: *mut ITEMIDLIST = std::ptr::null_mut();
        SHParseDisplayName(PCWSTR(wide.as_ptr()), None, &mut abs, 0, None).ok()?;
        let abs = Pidl::from_raw(abs);
        let mut last: *mut ITEMIDLIST = std::ptr::null_mut();
        let parent: IShellFolder = SHBindToParent(abs.as_ptr(), Some(&mut last)).ok()?;
        let child = ILClone(last);
        if child.is_null() {
            return None;
        }
        Some(Hit {
            item: ShellItem {
                parent,
                pidl: Pidl::from_raw(child),
            },
            folder: path.parent()?.display().to_string(),
            pidl: parent_pidl(&abs)?,
        })
    }
}

/// Worker side: the text the list shows, computed once per hit.
pub(crate) fn rows_of(hits: Vec<Hit>) -> Vec<SearchRow> {
    // Hits of one walker batch share a parent folder: map its Size and Type columns once.
    #[allow(clippy::type_complexity)] // a one-off tuple of borrows out of the match below
    let mut last: Option<(*mut c_void, (Option<u32>, Option<u32>))> = None;
    hits.into_iter()
        .map(|h| {
            let key = h.item.parent.as_raw();
            let (size_col, type_col) = match last {
                Some((k, cols)) if k == key => cols,
                _ => {
                    let cols = panes::size_and_type_columns(&h.item.parent);
                    last = Some((key, cols));
                    cols
                }
            };
            let detail = |c: Option<u32>| c.map(|c| h.item.detail(c)).unwrap_or_default();
            let is_folder = h.item.is_folder();
            SearchRow {
                name: name_cell(&h.item).0,
                kind: detail(type_col),
                size: detail(size_col),
                is_folder,
                icon: h.item.icon_index(&h.pidl).1,
                bytes: if is_folder { None } else { h.item.size() },
                folder: h.folder,
                folder_pidl: h.pidl,
                item: h.item,
                set: 0,
                duplicate_stamp: None,
            }
        })
        .collect()
}

// A receiving apartment may pump messages while rebinding a row's Shell
// folder. Keep the batches in their original FIFO order: in particular a
// nested terminal batch must not mark the search done before its older rows.
thread_local! {
    static SEARCH_DISPATCH: std::cell::RefCell<Option<std::collections::VecDeque<Box<SearchBatch>>>>
        = const { std::cell::RefCell::new(None) };
}

/// WM_SEARCH_BATCH: rows join their tab's results; the active tab's list grows in place.
pub(crate) unsafe fn on_search_batch(app: *mut App, batch: Box<SearchBatch>) {
    let start = SEARCH_DISPATCH.with(|q| {
        let mut q = q.borrow_mut();
        if let Some(pending) = q.as_mut() {
            pending.push_back(batch);
            false
        } else {
            *q = Some(std::collections::VecDeque::from([batch]));
            true
        }
    });
    if !start {
        return;
    }
    while !crate::jobs::closing() {
        let batch = SEARCH_DISPATCH.with(|q| q.borrow_mut().as_mut().and_then(|q| q.pop_front()));
        let Some(batch) = batch else { break };
        apply_search_batch(app, *batch);
    }
    SEARCH_DISPATCH.with(|q| *q.borrow_mut() = None);
}

unsafe fn apply_search_batch(app: *mut App, batch: SearchBatch) {
    let SearchBatch {
        generation,
        rows,
        outcome,
    } = batch;
    // Binding a Shell folder can pump messages. Only proceed with a matching
    // live generation, and look it up again after the COM calls.
    let live = |app: *mut App| unsafe {
        (*app).tabs.iter().position(|t| {
            matches!(&t.source,
            Some(Source::Search(s)) if s.generation == generation && s.running)
        })
    };
    if live(app).is_none() {
        return;
    }
    let offered = rows.len();
    let rows = bind_search_rows(rows);
    if crate::jobs::closing() {
        return;
    }
    let Some(t) = live(app) else { return };
    let Some(Source::Search(s)) = &mut (&mut (*app).tabs)[t].source else {
        return;
    };
    let before = s.rows.len();
    if rows.len() != offered {
        s.outcome = Some(SearchOutcome::Partial);
    }
    s.rows.extend(rows.into_iter().take(USN_LIMIT.saturating_sub(before)));
    let done = outcome.is_some();
    s.icons.resize(s.rows.len(), ICON_UNKNOWN);
    if done {
        if s.outcome != Some(SearchOutcome::Partial) {
            s.outcome = outcome;
        }
        s.running = false;
    }
    let count = s.rows.len();
    // The other pane's search fills its own list.
    if dual::in_other(app, t, |app| show_batch(app, before, count, done)) {
        return;
    }
    if t != (*app).active {
        if let Some((c, d)) = s.sort {
            sort_rows(s, c, d);
        }
        return;
    }
    show_batch(app, before, count, done);
}

/// The active tab's search grew from `before` to `count` rows: the list follows.
unsafe fn show_batch(app: *mut App, before: usize, count: usize, done: bool) {
    let list = (*app).list;
    if count > 0 || done {
        nav::stop_skeleton(app);
    }
    if count != before {
        SendMessageW(
            list,
            LVM_SETITEMCOUNT,
            Some(WPARAM(count)),
            Some(LPARAM((LVSICF_NOINVALIDATEALL | LVSICF_NOSCROLL) as isize)),
        );
        if before == 0 {
            list::set_item_state(list, 0, LVIS_FOCUSED, LVIS_FOCUSED);
        }
        if let Some(Source::Search(s)) = source(app)
            && let Some((c, d)) = s.sort
        {
            sort_search(app, c, d);
        }
    }
    // A completed search recalculates once from the final result set,
    // not for every streaming batch.
    if done {
        crate::column_layout::apply(app, list, (*app).active, false, None);
    }
    if !dual::lent(app) {
        ui::update_status(app);
    }
}

/// Search rows by column `col` (0 name, 1 folder, 2 type, 3 size): folders first, then the column, then the name, natural order (StrCmpLogicalW, as Explorer).
fn cells_cmp(
    col: usize,
    a: (&str, &str, &str, Option<u64>, bool),
    b: (&str, &str, &str, Option<u64>, bool),
) -> std::cmp::Ordering {
    let nat = |x: &str, y: &str| {
        unsafe { windows::Win32::UI::Shell::StrCmpLogicalW(&HSTRING::from(x), &HSTRING::from(y)) }
            .cmp(&0)
    };
    b.4.cmp(&a.4)
        .then_with(|| match col {
            1 => nat(a.1, b.1),
            2 => nat(a.2, b.2),
            3 => a.3.cmp(&b.3),
            _ => std::cmp::Ordering::Equal,
        })
        .then_with(|| nat(a.0, b.0))
}

pub(crate) fn search_cmp(col: usize, a: &SearchRow, b: &SearchRow) -> std::cmp::Ordering {
    cells_cmp(
        col,
        (&a.name, &a.folder, &a.kind, a.bytes, a.is_folder),
        (&b.name, &b.folder, &b.kind, b.bytes, b.is_folder),
    )
}

/// Stable, so batches arriving later do not flip equal rows; the icon cache goes with the order.
pub(crate) fn sort_rows(s: &mut SearchListing, col: usize, desc: bool) {
    // Its comparison ends in StrCmpLogicalW, not proven a total order: the shared sort cannot panic on it.
    // Duplicates sort inside their sets; the sets keep their order.
    fm_core::folder::stable_sort_by(&mut s.rows, |a, b| {
        let o = search_cmp(col, a, b);
        a.set.cmp(&b.set).then(if desc { o.reverse() } else { o })
    });
    s.sort = Some((col, desc));
    s.icons.fill(ICON_UNKNOWN);
}

/// Header click on the search results: sorts the active tab's rows and keeps selection and focus on the same items.
pub(crate) unsafe fn sort_search(app: *mut App, col: usize, desc: bool) {
    let list = (*app).list;
    // A rename names its row by position until LVN_ENDLABELEDIT is done, and the edit survives a row count change:
    // a sort now would put the new name on another file.
    // shortcut: rows that arrive during a rename stay unsorted at the end until the next batch or header click.
    if SendMessageW(list, LVM_GETEDITCONTROL, None, None).0 != 0 {
        return;
    }
    let Some(Source::Search(s)) = &mut cur(app).source else {
        return;
    };
    // The sort moves the rows but not their PIDLs, so a PIDL's address is the row's identity.
    let key = |r: &SearchRow| r.item.pidl.as_ptr() as usize;
    let carry = list::snapshot(list, s.rows.len(), |i| s.rows.get(i).map(key));
    sort_rows(s, col, desc);
    views::reset(app, s.rows.len());
    list::restore(list, &carry, s.rows.iter().map(key));
    let _ = InvalidateRect(Some(list), None, true);
    list::set_sort_arrow(app);
}

fn remove_indices<T>(v: &mut Vec<T>, gone: &[usize]) {
    let mut gone = gone.to_vec();
    gone.sort_unstable_by(|a, b| b.cmp(a));
    gone.dedup();
    let len = v.len();
    for i in gone.into_iter().filter(|&i| i < len) {
        v.remove(i);
    }
}

/// The search result `rows` as (row, parsing name), taken before a delete: `prune_search` finds them again by name.
pub(crate) unsafe fn search_picks(app: *mut App, rows: &[usize]) -> Vec<(usize, String)> {
    match source(app) {
        Some(Source::Search(s)) => rows
            .iter()
            .filter_map(|&i| s.rows.get(i).map(|r| (i, r.item.parsing_name())))
            .collect(),
        _ => Vec::new(),
    }
}

/// After a delete: drops the `picks` (`search_picks`) whose file is gone (a cancelled delete keeps them). Only file
/// system rows are stat'ed, so no pass over network paths. A delete made outside filebox shows up after F5.
pub(crate) unsafe fn prune_search(app: *mut App, picks: &[(usize, String)]) {
    let list = (*app).list;
    let focused = usize::try_from(
        SendMessageW(
            list,
            LVM_GETNEXTITEM,
            Some(WPARAM(usize::MAX)),
            Some(LPARAM(LVNI_FOCUSED as isize)),
        )
        .0,
    )
    .ok();
    let Some(Source::Search(s)) = &mut cur(app).source else {
        return;
    };
    // The delete's dialogs pump messages: rows may have moved or gone since the picks, so each is found by its name.
    let name = |i: usize| s.rows.get(i).map(|r| r.item.parsing_name());
    let mut gone: Vec<usize> = picks
        .iter()
        .filter(|(_, p)| ui::is_fs_path(p) && !Path::new(p).exists())
        .filter_map(|(i, p)| list::edit_row(p, *i, s.rows.len(), name))
        .collect();
    gone.sort_unstable();
    gone.dedup();
    if gone.is_empty() {
        return;
    }
    let next = row_after_pruning(s.rows.len(), &gone, focused);
    remove_indices(&mut s.rows, &gone);
    let len = s.rows.len();
    s.icons = vec![ICON_UNKNOWN; len];
    if let Some(d) = &mut s.dups {
        d.groups = crate::dups::runs(&s.rows, &d.labels);
    }
    list::set_groups(app, false);
    SendMessageW(
        list,
        LVM_SETITEMCOUNT,
        Some(WPARAM(len)),
        Some(LPARAM(LVSICF_NOSCROLL as isize)),
    );
    list::set_groups(app, true);
    list::set_item_state(
        list,
        usize::MAX,
        LIST_VIEW_ITEM_STATE_FLAGS(0),
        LIST_VIEW_ITEM_STATE_FLAGS(LVIS_SELECTED.0 | LVIS_FOCUSED.0),
    );
    if let Some(i) = next {
        list::select_after_delete(list, i, len);
    }
    views::reset(app, len);
    ui::update_status(app);
}

/// The row, counted after the `gone` rows (ascending) are removed, that takes the selection: the folder view's rule
/// (`nav::row_taking_place`, from the focused row).
fn row_after_pruning(len: usize, gone: &[usize], focused: Option<usize>) -> Option<usize> {
    crate::nav::row_taking_place(len, gone, focused).map(|i| i - gone.partition_point(|&g| g < i))
}

/// A search row's absolute PIDL.
pub(crate) fn row_pidl(r: &SearchRow) -> Pidl {
    unsafe {
        Pidl::from_raw(windows::Win32::UI::Shell::ILCombine(
            Some(r.folder_pidl.as_ptr()),
            Some(r.item.pidl.as_ptr()),
        ))
    }
}

/// Search row `i` as an item of its folder parsed again on this thread (the walk's folder objects belong to a worker apartment).
pub(crate) unsafe fn search_item(app: *mut App, i: usize) -> Option<ShellItem> {
    let Some(Source::Search(s)) = source(app) else {
        return None;
    };
    let r = s.rows.get(i)?;
    let f = ShellFolder::from_pidl(&r.folder_pidl).ok()?;
    Some(ShellItem {
        parent: f.folder.clone(),
        pidl: r.item.pidl.clone(),
    })
}

/// Escape: stop the active tab's search, keeping what it found.
pub(crate) unsafe fn cancel_search(app: *mut App) -> bool {
    match &mut cur(app).source {
        Some(Source::Search(s)) if s.running => {
            s.stop();
            nav::stop_skeleton(app);
            ui::update_status(app);
            true
        }
        _ => false,
    }
}

/// The past searches kept.
pub(crate) const PAST_SEARCHES: usize = 20;

/// What a search is kept as in the past searches: its text, trimmed; None for nothing to search for, and for an
/// address with a password in it.
fn kept_search(needle: &str) -> Option<&str> {
    Some(needle.trim()).filter(|n| !n.is_empty() && crate::suggest_list::may_offer(n))
}

/// Drops the past searches that hold a password (kept by versions that kept any search); true when there were some.
fn scrub_searches(r: &mut Recent) -> bool {
    let bad: Vec<String> = r
        .items()
        .iter()
        .filter(|t| !crate::suggest_list::may_offer(t))
        .cloned()
        .collect();
    for t in &bad {
        r.remove(t);
    }
    !bad.is_empty()
}

/// The past searches kept in `path`, the file rewritten without any that holds a password.
pub(crate) fn load_searches(path: std::path::PathBuf) -> Recent {
    let mut r = Recent::load_capped(path, PAST_SEARCHES);
    if scrub_searches(&mut r) {
        r.save();
    }
    r
}

/// Keeps `needle` as the newest past search (the user pressed Enter in the box, or opened or selected one of its
/// results; a search that only ran because typing paused is not). Nothing is kept with "Show recently used files" off.
pub(crate) unsafe fn keep_search(app: *mut App, needle: &str) {
    let Some(needle) = kept_search(needle).filter(|_| (*app).profile.show_recent) else {
        return;
    };
    if !(*app).secondary {
        // Another window may have cleared or added since: write back the file's list, not this window's old copy.
        (*app).searches.reload();
    }
    if scrub_searches(&mut (*app).searches)
        | (*app).searches.items().first().is_none_or(|s| s != needle)
    {
        (*app).searches.push(needle);
        if !(*app).secondary {
            (*app).searches.save();
        }
    }
}

/// The search of the active tab, when it shows results.
pub(crate) unsafe fn keep_shown_search(app: *mut App) {
    if let Some(Source::Search(s)) = source(app)
        && s.color.is_none()
    {
        let needle = s.needle.clone();
        keep_search(app, &needle);
    }
}

/// Whether `source` holds the results of a search typed in the box (not of "Find duplicates").
pub(crate) fn is_search(source: &Option<Source>) -> bool {
    matches!(source, Some(Source::Search(s)) if s.dups.is_none() && s.color.is_none())
}

/// As-you-type searches start at this many characters; Enter searches any non-empty text. Below it a showing search
/// stays: going back to the folder would rewrite the box under the user's typing.
const MIN_TYPED: usize = 2;

/// TIMER_SEARCH: the box text settled. The box also changes when a tab shows its own state; that matches the
/// active search (or is empty with none), so only a real edit gets through.
pub(crate) unsafe fn on_search_timer(app: *mut App) {
    let text = window_text((*app).search);
    let text = text.trim();
    if matches!(source(app), Some(Source::Search(s)) if s.color.is_some()) {
        return;
    }
    let (active, searching) = ((*app).active, is_search(&cur(app).source));
    let same = matches!(&cur(app).source, Some(Source::Search(s)) if s.needle == text);
    if text.is_empty() {
        if searching {
            cancel_search(app);
            match cur(app).back.is_empty() {
                false => nav::go_back(app),
                true => nav::go_up(app),
            }
        }
    } else if !same
        && text.chars().count() >= MIN_TYPED
        && matches!(cur(app).source, Some(Source::Shell(_) | Source::Search(_)))
    {
        start_search(app, active, text, !searching);
    }
}

/// Enter in the search box on `text`, typed there or a past search taken from its suggestions: searches the active
/// tab, keeps `text` as the newest search and returns to the list.
pub(crate) unsafe fn search_enter(app: *mut App, text: &str) {
    let _ = SetFocus(Some(ui::view_hwnd(app)));
    // A search's own place in the history is its root folder, already recorded when it started.
    if matches!(source(app), Some(Source::Search(s)) if s.color.is_some()) {
        set_text((*app).search, "");
        let _ = MessageBeep(MB_OK);
        return;
    }
    keep_search(app, text);
    let push = !is_search(&cur(app).source);
    start_search(app, (*app).active, text, push);
}

/// The search box: Enter searches the active tab, Escape stops the search; both return to the list.
pub(crate) unsafe extern "system" fn search_subclass(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    data: usize,
) -> LRESULT {
    let app = data as *mut App;
    match msg {
        WM_KEYDOWN if wparam.0 == VK_RETURN.0 as usize => {
            search_enter(app, &window_text(hwnd));
            LRESULT(0)
        }
        WM_KEYDOWN if wparam.0 == VK_ESCAPE.0 as usize => {
            let _ = KillTimer(Some((*app).hwnd), crate::TIMER_SEARCH);
            cancel_search(app);
            let _ = SetFocus(Some(ui::view_hwnd(app)));
            LRESULT(0)
        }
        // No beep for Enter and Escape in a single-line Edit.
        WM_CHAR if wparam.0 == 0x0D || wparam.0 == 0x1B => LRESULT(0),
        WM_MOUSEMOVE | WM_MOUSELEAVE => {
            let hot = msg == WM_MOUSEMOVE;
            if hot && !(*app).search_hot {
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                let _ = TrackMouseEvent(&mut tme);
            }
            if (*app).search_hot != hot {
                (*app).search_hot = hot;
                let _ = InvalidateRect(
                    Some((*app).hwnd),
                    Some(&(*app).search_field as *const RECT),
                    true,
                );
            }
            DefSubclassProc(hwnd, msg, wparam, lparam)
        }
        WM_PAINT | WM_PRINTCLIENT => {
            let r = DefSubclassProc(hwnd, msg, wparam, lparam);
            search_prompt(
                app,
                hwnd,
                (msg == WM_PRINTCLIENT).then_some(HDC(wparam.0 as *mut c_void)),
            );
            r
        }
        _ => DefSubclassProc(hwnd, msg, wparam, lparam),
    }
}

/// The search box's prompt over its empty, unfocused Edit, in its font and formatting rectangle, in the secondary
/// text (WINDOWTEXT in a contrast theme). Never part of the Edit's text, so the caret, IME and value are untouched.
unsafe fn search_prompt(app: *mut App, edit: HWND, dc: Option<HDC>) {
    use windows::Win32::Graphics::Gdi::{
        DT_END_ELLIPSIS,
        DT_NOPREFIX,
        DT_SINGLELINE,
        GetDC,
        HGDIOBJ,
        ReleaseDC,
        SelectObject,
        SetBkMode,
        SetTextColor,
        TRANSPARENT,
    };
    if GetFocus() == edit || GetWindowTextLengthW(edit) > 0 {
        return;
    }
    let own = dc.is_none();
    let dc = dc.unwrap_or_else(|| GetDC(Some(edit)));
    let mut r = RECT::default();
    SendMessageW(
        edit,
        EM_GETRECT,
        None,
        Some(LPARAM(&mut r as *mut RECT as isize)),
    );
    let font = SendMessageW(edit, WM_GETFONT, None, None).0;
    let old = SelectObject(dc, HGDIOBJ(font as *mut c_void));
    let t = &(*app).theme;
    SetBkMode(dc, TRANSPARENT);
    SetTextColor(
        dc,
        windows::Win32::Foundation::COLORREF(if t.contrast.is_some() {
            t.text
        } else {
            t.secondary_text
        }),
    );
    theme::draw_text(
        dc,
        tr("tb.search_cue"),
        &mut r,
        DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
    );
    SelectObject(dc, old);
    if own {
        ReleaseDC(Some(edit), dc);
    }
}

// ---- embedded browser ----------------------------------------------------------------------------

/// Shows `place` in the embedded Explorer view over the list; Explorer itself when the view cannot be created.
pub(crate) unsafe fn enter_browser(app: *mut App, place: &BrowserPlace) {
    let a = &mut *app;
    if a.browser.is_none() {
        // Creating the view blocks this thread for a moment: the skeleton stands in for it meanwhile.
        a.view.skeleton = true;
        SendMessageW(a.list, LVM_SETITEMCOUNT, Some(WPARAM(0)), Some(LPARAM(0)));
        let _ = InvalidateRect(Some(a.list), None, true);
        let _ = windows::Win32::Graphics::Gdi::UpdateWindow(a.list);
        a.view.skeleton = false;
        let hwnd = a.hwnd.0 as isize;
        // Runs inside the browser's own message handling: only post.
        let post = move |p: Pidl| {
            let _ = BROWSER_NAV.post(hwnd, WM_BROWSER_NAV, Box::new(p));
        };
        match browser::create(a.hwnd, a.panes.list_rect, Box::new(post)) {
            Ok(b) => a.browser = Some(b),
            Err(e) => return explorer_fallback(app, &place.parsing, e),
        }
    }
    let at = a
        .browser_at
        .as_ref()
        .is_some_and(|p| ILIsEqual(p.as_ptr(), place.pidl.as_ptr()).as_bool());
    if !at {
        a.browser_at = Some(place.pidl.clone());
        if let Some(Err(e)) = a.browser.as_ref().map(|b| b.browse(&place.pidl)) {
            leave_browser(app);
            return explorer_fallback(app, &place.parsing, e);
        }
    }
    let _ = ShowWindow(a.list, SW_HIDE);
}

unsafe fn explorer_fallback(app: *mut App, parsing: &str, err: Error) {
    if open_in_explorer(parsing).is_err() {
        message(
            (*app).hwnd,
            &trf("err.open", &[("name", &parsing), ("error", &err)]),
        );
    }
}

/// Destroys the embedded view (if any) and shows the list again.
pub(crate) unsafe fn leave_browser(app: *mut App) {
    let a = &mut *app;
    a.browser_at = None;
    if a.browser.take().is_some() {
        let _ = ShowWindow(a.list, SW_SHOW);
    }
}

/// The embedded view's window, when there is one (keyboard focus and accelerators).
pub(crate) unsafe fn browser_hwnd(app: *mut App) -> Option<HWND> {
    (*app).browser.as_ref().map(EmbeddedBrowser::hwnd).filter(|h| !h.is_invalid())
}

/// WM_BROWSER_NAV: the user went somewhere inside the embedded view. Load it like any navigation: a folder our
/// list can show replaces the view, one it cannot stays in the view (already there, so it is not browsed again).
#[allow(clippy::boxed_local)] // the Box is the posted message payload
pub(crate) unsafe fn on_browser_nav(app: *mut App, pidl: Box<Pidl>) {
    let a = &mut *app;
    if a.browser.is_none() {
        return;
    }
    let same = |p: &Pidl| ILIsEqual(p.as_ptr(), pidl.as_ptr()).as_bool();
    let known = a.browser_at.as_ref().is_some_and(same);
    a.browser_at = Some((*pidl).clone());
    let shown = matches!(&cur(app).source, Some(Source::Browser(b)) if same(&b.pidl));
    if !known && !shown {
        go(app, Target::Pidl(*pidl), nav::History::Push);
    }
}

#[cfg(test)]
#[path = "source_tests.rs"]
mod tests;

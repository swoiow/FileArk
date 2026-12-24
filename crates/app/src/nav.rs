//! Tabs and navigation: each tab owns its source (a shell listing, an archive, a search or the embedded browser)
//! and its history; the single ListView shows the active tab. Loads run on worker threads that post WM_ENUM_DONE.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use fm_core::i18n::{tr, trf};
use windows::Win32::Foundation::{E_ABORT, E_FAIL, FILETIME, SYSTEMTIME};
use windows::Win32::Globalization::{
    GetLocaleInfoEx,
    LOCALE_IFIRSTDAYOFWEEK,
    LOCALE_RETURN_NUMBER,
};
use windows::Win32::System::SystemInformation::GetSystemTimeAsFileTime;
use windows::Win32::System::Time::{
    FileTimeToSystemTime,
    SystemTimeToFileTime,
    SystemTimeToTzSpecificLocalTime,
};
use windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
use windows::Win32::UI::Shell::Common::SHCOLSTATE_TYPE_DATE;
use windows::Win32::UI::Shell::{
    FOLDERID_Downloads,
    ILIsEqual,
    SHGetNameFromIDList,
    SHParseDisplayName,
    SIGDN,
    SIGDN_DESKTOPABSOLUTEPARSING,
    SIGDN_NORMALDISPLAY,
};
use windows::core::Interface;

use super::*;
use crate::places;
use crate::source::Source;
use crate::ui::{Entry, hinted};

/// The shell's Home ("Inicio") and Quick Access, as parsing names.
pub(crate) const HOME: &str = "::{F874310E-B6B7-47DC-BC84-B9E6B38F5903}";
pub(crate) const QUICK_ACCESS: &str = "::{679F85CB-0220-4080-B29B-5540CC05AAB6}";
/// A load that takes longer than this shows the skeleton; faster ones never flash it.
const SKELETON_DELAY: Duration = Duration::from_millis(120);
/// A load still running after this is slow (an unreachable share): the status bar says so and how to give it up.
pub(crate) const SLOW_DELAY: Duration = Duration::from_secs(1);
const PULSE_MS: u32 = 400;

#[derive(Clone)]
pub(crate) enum Target {
    Name(String),
    Pidl(Pidl),
    /// Search results the tab keeps (`Tab::kept`, by the search's generation); once dropped, the folder searched.
    Search(u64, Pidl),
}

/// Search results a tab left, as they were: Back shows them again without searching.
pub(crate) struct Kept {
    pub listing: crate::source::SearchListing,
    pub top: i32,
    pub selected: Vec<String>,
    pub view: Option<views::View>,
}

/// Search results a tab keeps for its history; older ones go back to their folder.
const KEPT: usize = 4;

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum History {
    Push,
    Back,
    Forward,
    Refresh,
}

/// One breadcrumb segment, root first. Segments inside an archive have no PIDL and navigate by `parsing`.
#[derive(Clone)]
pub(crate) struct Crumb {
    pub name: String,
    pub parsing: String,
    pub pidl: Option<Pidl>,
}

pub(crate) struct Loaded {
    pub source: Source,
    pub crumbs: Vec<Crumb>,
    pub icon: (usize, i32),
    /// The worker left the listing unsorted, ungrouped and without icons: the UI thread sorts it once it holds it.
    pub unsorted: bool,
}

pub(crate) struct EnumDone {
    generation: u64,
    history: History,
    result: std::result::Result<WireLoaded, WireLoadError>,
    /// A reload found the folder gone: where the tab goes instead (`gone_to`).
    gone: Option<String>,
}

/// A name that does not resolve (or an archive that cannot be read). Folders that exist but cannot be listed
/// are not errors: they load as `Source::Browser`.
struct LoadError {
    name: String,
    err: Error,
    /// An archive load that needs its password: Some(wrong) when the password known was refused. Kept apart from
    /// `err` (which carries only the text to show), so asking never reads it back out of an HRESULT.
    password: Option<bool>,
}

impl LoadError {
    fn new(name: String, err: Error) -> LoadError {
        LoadError {
            name,
            err,
            password: None,
        }
    }
}

/// An enumeration-time fact, not a live Shell query. PIDLs keep their
/// allocation when rows are sorted, filtered, parked or rebound; the
/// cache is owned by this Listing generation and never reused across loads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ItemKind {
    Folder,
    File(crate::auto_view::FileFamily),
    Unknown,
}

impl ItemKind {
    fn read(item: &ShellItem) -> Self {
        use windows::Win32::System::SystemServices::{SFGAO_FILESYSTEM, SFGAO_FOLDER};
        let flags = item.attributes(SFGAO_FILESYSTEM.0 | SFGAO_FOLDER.0);
        if flags & SFGAO_FILESYSTEM.0 == 0 {
            // A virtual item or a failed attributes query cannot safely be
            // described as a file; suppress the split rather than guess.
            Self::Unknown
        } else if flags & SFGAO_FOLDER.0 != 0 {
            Self::Folder
        } else {
            Self::File(crate::auto_view::FileFamily::of_name(&item.file_name()))
        }
    }

    fn renamed(self, name: &str) -> Self {
        match self {
            Self::File(_) => Self::File(crate::auto_view::FileFamily::of_name(name)),
            other => other, // rename changes the name, not the item's kind
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Measured {
    folders: usize,
    unknown: usize,
    composition: crate::auto_view::Composition,
}

impl Measured {
    fn add(&mut self, kind: ItemKind) {
        match kind {
            ItemKind::Folder => self.folders += 1,
            ItemKind::File(family) => self.composition.add_family(family),
            ItemKind::Unknown => self.unknown += 1,
        }
    }

    fn remove(&mut self, kind: ItemKind) {
        match kind {
            ItemKind::Folder => self.folders = self.folders.saturating_sub(1),
            ItemKind::File(family) => self.composition.remove_family(family),
            ItemKind::Unknown => self.unknown = self.unknown.saturating_sub(1),
        }
    }

    fn counts(self) -> Option<(u64, u64)> {
        (self.unknown == 0).then_some((self.folders as u64, self.composition.files as u64))
    }

    fn composition(self) -> Option<crate::auto_view::Composition> {
        (self.unknown == 0).then_some(self.composition)
    }
}

struct ListingStats {
    /// One small class per enumerated item, including filter-held items.
    /// No retained names, no repeated Shell calls when filtering.
    kinds: std::collections::HashMap<usize, ItemKind>,
    shown: Measured,
}

impl ListingStats {
    fn measure(items: &[ShellItem], superseded: &dyn Fn() -> bool) -> Option<Self> {
        let mut stats = Self {
            kinds: std::collections::HashMap::with_capacity(items.len()),
            shown: Measured::default(),
        };
        for (i, item) in items.iter().enumerate() {
            if i % 128 == 0 && superseded() {
                return None;
            }
            let kind = ItemKind::read(item);
            stats.kinds.insert(item.pidl.as_ptr() as usize, kind);
            stats.shown.add(kind);
        }
        Some(stats)
    }

    fn kind(&self, item: &ShellItem) -> ItemKind {
        self.kinds
            .get(&(item.pidl.as_ptr() as usize))
            .copied()
            .unwrap_or(ItemKind::Unknown)
    }

    fn set_shown(&mut self, items: &[ShellItem]) {
        let mut shown = Measured::default();
        for item in items {
            shown.add(self.kind(item));
        }
        self.shown = shown;
    }

    fn replace_shown(&mut self, before: &ShellItem, after: &ShellItem, name: &str) {
        let old = self.kinds.remove(&(before.pidl.as_ptr() as usize)).unwrap_or(ItemKind::Unknown);
        let new = old.renamed(name);
        self.kinds.insert(after.pidl.as_ptr() as usize, new);
        self.shown.remove(old);
        self.shown.add(new);
    }
}

pub(crate) struct Listing<F = ShellFolder, I = ShellItem> {
    pub folder: F,
    pub items: Vec<I>,
    /// Counts and file-family composition for this displayed filesystem listing.
    /// None for namespaces, archive-like Shell folders or denied listings.
    stats: Option<ListingStats>,
    pub columns: Vec<Column>,
    pub icons: Vec<i32>,
    /// Text per row and header position, filled when first asked for (the shell calls behind it are not cheap); a
    /// row's cells are allocated then too.
    pub cells: Vec<std::cell::OnceCell<Box<[std::cell::OnceCell<String>]>>>,
    /// Shell column index, not header position.
    pub sort_col: u32,
    pub sort_desc: bool,
    /// The shell column the rows are grouped by (None: no groups); `groups` holds (label, first row), in row order.
    pub group: Option<u32>,
    pub groups: Vec<(String, usize)>,
    /// The labels of the groups folded away; they survive a refresh and a tab switch, not a navigation.
    pub folded: std::collections::HashSet<String>,
    /// Header filters: per shell column the group labels that pass (never empty), applied by `apply_filters`; not saved.
    pub filters: Vec<(u32, Vec<String>)>,
    /// The items the filters hold back, in no order; `items` is what the list shows.
    pub held: Vec<I>,
    /// Lowercase file names held back too: the rows a folder compare found the same in the other pane, while
    /// "Differences only" is on (compare_view.rs). Not saved.
    pub hide: std::sync::Arc<std::collections::HashSet<String>>,
    /// The shown columns in display order as (shell index, width in 96-DPI pixels, 0 = the shell's default); empty
    /// until the user changes them.
    pub layout: Vec<(u32, i32)>,
    /// The logical presentation, distinct from any native adapter.
    pub presentation: crate::presentation::resolve::Resolved,
    /// Measured location defaults retained so an in-flight reload resolves
    /// against the latest intent, without repeating Shell/registry calls.
    kind: Option<FolderKind>,
    built_in_view: Option<views::View>,
    /// Home and Quick Access: what the Home page shows, built with the listing.
    pub home: Option<home::Content>,
    /// A filesystem folder the file system refuses to read (listed empty): why (the status bar says it).
    pub denied: Option<String>,
    /// This listing's own number: a reload (F5) is another listing.
    pub id: u64,
    /// Visible-content revision within this listing: bumped when the shown
    /// rows are replaced in place (filter/hide split, rename write-back), so
    /// a same-count replacement never reuses measurements of the old rows.
    pub content_gen: u64,
    /// Tag-store revision used by Color sort/filter; no per-row retained copy.
    color_revision: Option<u64>,
}

impl<F, I> Listing<F, I> {
    fn map_transport<G, J>(
        self,
        folder: impl FnOnce(F) -> G,
        mut item: impl FnMut(I) -> J,
    ) -> Listing<G, J> {
        let Listing {
            folder: f,
            items,
            held,
            stats,
            columns,
            icons,
            cells,
            sort_col,
            sort_desc,
            group,
            groups,
            folded,
            filters,
            hide,
            layout,
            presentation,
            kind,
            built_in_view,
            home,
            denied,
            id,
            content_gen,
            color_revision,
        } = self;
        Listing {
            folder: folder(f),
            items: items.into_iter().map(&mut item).collect(),
            held: held.into_iter().map(item).collect(),
            stats,
            columns,
            icons,
            cells,
            sort_col,
            sort_desc,
            group,
            groups,
            folded,
            filters,
            hide,
            layout,
            presentation,
            kind,
            built_in_view,
            home,
            denied,
            id,
            content_gen,
            color_revision,
        }
    }
}

// Worker result is pure owned data: relative PIDLs retain their allocations
// (and thus ListingStats identity), but no COM interface or IErrorInfo crosses.
struct WireLoadError {
    name: String,
    code: windows::core::HRESULT,
    message: String,
    password: Option<bool>,
}
impl From<LoadError> for WireLoadError {
    fn from(e: LoadError) -> Self {
        Self {
            name: e.name,
            code: e.err.code(),
            message: e.err.message(),
            password: e.password,
        }
    }
}
impl From<WireLoadError> for LoadError {
    fn from(e: WireLoadError) -> Self {
        Self {
            name: e.name,
            err: Error::new(e.code, e.message),
            password: e.password,
        }
    }
}
struct WireFolder {
    pidl: Pidl,
    name: String,
    parsing_name: String,
    editing_name: String,
}
impl WireFolder {
    fn freeze(f: ShellFolder) -> Self {
        Self {
            pidl: f.pidl,
            name: f.name,
            parsing_name: f.parsing_name,
            editing_name: f.editing_name,
        }
    }
    fn bind(self, folder: windows::Win32::UI::Shell::IShellFolder) -> ShellFolder {
        ShellFolder {
            folder,
            pidl: self.pidl,
            name: self.name,
            parsing_name: self.parsing_name,
            editing_name: self.editing_name,
        }
    }
}
enum WireSource {
    Shell(Box<Listing<WireFolder, Pidl>>),
    Archive(crate::source::ArchiveView),
    Browser(crate::source::BrowserPlace),
    Sftp(crate::sftp_view::SftpView),
}
struct WireLoaded {
    source: WireSource,
    crumbs: Vec<Crumb>,
    icon: (usize, i32),
    unsorted: bool,
}
impl WireLoaded {
    fn freeze(loaded: Loaded) -> std::result::Result<Self, WireLoadError> {
        let Loaded {
            source,
            crumbs,
            icon,
            unsorted,
            ..
        } = loaded;
        let source = match source {
            Source::Shell(listing) => {
                // Every relative PIDL must belong to this folder. Never guess
                // a parent for a foreign namespace item.
                if listing
                    .items
                    .iter()
                    .chain(&listing.held)
                    .any(|i| i.parent.as_raw() != listing.folder.folder.as_raw())
                {
                    return Err(LoadError::new(listing.folder.parsing_name, E_FAIL.into()).into());
                }
                WireSource::Shell(Box::new(
                    listing.map_transport(WireFolder::freeze, |i| i.pidl),
                ))
            }
            Source::Archive(a) => WireSource::Archive(a),
            Source::Browser(b) => WireSource::Browser(b),
            Source::Sftp(s) => WireSource::Sftp(s),
            Source::Search(_) | Source::Usage(_) => {
                return Err(LoadError::new(String::new(), E_FAIL.into()).into());
            }
        };
        Ok(Self {
            source,
            crumbs,
            icon,
            unsorted,
        })
    }
    fn bind(self) -> std::result::Result<Loaded, LoadError> {
        let source = match self.source {
            WireSource::Shell(listing) => {
                let parent = ShellFolder::bind_pidl(&listing.folder.pidl)
                    .map_err(|e| LoadError::new(listing.folder.parsing_name.clone(), e))?;
                Source::Shell(listing.map_transport(
                    |f| f.bind(parent.clone()),
                    |pidl| ShellItem {
                        parent: parent.clone(),
                        pidl,
                    },
                ))
            }
            WireSource::Archive(a) => Source::Archive(a),
            WireSource::Browser(b) => Source::Browser(b),
            WireSource::Sftp(s) => Source::Sftp(s),
        };
        Ok(Loaded {
            source,
            crumbs: self.crumbs,
            icon: self.icon,
            unsorted: self.unsorted,
        })
    }
}

/// The last `Listing::id` given.
static LISTINGS: AtomicU64 = AtomicU64::new(0);

/// Home or Quick Access: shown on the Home page instead of the list.
pub(crate) fn is_home(l: &Listing) -> bool {
    [HOME, QUICK_ACCESS]
        .iter()
        .any(|h| l.folder.parsing_name.eq_ignore_ascii_case(h))
}

pub(crate) struct Tab {
    /// Parsing name of the place shown (or requested, before the first load finishes); goes to the session.
    pub name: String,
    pub source: Option<Source>,
    /// Places left, with the label the history menu shows.
    pub back: Vec<(Target, String)>,
    pub forward: Vec<(Target, String)>,
    /// Entries a multi-step jump went past; the next landing puts them on the other stack in order.
    pub skipped: Vec<(Target, String)>,
    /// Watches the folder from the tab's first show until it closes, so a tab switch need not reload.
    pub watch: Option<ChangeWatch>,
    /// A change was notified in the folder since its load started: showing the tab reloads it.
    pub dirty: bool,
    /// Generation of the load in flight for this tab, 0 when none.
    pub pending: u64,
    /// Generation of the newest load started for this tab; an older one still running gives up after enumerating.
    pub latest: Arc<AtomicU64>,
    pub top: i32,
    pub selected: Vec<String>,
    /// Parsing names to select once the next load lands (`--select`, "Show in folder" from another program).
    pub select_after: Vec<String>,
    /// Search to start once the first load lands (`--search`).
    pub search_after: Option<String>,
    pub crumbs: Vec<Crumb>,
    /// System image list and index of the folder's small icon, for the breadcrumb.
    pub icon: (usize, i32),
    /// Where a navigation in flight is going; the chrome shows it until the load lands.
    pub loading: Option<Loading>,
    /// The Home page's pill in this tab (not saved).
    pub home_filter: home::Filter,
    /// Search results in this tab's history, oldest first, at most KEPT.
    pub kept: Vec<Kept>,
    /// A delete the user made here, for the reload that follows it.
    pub deleted: Option<Deleted>,
    /// Reset Folders: the next reload opens the folder as one never seen, not in the view, sort and columns it shows.
    pub forget_view: bool,
    /// Explicit, tab-local workspace presentation. Never stored as a native View.
    pub column_browser: bool,
    /// Transient manual widths of path columns; never written to session/folder settings.
    pub(crate) column_widths: crate::column_browser::ColumnWidths,
    /// View choice on a non-folder source, never a profile or folder default.
    pub transient_view: Option<views::View>,
    /// A passive-column promotion selects exactly once on its own load.
    pub(crate) column_pick: Option<(u64, Option<String>)>,
    /// The Column presentation remains non-interactive until this load is installed.
    pub(crate) column_transition: Option<u64>,
}

/// A delete of the selection the user made in a folder. The reload after it selects the row that took the deleted
/// rows' place, as Explorer does; any other reload leaves nothing selected when the selected items are gone (another
/// program's rename, an editor's save by replace, an undo): a row the user never chose must not take their next key.
pub(crate) struct Deleted {
    folder: String,
    names: Vec<String>,
    /// Parsing name of the row that takes the selection (`row_taking_place`).
    next: Option<String>,
    /// When the delete returned; None while it runs (its confirmation and progress pump messages, so reloads land).
    at: Option<Instant>,
}

/// How long a finished delete waits for its reload.
const DELETED_WAIT: Duration = Duration::from_secs(10);

impl Deleted {
    /// The delete returned: kept only when one of its items is known to be gone. A cancel in the confirmation
    /// deletes nothing and disarms; so does a delete of items that are not files (nothing tells they went).
    fn over(mut self, now: Instant, gone: impl Fn(&str) -> bool) -> Option<Self> {
        self.at = Some(now);
        self.names.iter().any(|n| gone(n)).then_some(self)
    }

    /// The row a finished load of `folder` selects when the listing no longer holds the selection it replaced
    /// (`replaced`): only a reload of the folder deleted in, soon after the delete, of a selection of deleted rows.
    /// Never on Home or Quick Access, whose page orders the items its own way (the list behind it would select a
    /// row the page does not show next to the deleted one).
    fn next_for(
        self,
        refresh: bool,
        folder: &str,
        home: bool,
        replaced: &[String],
        now: Instant,
    ) -> Option<String> {
        let recent = self.at.is_some_and(|at| now.duration_since(at) < DELETED_WAIT);
        let names: std::collections::HashSet<&str> =
            self.names.iter().map(String::as_str).collect();
        let ours = refresh
            && !home
            && recent
            && self.folder.eq_ignore_ascii_case(folder)
            && !replaced.is_empty()
            && replaced.iter().all(|r| names.contains(r.as_str()));
        if ours { self.next } else { None }
    }
}

/// The row that takes the selection after the `selected` rows (ascending) go: the first survivor after the focused
/// one (the first selected when the focus is elsewhere), else the last survivor before it; None when none survives.
pub(crate) fn row_taking_place(
    len: usize,
    selected: &[usize],
    focused: Option<usize>,
) -> Option<usize> {
    let at = focused
        .filter(|f| selected.binary_search(f).is_ok())
        .or_else(|| selected.first().copied())?;
    let survives = |i: &usize| selected.binary_search(i).is_err();
    (at + 1..len).find(survives).or_else(|| (0..at.min(len)).rev().find(survives))
}

/// Arms the active tab for the reload after the user deletes `rows` of its folder (any delete route calls this
/// before the delete runs and `delete_over` after); returns the tab, which the delete's dialogs may move.
pub(crate) unsafe fn delete_starts(app: *mut App, rows: &[usize]) -> Arc<AtomicU64> {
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
    let tab = cur(app);
    tab.deleted = match &tab.source {
        Some(Source::Shell(l)) => Some(Deleted {
            folder: l.folder.parsing_name.clone(),
            names: rows.iter().filter_map(|&i| l.items.get(i)).map(|i| i.parsing_name()).collect(),
            next: row_taking_place(l.items.len(), rows, focused)
                .and_then(|i| l.items.get(i))
                .map(|i| i.parsing_name()),
            at: None,
        }),
        _ => None,
    };
    tab.latest.clone()
}

/// The delete `delete_starts` armed has returned; a cancelled one disarms (`Deleted::over`).
pub(crate) unsafe fn delete_over(app: *mut App, id: &Arc<AtomicU64>) {
    let Some(t) = find_tab((*app).tabs.iter().map(|x| &x.latest), id) else {
        return;
    };
    let tab = &mut (&mut (*app).tabs)[t];
    let gone =
        |n: &str| ui::is_fs_path(n) && matches!(std::path::Path::new(n).try_exists(), Ok(false));
    tab.deleted = tab.deleted.take().and_then(|d| d.over(Instant::now(), gone));
}

impl Tab {
    /// The history entry for the place this tab leaves. Search results stop and are kept with the tab's scroll and
    /// selection (saved by the caller); anything else reloads from its location.
    pub(crate) fn leave(&mut self, old: Source) -> (Target, String) {
        let label = old.title();
        match old {
            Source::Search(mut s) => {
                s.stop();
                let target = Target::Search(s.generation, s.root.clone());
                self.kept.push(Kept {
                    listing: s,
                    top: self.top,
                    selected: std::mem::take(&mut self.selected),
                    view: self.transient_view,
                });
                if self.kept.len() > KEPT {
                    self.kept.remove(0);
                }
                (target, label)
            }
            other => (other.location(), label),
        }
    }
}

pub(crate) struct Loading {
    pub name: String,
    pub parsing: String,
    /// Pending directory, not a kept search.
    reuse: bool,
    /// Explicit focused user navigation; never set for startup restore or refresh.
    visit: bool,
    since: Instant,
    history: History,
    /// A screen reader was told the load is slow (`present_loading`).
    said: bool,
    /// The history entry Back or Forward took for this load, which a load given up puts back (`cancel_load`).
    step: Option<(Target, String)>,
}

impl Loading {
    /// Running for SLOW_DELAY or longer.
    pub(crate) fn slow(&self) -> bool {
        self.since.elapsed() >= SLOW_DELAY
    }

    /// True once per load, when it has turned slow: a screen reader is told then.
    fn tell_now(&mut self) -> bool {
        self.slow() && !std::mem::replace(&mut self.said, true)
    }
}

/// How the active tab's source is put into the ListView.
pub(crate) enum Show {
    /// A new place: select `0` (by parsing name) if given, else focus the first item.
    Fresh(Vec<String>),
    /// Same place again (refresh or tab switch): keep the scroll position and selection.
    Restore {
        top: i32,
        selected: Vec<String>,
        columns: bool,
    },
}

pub(crate) unsafe fn cur<'a>(app: *mut App) -> &'a mut Tab {
    let a = &mut *app;
    &mut a.tabs[a.active]
}

pub(crate) unsafe fn source<'a>(app: *mut App) -> Option<&'a Source> {
    source_of(app, (*app).active)
}

/// Tab `t`'s source, for a pane that may not be the focused one (`dual::PaneRef`).
pub(crate) unsafe fn source_of<'a>(app: *mut App, t: usize) -> Option<&'a Source> {
    let a = &*app;
    a.tabs.get(t).and_then(|t| t.source.as_ref())
}

/// The active tab's shell listing; None for archives, searches and the embedded browser.
pub(crate) unsafe fn listing<'a>(app: *mut App) -> Option<&'a Listing> {
    listing_of(app, (*app).active)
}

/// Tab `t`'s shell listing.
pub(crate) unsafe fn listing_of<'a>(app: *mut App, t: usize) -> Option<&'a Listing> {
    match source_of(app, t)? {
        Source::Shell(l) => Some(l),
        _ => None,
    }
}

// ---- loading ----------------------------------------------------------------------------------

/// Loads `target` into tab `t` on a worker thread. On this (UI) thread only `destination` looks at the target, and
/// it parses nothing but `shell:`/`::` names: a path to an unreachable share cannot block the window.
#[allow(clippy::needless_borrow)] // the explicit borrow of a raw-pointer field silences rustc's dangerous_implicit_autorefs
/// `asked`: the user just asked for this place (a click, Enter, the address bar, the sidebar, the tree). Only such a
/// load, when Windows refuses it in a way it can ask about, is tried once more with the window (`ask_again`).
pub(crate) unsafe fn navigate(
    app: *mut App,
    t: usize,
    target: Target,
    history: History,
    asked: bool,
) {
    let _ = navigate_with_pick(app, t, target, history, asked, None);
}

unsafe fn navigate_with_pick(
    app: *mut App,
    t: usize,
    target: Target,
    history: History,
    asked: bool,
    promotion: Option<Option<String>>,
) -> Option<u64> {
    let _op = crate::watchdog::op("navigate");
    let identity = {
        let tabs = &(*app).tabs;
        tabs.get(t)?.latest.clone()
    };
    let before = identity.load(Ordering::Relaxed);
    // New-tab creation checks ownership before allocating. Existing focused
    // navigation checks it before changing either tab's state.
    if history == History::Push
        && t == (*app).active
        && !crate::dual::lent(app)
        && (&(*app).tabs)[t].source.is_some()
    {
        let owner = reuse_target(app, &target);
        let now = find_tab((*app).tabs.iter().map(|tab| &tab.latest), &identity)?;
        if identity.load(Ordering::Relaxed) != before || now != (*app).active {
            return None;
        }
        if let Some(owner) = owner {
            let selected = promotion.flatten().into_iter().collect();
            if owner.tab != now && stoppable(cur(app)) {
                cancel_load(app);
            }
            focus_existing(app, owner, true, selected);
            return None;
        }
    }
    let t = find_tab((*app).tabs.iter().map(|tab| &tab.latest), &identity)?;
    if t == (*app).active {
        flush_columns(app);
    }
    crate::panes::stop_hover(app);
    let t = find_tab((*app).tabs.iter().map(|tab| &tab.latest), &identity)?;
    (*app).generation += 1;
    let generation = (*app).generation;
    let tab = &mut (&mut (*app).tabs)[t];
    tab.pending = generation;
    if promotion.is_some() {
        tab.select_after.clear();
    }
    tab.column_pick = promotion.map(|name| (generation, name));
    tab.column_transition = tab.column_browser.then_some(generation);
    tab.latest.store(generation, Ordering::Relaxed);
    // A change notified from here on is not in this load.
    tab.dirty = false;
    if history != History::Refresh {
        (*app).new_item = None;
        tab.deleted = None;
    }
    // Shell destination resolution can pump messages. The issued generation
    // is returned even if it was superseded, and must never retarget that newer load.
    let (name, parsing) = destination(&target);
    if identity.load(Ordering::Relaxed) != generation {
        return Some(generation);
    }
    let Some(t) = find_tab((*app).tabs.iter().map(|tab| &tab.latest), &identity) else {
        return Some(generation);
    };
    if history != History::Refresh {
        (&mut (*app).tabs)[t].loading = Some(Loading {
            name: name.clone(),
            parsing: parsing.clone(),
            reuse: !matches!(target, Target::Search(..))
                && archive_view::split_archive_path(&parsing).is_none(),
            visit: asked
                && t == (*app).active
                && !crate::dual::lent(app)
                && crate::visits::tracking(),
            since: Instant::now(),
            history,
            said: false,
            step: None,
        });
        tabs::set_title((*app).strip, t, &name);
        if t == (*app).active && identity.load(Ordering::Relaxed) == generation {
            present_loading(app);
        }
        note_loading(app);
    }
    if identity.load(Ordering::Relaxed) != generation {
        return Some(generation);
    }
    let Some(t) = find_tab((*app).tabs.iter().map(|tab| &tab.latest), &identity) else {
        return Some(generation);
    };
    let tab = &mut (&mut (*app).tabs)[t];
    // A new navigation stops a search still running in this tab; its results stay until the load lands.
    if let Some(Source::Search(s)) = &mut tab.source {
        s.stop();
    }
    // The worker sorts, as on_enum_done would: a refresh keeps the tab's sort, anything else the folder's remembered
    // one, else load() picks the default.
    let sort = match &tab.source {
        Some(Source::Shell(l)) if history == History::Refresh && !tab.forget_view => {
            Some((l.sort_col, l.sort_desc, l.group))
        }
        _ => None,
    };
    let saved = (*app).session.folders.clone();
    let latest = tab.latest.clone();
    let hwnd = (*app).hwnd.0 as isize;
    crate::sftp_view::OWNER.store(hwnd, Ordering::Relaxed);
    let show = ((*app).profile.show_hidden, (*app).profile.show_protected);
    // The shell's FTP folder lists nothing from the multi-threaded apartment (EnumObjects fails with E_UNEXPECTED;
    // seen 2026-11-13), and the embedded Explorer view shows a web page for it that never reaches the server: an
    // `ftp://` load gets a single-threaded apartment of its own.
    let sta = crate::connect::is_ftp(&parsing);
    // Network's devices are collected from here on.
    if places::is_network(&parsing) {
        places::on_shown(hwnd, history == History::Refresh);
    }
    let again = (asked && history != History::Refresh && !sta).then(|| target.clone());
    // Slow remote / opaque shell providers cannot consume every normal-path
    // worker. The lane prunes retired requests before they open a provider.
    let remote = !ui::is_fs_path(&parsing) || ui::is_remote(&parsing);
    let check = latest.clone();
    let error_name = crate::connect::redact(&parsing);
    let started = crate::jobs::submit_navigation(
        remote,
        move || check.load(Ordering::Relaxed) == generation && !crate::jobs::closing(),
        move || {
            let com = if sta { ComInit::sta() } else { ComInit::mta() };
            let superseded =
                || latest.load(Ordering::Relaxed) != generation || crate::jobs::closing();
            if superseded() {
                return;
            }
            if !com.ok() {
                let _ = ENUM_DONE.post_while(
                    hwnd,
                    WM_ENUM_DONE,
                    Box::new(EnumDone {
                        generation,
                        history,
                        result: Err(LoadError::new(
                            crate::connect::redact(&parsing),
                            E_FAIL.into(),
                        )
                        .into()),
                        gone: None,
                    }),
                    || !superseded(),
                );
                return;
            }
            let mut result = load(target, show, sort, &saved, &superseded);
            let gone = {
                let latest = latest.clone();
                move || latest.load(Ordering::Relaxed) != generation || crate::jobs::closing()
            };
            if let Some(target) = again.filter(|_| may_ask(&result) && !superseded())
                && ask_again(target.clone(), hwnd, gone)
            {
                result = load(target, show, sort, &saved, &superseded);
            }
            // The folder shown came back empty or not at all: it may be gone. Asked here, never on the window's thread.
            let empty = match &result {
                Err(_)
                | Ok(Loaded {
                    source: Source::Browser(_),
                    ..
                }) => true,
                Ok(Loaded {
                    source: Source::Shell(l),
                    ..
                }) => l.items.is_empty() && l.denied.is_none(),
                Ok(_) => false,
            };
            let gone = (history == History::Refresh && empty && ui::is_fs_path(&parsing))
                .then(|| gone_to(&parsing, found))
                .flatten();
            // A newer load of this tab would make on_enum_done drop this one anyway.
            if superseded() {
                fm_core::diag::event(
                    "mailbox-drop",
                    format!("load generation {generation} superseded"),
                );
                return;
            }
            let _ = ENUM_DONE.post_while(
                hwnd,
                WM_ENUM_DONE,
                Box::new(EnumDone {
                    generation,
                    history,
                    result: result.map_err(WireLoadError::from).and_then(WireLoaded::freeze),
                    gone,
                }),
                || !superseded() && !crate::jobs::closing(),
            );
        },
    );
    if let Err(error) = started
        && identity.load(Ordering::Relaxed) == generation
        && !crate::jobs::closing()
    {
        // An admission or spawn failure must finish the pending navigation,
        // not leave the loading view spinning until another user action.
        on_enum_done(
            app,
            Box::new(EnumDone {
                generation,
                history,
                result: Err(
                    LoadError::new(error_name, Error::new(E_FAIL, error.to_string())).into(),
                ),
                gone: None,
            }),
        );
    }
    Some(generation)
}

/// Whether Windows might ask about this failed load: a folder it would not list, or an error it can ask about.
fn may_ask(result: &std::result::Result<Loaded, LoadError>) -> bool {
    match result {
        Ok(Loaded {
            source: Source::Shell(l),
            ..
        }) => l.denied.is_some(),
        // Archive passwords are handled by the app after this worker returns;
        // never ask Windows to open an encrypted archive as a Shell folder.
        Err(e) => e.password.is_none() && fm_core::folder::windows_may_ask(e.err.code()),
        Ok(_) => false,
    }
}

/// Opens `target` again through the same gate (`ShellFolder`) on a single-threaded apartment of its own, where the
/// shell asks its questions on the window `owner`: permission (Continue or Cancel), a share's sign-in. Whether it lists
/// now; Cancel leaves the first answer. The question disables the window until answered, as Explorer's does; the
/// apartment's objects stay on its thread.
/// `superseded`: the load was given up or its tab closed; asked again right before each question, so none comes up
/// over another tab.
fn ask_again(target: Target, owner: isize, superseded: impl Fn() -> bool + Send + 'static) -> bool {
    std::thread::spawn(move || {
        let _com = ComInit::sta();
        let owner = HWND(owner as *mut _);
        let open = || match &target {
            Target::Name(n) => ShellFolder::parse(n),
            Target::Pidl(p) | Target::Search(_, p) => ShellFolder::from_pidl(p),
        };
        let folder = match open() {
            Err(e) if fm_core::folder::windows_may_ask(e.code()) && !superseded() && matches!(&target, Target::Name(n) if fm_core::folder::connect_share(n, owner)) => open(),
            other => other,
        };
        folder.and_then(|f| if superseded() { Err(E_ABORT.into()) } else { f.enumerate_asking(owner) }).is_ok()
    })
    .join()
    .unwrap_or(false)
}

/// Finished loads, for WM_ENUM_DONE.
pub(crate) static ENUM_DONE: crate::mailbox::Mailbox<Box<EnumDone>> =
    crate::mailbox::Mailbox::new();

/// Navigates the active tab.
pub(crate) unsafe fn go(app: *mut App, target: Target, history: History) {
    crate::column_browser::cancel_pending_menu(app);
    // Every caller but `refresh` is something the user just did (a click, Enter, a menu pick, Back).
    navigate(
        app,
        (*app).active,
        target,
        history,
        history != History::Refresh,
    );
}

/// Promotes a passive column through the existing navigation path. The
/// selected row belongs only to this particular load, not a later navigation.
pub(crate) unsafe fn column_promote(
    app: *mut App,
    folder: String,
    pick: Option<String>,
) -> Option<u64> {
    navigate_with_pick(
        app,
        (*app).active,
        Target::Name(folder),
        History::Push,
        true,
        Some(pick),
    )
}

fn exact_column_pick(name: &str, mut paths: impl Iterator<Item = String>) -> bool {
    paths.any(|path| path == name)
}

fn take_column_pick(
    pending: &mut Option<(u64, Option<String>)>,
    generation: u64,
) -> Option<Option<String>> {
    pending.take().filter(|(id, _)| *id == generation).map(|(_, name)| name)
}

/// Where to go when `name` does not parse: Windows without Home (older Windows 10 builds) starts at This PC.
/// `%NAME%` references in a typed address, expanded as Explorer does; an unknown name stays as typed.
pub(crate) fn expand_env(s: &str, get: impl Fn(&str) -> Option<String>) -> String {
    let (mut out, mut rest) = (String::new(), s);
    while let Some(a) = rest.find('%') {
        let after = &rest[a + 1..];
        let Some(b) = after.find('%').filter(|&b| b > 0) else {
            break;
        };
        match get(&after[..b]) {
            Some(v) => {
                out.push_str(&rest[..a]);
                out.push_str(&v);
            }
            None => out.push_str(&rest[..a + b + 2]),
        }
        rest = &after[b + 1..];
    }
    out.push_str(rest);
    out
}

/// What a file system path is now, by the error Windows gives for it (`gone_to`).
#[derive(Clone, Copy, PartialEq, Debug)]
enum Found {
    Folder,
    /// Not found, its path not found, or a name that cannot be.
    Missing,
    /// A local drive that is not there any more, or has no medium.
    NoDrive,
    /// A file (inside an archive the folder is a member), may not be read, does not answer, any other error.
    Other,
}

fn found(path: &str) -> Found {
    match std::fs::metadata(path) {
        Ok(m) if m.is_dir() => Found::Folder,
        Ok(_) => Found::Other,
        // ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, ERROR_INVALID_NAME, ERROR_DIRECTORY
        Err(e) => match e.raw_os_error() {
            Some(2 | 3 | 123 | 267) => Found::Missing,
            // ERROR_INVALID_DRIVE, ERROR_NOT_READY: a network drive letter says neither while it only sleeps.
            Some(15 | 21) if !ui::is_remote(path) => Found::NoDrive,
            _ => Found::Other,
        },
    }
}

/// Where a tab showing file system folder `path` goes once the folder is gone (deleted, renamed elsewhere, its drive
/// removed): its nearest parent that exists, else This PC, as Explorer does. None while the folder exists, may not be
/// read, or does not answer: a share that is asleep or slow is not gone. Decided by the error each path gives, never
/// by a wait.
fn gone_to(path: &str, found: impl Fn(&str) -> Found) -> Option<String> {
    match found(path) {
        Found::Missing => {}
        Found::NoDrive => return Some(ui::THIS_PC.into()),
        Found::Folder | Found::Other => return None,
    }
    for up in std::path::Path::new(path).ancestors().skip(1) {
        let up = up.to_string_lossy();
        match found(&up) {
            Found::Folder => return Some(up.into_owned()),
            Found::Missing => {}
            Found::NoDrive => break,
            Found::Other => return None,
        }
    }
    Some(ui::THIS_PC.into())
}

fn fallback_of(name: &str) -> Option<&'static str> {
    name.eq_ignore_ascii_case(settings::HOME_START)
        .then_some("shell:MyComputerFolder")
}

/// Worker side: the listing sorted by `sort` (shell column, descending, grouped by date; else `saved` for the
/// folder, else `default_sort`). No icon is looked up here: one slow file would hold the whole folder (#129).
/// Once `superseded` says a newer load of the tab started, gives up after enumerating (an error nobody reads).
fn load(
    target: Target,
    (show_hidden, show_protected): (bool, bool),
    sort: Option<(u32, bool, Option<u32>)>,
    saved: &[(String, session::FolderView)],
    superseded: &dyn Fn() -> bool,
) -> std::result::Result<Loaded, LoadError> {
    if let Target::Name(n) = &target
        && fm_core::sftp::is_sftp(n)
    {
        return crate::sftp_view::load(n, superseded)
            .map_err(|err| LoadError::new(crate::connect::redact(n), err));
    }
    if let Target::Name(n) = &target
        && let Some((archive, dir)) =
            archive_view::split_archive_path(n).filter(|(a, _)| a.is_file())
    {
        return source::load_archive(&archive, &dir).map_err(|err| {
            use fm_core::archive::ArchiveError;
            LoadError {
                name: n.clone(),
                password: match err {
                    ArchiveError::PasswordMissing => Some(false),
                    ArchiveError::PasswordWrong => Some(true),
                    ArchiveError::Cancelled | ArchiveError::Failed(_) => None,
                },
                err: Error::new(E_FAIL, err.to_string()),
            }
        });
    }
    let folder = match target {
        Target::Name(n) => ShellFolder::parse(&n)
            .or_else(|e| fallback_of(&n).map_or(Err(e), ShellFolder::parse))
            .map_err(|err| LoadError::new(n, err))?,
        Target::Pidl(p) | Target::Search(_, p) => {
            ShellFolder::from_pidl(&p).map_err(|err| LoadError::new(String::new(), err))?
        }
    };
    let crumbs = crumbs_of(&folder);
    let icon = folder_icon(&folder.pidl);
    // A filesystem folder Windows refuses to read (C:\System Volume Information): why, for the status bar.
    let why = || {
        ui::is_fs_path(&folder.parsing_name)
            .then(|| std::fs::read_dir(&folder.parsing_name).err())
            .flatten()
            .filter(|e| e.kind() == std::io::ErrorKind::PermissionDenied)
            .map(|e| e.to_string())
    };
    // Listing Network can block for half a minute: the collector does it, and what it has found so far is shown.
    let listed = if places::is_network(&folder.parsing_name) {
        Ok(places::devices(&folder))
    } else {
        folder.enumerate_cancellable(superseded)
    };
    if superseded() {
        return Err(LoadError::new(String::new(), E_ABORT.into()));
    }
    let (mut items, mut denied) = match listed {
        Ok(items) => (items, None),
        Err(e) => match why() {
            // An empty listing that says why: the embedded Explorer view could not read it either.
            Some(e) => (Vec::new(), Some(e)),
            // An FTP server that refused the login or did not answer: say so (the embedded view would show a blank page).
            None if crate::connect::is_ftp(&folder.parsing_name) => {
                return Err(LoadError::new(folder.parsing_name.clone(), e));
            }
            // The folder exists but we cannot list it (a phone, an odd namespace extension): the embedded Explorer view.
            None => {
                return Ok(Loaded {
                    source: Source::Browser(source::BrowserPlace::of(&folder)),
                    crumbs,
                    icon,
                    unsorted: false,
                });
            }
        },
    };
    if superseded() {
        return Err(LoadError::new(String::new(), E_ABORT.into()));
    }
    items.retain(|i| i.is_shown(show_hidden, show_protected));
    if items.is_empty() && denied.is_none() {
        denied = why();
    }
    // A file system folder with no memory of its own takes its type's default ("Apply to Folders").
    let apartment_bound = sorts_on_ui_thread(&folder.parsing_name);
    let pictures = (ui::is_fs_path(&folder.parsing_name) && !apartment_bound).then(pictures_roots);
    let kind = pictures
        .as_deref()
        .filter(|_| !is_downloads(&folder.parsing_name))
        .map(|roots| kind_of(&folder.parsing_name, roots));
    let find = |key: &str| saved.iter().find(|(k, _)| k.eq_ignore_ascii_case(key)).map(|(_, f)| f);
    let explicit = find(&folder.parsing_name);
    let shared = kind.and_then(|k| find(k.key()));
    let fv = explicit.or(shared);
    let columns = match fv.filter(|f| !f.cols.is_empty()) {
        Some(f) => {
            let mut menu = folder.menu_columns();
            menu.extend(crate::own_cols::offered(&folder.parsing_name));
            // A column picked in "More..." is not one the header menu lists: asked for by its index, whether the memory
            // is this folder's own or its type's.
            let beyond = extra_wanted(&menu.iter().map(|c| c.index).collect::<Vec<_>>(), &f.cols);
            menu.extend(folder.columns_at(&beyond));
            let offered: Vec<u32> = menu.iter().map(|c| c.index).collect();
            chosen_columns(&offered, &f.cols)
                .into_iter()
                .filter_map(|i| menu.iter().find(|c| c.index == i).cloned())
                .collect()
        }
        None => folder.columns(),
    };
    // No memory of the folder: This PC and Network open grouped, as Explorer shows them.
    let sort = sort.or_else(|| fv.map(|f| (f.sort.0, f.sort.1, f.group))).unwrap_or_else(|| {
        let (col, desc, group) = default_sort(&folder.parsing_name, &columns);
        (
            col,
            desc,
            group.or_else(|| places::default_group(&folder, &columns)),
        )
    });
    // The title and Auto consume the same snapshot. Restrict it to actual
    // filesystem folders: virtual Shell namespaces have no file/folder
    // split, and libraries/ZIP folders' properties are apartment-bound.
    let stats = if ui::is_fs_path(&folder.parsing_name) && !apartment_bound && denied.is_none() {
        ListingStats::measure(&items, superseded)
    } else {
        None
    };
    if superseded() {
        return Err(LoadError::new(String::new(), E_ABORT.into()));
    }
    let built_in_view = places::default_view(&folder.parsing_name).or_else(|| {
        pictures.as_deref().and_then(|roots| default_view(&folder.parsing_name, roots))
    });
    let proposal = stats
        .as_ref()
        .and_then(|s| s.shown.composition())
        .and_then(crate::auto_view::classify);
    let presentation =
        crate::presentation::resolve::Resolved::resolve(explicit, shared, proposal, built_in_view);
    let icons = vec![ICON_UNKNOWN; items.len()];
    let cells = vec![std::cell::OnceCell::new(); items.len()];
    let mut l = Listing {
        folder,
        items,
        stats,
        columns,
        icons,
        cells,
        sort_col: sort.0,
        sort_desc: sort.1,
        group: sort.2,
        groups: Vec::new(),
        folded: Default::default(),
        filters: Vec::new(),
        held: Vec::new(),
        hide: Default::default(),
        layout: fv.map_or(Vec::new(), |f| f.cols.clone()),
        presentation,
        kind,
        built_in_view,
        home: None,
        denied,
        id: LISTINGS.fetch_add(1, Ordering::Relaxed) + 1,
        content_gen: 0,
        color_revision: None,
    };
    if is_home(&l) {
        l.home = Some(home::build(&l.folder, &l.items));
    }
    // A library (Windows.Storage.Search) crashes on any property read made in this MTA (GetDetailsEx: an access
    // violation, not an error), and sorting, grouping and icons read properties: libraries and archive folders get
    // them on the UI thread instead.
    // shortcut: a big library sorts on the UI thread; give those an STA worker of their own if one stalls.
    let unsorted = l.home.is_none() && apartment_bound;
    if unsorted {
        return Ok(Loaded {
            source: Source::Shell(l),
            crumbs,
            icon,
            unsorted,
        });
    }
    // After the Home build: its tiles keep the enumeration order.
    unsafe { sort_listing(&mut l, None) };
    Ok(Loaded {
        source: Source::Shell(l),
        crumbs,
        icon,
        unsorted,
    })
}

/// The Libraries root, a library, or a folder inside an archive file (.zip, .cab): apartment-threaded folders whose
/// properties only the UI thread may read. This PC, the Recycle Bin, Network and Control Panel are not.
fn sorts_on_ui_thread(parsing_name: &str) -> bool {
    let lower = parsing_name.to_lowercase();
    lower.starts_with("::{031e4825-7b94-4dc3-b131-e946b44c8dd5}")
        || lower.contains(".library-ms")
        || (ui::is_fs_path(parsing_name)
            && !std::path::Path::new(parsing_name).is_dir()
            && std::path::Path::new(parsing_name).ancestors().any(|a| a.is_file()))
}

/// The kind of file system folder that shares a default view ("Apply to Folders").
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum FolderKind {
    General,
    Pictures,
}

impl FolderKind {
    /// The folders.txt key of this kind's default.
    pub(crate) fn key(self) -> &'static str {
        match self {
            FolderKind::General => session::DEFAULT_GENERAL,
            FolderKind::Pictures => session::DEFAULT_PICTURES,
        }
    }
}

/// The user's Pictures, Videos, Camera Roll and Screenshots known folders.
pub(crate) fn pictures_roots() -> Vec<String> {
    use windows::Win32::UI::Shell::{
        FOLDERID_CameraRoll,
        FOLDERID_Pictures,
        FOLDERID_Screenshots,
        FOLDERID_Videos,
    };
    [FOLDERID_Pictures, FOLDERID_Videos, FOLDERID_CameraRoll, FOLDERID_Screenshots]
        .iter()
        .filter_map(panes::known_folder)
        .collect()
}

/// Whether `path` is `root` or inside it: case and trailing backslashes do not matter, and `C:\x\Pictures2` is not
/// inside `C:\x\Pictures`.
fn is_inside(path: &str, root: &str) -> bool {
    let (path, root) = (
        path.trim_end_matches('\\').to_lowercase(),
        root.trim_end_matches('\\').to_lowercase(),
    );
    !root.is_empty()
        && path
            .strip_prefix(&root)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('\\'))
}

/// A folder in or under one of the `pictures` roots is a pictures folder, every other file system folder a general one.
pub(crate) fn kind_of(path: &str, pictures: &[String]) -> FolderKind {
    if pictures.iter().any(|r| is_inside(path, r)) {
        FolderKind::Pictures
    } else {
        FolderKind::General
    }
}

/// The type of the active folder when "Apply to Folders" applies to it: a file system folder (not Home, a search or an
/// archive).
pub(crate) unsafe fn view_kind(app: *mut App) -> Option<FolderKind> {
    listing(app).filter(|l| !is_home(l)).and_then(|l| l.kind)
}

/// A folder of the file system: a path, and not a file the shell opens as a folder (a ZIP's path is a file's).
pub(crate) fn is_fs_folder(f: &ShellFolder) -> bool {
    ui::is_fs_path(&f.parsing_name)
        && ShellFolder::split_pidl(&f.pidl).is_some_and(|(_, it)| source::named_folder(&it))
}

/// The view a folder with no remembered one opens in: pictures folders in large icons.
pub(crate) fn default_view(path: &str, pictures: &[String]) -> Option<views::View> {
    (kind_of(path, pictures) == FolderKind::Pictures).then_some(views::View::Icons)
}

/// The Downloads folder has a default of its own (`default_sort`): a type's default neither reaches it nor comes from it.
pub(crate) fn is_downloads(path: &str) -> bool {
    let trim = |s: &str| s.trim_end_matches('\\').to_lowercase();
    panes::known_folder(&FOLDERID_Downloads).is_some_and(|d| trim(&d) == trim(path))
}

/// Downloads opens newest first (its first date column, descending) grouped by date; every other folder by name.
fn default_sort(parsing_name: &str, columns: &[Column]) -> (u32, bool, Option<u32>) {
    match columns.iter().find(|c| c.kind == SHCOLSTATE_TYPE_DATE) {
        Some(c) if is_downloads(parsing_name) => (c.index, true, Some(c.index)),
        _ => (0, false, None),
    }
}

fn folder_icon(pidl: &Pidl) -> (usize, i32) {
    let mut fi = SHFILEINFOW::default();
    let flags = SHGFI_PIDL | SHGFI_SYSICONINDEX | SHGFI_SMALLICON;
    let himl = unsafe {
        SHGetFileInfoW(
            PCWSTR(pidl.as_ptr() as *const u16),
            FILE_FLAGS_AND_ATTRIBUTES(0),
            Some(&mut fi),
            size_of::<SHFILEINFOW>() as u32,
            flags,
        )
    };
    (himl, fi.iIcon)
}

/// The folder and its ancestors up to (not including) the desktop root, root first.
pub(crate) fn crumbs_of(folder: &ShellFolder) -> Vec<Crumb> {
    let crumb = |f: &ShellFolder| Crumb {
        name: f.name.clone(),
        parsing: f.parsing_name.clone(),
        pidl: Some(f.pidl.clone()),
    };
    let mut out = vec![crumb(folder)];
    let mut next = folder.parent();
    while let Some(f) = next {
        if f.pidl.is_empty() {
            break;
        }
        out.push(crumb(&f));
        next = f.parent();
    }
    out.reverse();
    out
}

/// The position of the tab whose `latest` counter is `id`, if it is still open (each tab has its own counter).
fn find_tab<'a>(
    mut latests: impl Iterator<Item = &'a Arc<AtomicU64>>,
    id: &Arc<AtomicU64>,
) -> Option<usize> {
    latests.position(|l| Arc::ptr_eq(l, id))
}

fn finish_column_transition(current: &mut Option<u64>, generation: u64) -> bool {
    if *current == Some(generation) {
        *current = None;
        true
    } else {
        false
    }
}

/// A consumed load's suppression survives every completion/error branch.
/// The tab may move/close, or a nested navigation can supersede its generation.
struct ColumnTransitionGuard {
    app: *mut App,
    identity: Arc<AtomicU64>,
    generation: u64,
}

impl Drop for ColumnTransitionGuard {
    fn drop(&mut self) {
        unsafe {
            let Some(t) = find_tab(
                (*self.app).tabs.iter().map(|tab| &tab.latest),
                &self.identity,
            ) else {
                return;
            };
            if finish_column_transition(
                &mut (&mut (*self.app).tabs)[t].column_transition,
                self.generation,
            ) && t == (*self.app).active
            {
                crate::column_browser::schedule(self.app);
            }
        }
    }
}

/// A canonical collision never installs the duplicate listing. Restore the
/// original context (or remove the still-empty tab) and activate the owner
/// only if the discarded request was focused.
unsafe fn redirect_duplicate(app: *mut App, t: usize, owner: ReuseOwner) {
    // A pending restored alias may resolve after the first UI paint.
    // Consolidating it is not a user click on the existing owner.
    let _quiet = (!(&(*app).tabs)[t].loading.as_ref().is_some_and(|l| l.visit))
        .then(crate::visits::suppress);
    let active = t == (*app).active;
    let (selected, search, existing) = {
        let tab = &mut (&mut (*app).tabs)[t];
        let mut selected = std::mem::take(&mut tab.select_after);
        if let Some((_, Some(pick))) = tab.column_pick.take() {
            selected.push(pick);
        }
        (selected, tab.search_after.take(), tab.source.is_some())
    };
    if existing {
        if active {
            cancel_load(app);
        } else if !crate::dual::in_other(app, t, |app| cancel_load(app)) {
            retire_load(app, t);
        }
    } else {
        close_tab(app, t);
    }
    note_loading(app);
    if let Some(owner) = focus_existing(app, owner, active, selected)
        && let Some(query) = search
    {
        let tab = &mut (&mut (*app).tabs)[owner];
        if active && owner == (*app).active && tab.pending == 0 {
            source::start_search(app, owner, &query, true);
        } else {
            tab.search_after = Some(query);
        }
    }
}

pub(crate) unsafe fn on_enum_done(app: *mut App, done: Box<EnumDone>) {
    let _op = crate::watchdog::op("show a loaded folder (nav::on_enum_done)");
    let Some(mut t) = (*app).tabs.iter().position(|x| x.pending == done.generation) else {
        fm_core::diag::event(
            "mailbox-drop",
            format!("load generation {} has no tab", done.generation),
        );
        return;
    };
    // Typed aliases may only become equal once the worker resolves their
    // canonical Shell identity. Reject a second listing before binding it or
    // lending the UI to the other pane. Only ordinary folder sources merge.
    if done.history != History::Refresh
        && !crate::dual::lent(app)
        && let Ok(loaded) = &done.result
        && let WireSource::Shell(l) = &loaded.source
        && let Some(owner) = directory_owner(
            app,
            &l.folder.parsing_name,
            Some(&l.folder.pidl),
            Some(t),
            false,
        )
    {
        let Some(t) = (*app).tabs.iter().position(|x| x.pending == done.generation) else {
            return;
        };
        redirect_duplicate(app, t, owner);
        return;
    }
    // The other pane's tab lands in its own list, as the focused one's does.
    let mut done = Some(done);
    if crate::dual::in_other(app, t, |app| {
        if let Some(d) = done.take() {
            on_enum_done(app, d)
        }
    }) {
        return;
    }
    let Some(done) = done else { return };
    let column_transition_guard = ColumnTransitionGuard {
        app,
        identity: (&(*app).tabs)[t].latest.clone(),
        generation: done.generation,
    };
    (&mut (*app).tabs)[t].pending = 0;
    let column_pick = take_column_pick(&mut (&mut (*app).tabs)[t].column_pick, done.generation);
    // The folder shown is gone: the tab goes up, and Back returns to where it was.
    if let Some(place) = done.gone {
        navigate(app, t, Target::Name(place), History::Push, false);
        return;
    }
    let loading = (&mut (*app).tabs)[t].loading.take();
    let was_loading = loading.is_some();
    let visit = loading.as_ref().is_some_and(|l| l.visit);
    let hwnd = (*app).hwnd;
    let list = (*app).list;
    // Only now, on the accepting UI apartment, bind the folder again.
    let result = done.result.map_err(LoadError::from).and_then(WireLoaded::bind);
    if column_transition_guard.identity.load(Ordering::Relaxed) != done.generation {
        return;
    }
    let Some(now) = find_tab(
        (*app).tabs.iter().map(|x| &x.latest),
        &column_transition_guard.identity,
    ) else {
        return;
    };
    t = now;
    let loaded = match result {
        Err(LoadError {
            name,
            err,
            password,
        }) => {
            fm_core::diag::event(
                "nav-load-failed",
                format!(
                    "{} hresult={:#010x}",
                    fm_core::diag::place(&name),
                    err.code().0
                ),
            );
            // An archive with encrypted names: ask for its password and load it again. The prompt is modal over the
            // window; the tab is looked at again after it.
            let archive = archive_view::split_archive_path(&name).map(|(a, _)| a);
            let mut cancelled = false;
            if let (Some(wrong), Some(archive)) = (password, archive) {
                let id = (&(*app).tabs)[t].latest.clone();
                let asked = source::ask_password(app, &archive, wrong);
                // A modal prompt can pump a navigation of this tab. An answered
                // result for the old generation must never retarget the new one.
                if id.load(Ordering::Relaxed) != done.generation {
                    return;
                }
                // The prompt pumps messages: a tab may have closed meanwhile and moved this one, or closed it.
                let Some(now) = find_tab((*app).tabs.iter().map(|x| &x.latest), &id) else {
                    return;
                };
                t = now;
                match asked {
                    Some(pw) => {
                        fm_core::archive::set_password(&archive, pw);
                        navigate(app, t, Target::Name(name), done.history, false);
                        return;
                    }
                    None => cancelled = true,
                }
            }
            let active = t == (*app).active;
            // Decide about the tab before the message box: it pumps messages and other loads may land meanwhile.
            if (&mut (*app).tabs)[t].source.is_none()
                && (*app).tabs.len() > 1
                && !crate::dual::lent(app)
            {
                close_tab(app, t);
            } else if was_loading {
                // The old place comes back: its items, title and crumbs.
                if let Some(s) = &(&(*app).tabs)[t].source {
                    tabs::set_title((*app).strip, t, &crate::connect::redact(&s.title()));
                }
                if active {
                    save_view_state(app);
                    let tab = cur(app);
                    let (top, selected) = (tab.top, std::mem::take(&mut tab.selected));
                    show(
                        app,
                        Show::Restore {
                            top,
                            selected,
                            columns: true,
                        },
                    );
                }
            } else if active && let Some(s) = &(&(*app).tabs)[t].source {
                set_address(app, &crate::connect::redact(&s.editing_name()));
            }
            note_loading(app);
            panes::forget_probe(&name, hwnd);
            if !cancelled {
                message(
                    hwnd,
                    &trf(
                        "err.open",
                        &[
                            ("name", &crate::connect::redact(&name)),
                            ("error", &crate::connect::redact(&err.to_string())),
                        ],
                    ),
                );
            }
            return;
        }
        Ok(loaded) => loaded,
    };
    let mut loaded = loaded;
    if let Source::Shell(l) = &mut loaded.source
        && loaded.unsorted
    {
        sort_listing(l, None);
    }
    if column_transition_guard.identity.load(Ordering::Relaxed) != done.generation {
        return;
    }
    let Some(now) = find_tab(
        (*app).tabs.iter().map(|x| &x.latest),
        &column_transition_guard.identity,
    ) else {
        return;
    };
    t = now;

    if done.history != History::Refresh
        && !crate::dual::lent(app)
        && let Source::Shell(l) = &loaded.source
        && let Some(owner) = directory_owner(
            app,
            &l.folder.parsing_name,
            Some(&l.folder.pidl),
            Some(t),
            false,
        )
    {
        if column_transition_guard.identity.load(Ordering::Relaxed) != done.generation {
            return;
        }
        let Some(t) = find_tab(
            (*app).tabs.iter().map(|x| &x.latest),
            &column_transition_guard.identity,
        ) else {
            return;
        };
        let tab = &mut (&mut (*app).tabs)[t];
        tab.loading = loading;
        tab.column_pick = column_pick.map(|pick| (done.generation, pick));
        redirect_duplicate(app, t, owner);
        return;
    }

    // A passive pick is an exact path, not the ordinary external-selection
    // case-insensitive fallback. Validate against the newly loaded, locally
    // owned source before taking mutable tab/source references.
    let promoted = column_pick.is_some();
    let column_pick = if let Some(name) = column_pick.flatten() {
        let id = (&(*app).tabs)[t].latest.clone();
        let exact = matches!(&loaded.source, Source::Shell(l)
            if exact_column_pick(&name, l.items.iter().map(|item| item.parsing_name())));
        if id.load(Ordering::Relaxed) != done.generation {
            return;
        }
        let Some(now) = find_tab((*app).tabs.iter().map(|x| &x.latest), &id) else {
            return;
        };
        t = now;
        exact.then_some(name)
    } else {
        None
    };
    let active = t == (*app).active;
    let refresh = done.history == History::Refresh;
    // Read before the listing goes: in group view the list asks it (the groups callback) where each row is.
    let (shown, shown_top) = if refresh && active {
        (
            list::selected_indices(list),
            SendMessageW(list, LVM_GETTOPINDEX, None, None).0 as i32,
        )
    } else {
        (Vec::new(), 0)
    };
    let editing = active && SendMessageW(list, LVM_GETEDITCONTROL, None, None).0 != 0;
    // Search results left for good are kept with where the list was (Tab::leave).
    if active && !refresh {
        save_view_state(app);
    }
    let saved = (*app).session.folders.clone();
    let tab = &mut (&mut (*app).tabs)[t];
    let old = tab.source.take();
    let forget = std::mem::take(&mut tab.forget_view);
    let left_archive = match &old {
        Some(Source::Archive(a)) => Some(a.listing.archive.clone()),
        _ => None,
    };
    let mut sort = None;
    let mut carry = None;
    let mut icons = std::collections::HashMap::new();
    let mut keep: Vec<String> = Vec::new();
    let mut top = 0;
    if let Some(old) = old {
        match done.history {
            History::Push => {
                let left = tab.leave(old);
                tab.back.push(left);
                tab.forward.clear();
                tab.skipped.clear();
            }
            History::Back => {
                let left = tab.leave(old);
                land(&mut tab.forward, left, std::mem::take(&mut tab.skipped));
            }
            History::Forward => {
                let left = tab.leave(old);
                land(&mut tab.back, left, std::mem::take(&mut tab.skipped));
            }
            History::Refresh => {
                if !forget && let Source::Shell(old) = &old {
                    // What an item the reload finds unchanged (same PIDL bytes) shows until its icon is looked up again.
                    let known = old.items.iter().zip(&old.icons).filter(|p| *p.1 != ICON_UNKNOWN);
                    icons =
                        known.map(|(it, &i)| (source::pidl_bytes(&it.pidl).to_vec(), i)).collect();
                    sort = Some((old.sort_col, old.sort_desc, old.group));
                    carry = Some((
                        old.columns.clone(),
                        old.layout.clone(),
                        old.filters.clone(),
                        old.folded.clone(),
                        old.hide.clone(),
                    ));
                    if active {
                        keep = shown
                            .iter()
                            .filter_map(|&i| old.items.get(i))
                            .map(|i| i.parsing_name())
                            .collect();
                        top = shown_top;
                    } else {
                        keep = std::mem::take(&mut tab.selected);
                        top = tab.top;
                    }
                }
            }
        }
    }
    // A reload adds them to the selection it keeps: "Show in folder" may have selected others already.
    if promoted {
        tab.select_after.clear();
        keep = column_pick.into_iter().collect();
    } else if !tab.select_after.is_empty() {
        let after = std::mem::take(&mut tab.select_after);
        if refresh {
            keep.extend(after)
        } else {
            keep = after
        }
    }
    let mut src = loaded.source;
    // One shot: any load of the tab ends the delete's wait, except a reload while the delete still runs.
    let deleted = if refresh && tab.deleted.as_ref().is_some_and(|d| d.at.is_none()) {
        None
    } else {
        tab.deleted.take()
    };
    let home = matches!(&src, Source::Shell(l) if is_home(l));
    let after_delete = deleted
        .filter(|_| active)
        .and_then(|d| d.next_for(refresh, &src.parsing_name(), home, &keep, Instant::now()));

    if let Source::Shell(l) = &mut src {
        // A reload keeps the header, so the listing keeps the columns it shows (a column toggled while it ran), their
        // layout. Presentation is resolved as a pair from the newly loaded
        // composition and current preference scopes, never carried piecemeal.
        let mut regroup = false;
        let mut filtered = false;
        if let Some((columns, layout, filters, folded, hide)) = carry {
            regroup = columns.iter().map(|c| c.index).ne(l.columns.iter().map(|c| c.index));
            (l.columns, l.layout) = (columns, layout);
            // The filters and the folded groups are the tab's, like its sort: a reload keeps them. So does a compare's
            // hold, until the compare that the reload starts lands.
            filtered = !filters.is_empty() || !hide.is_empty();
            (l.filters, l.folded, l.hide) = (filters, folded, hide);
        }
        // load() sorted by the sort the tab had then; only a sort changed meanwhile (a header click) sorts again.
        if let Some((c, d, g)) =
            sort.filter(|&s| regroup || s != (l.sort_col, l.sort_desc, l.group))
        {
            l.sort_col = c;
            l.sort_desc = d;
            l.group = g;
            let colors = color_snapshot(app, l);
            sort_listing(l, colors.as_ref());
        }
        if filtered {
            let colors = color_snapshot(app, l);
            apply_filters(l, colors.as_ref());
        }
        // The load worker captured an older preference snapshot. Resolve
        // both dimensions against the current scopes and the new composition.
        l.resolve_presentation(&saved);
        // What each row showed before a reload, for the worker's placeholders: every icon is looked up again, so
        // an overlay or a renamed file's icon follows, and a row whose icon is unchanged is not drawn twice.
        if active && let Some(r) = &mut (*app).views.row_icons {
            r.seen = icons;
        }
    }
    if !refresh {
        tab.transient_view = None;
    }
    let shell = matches!(src, Source::Shell(_));
    if visit
        && active
        && !refresh
        && !crate::dual::lent(app)
        && let Source::Shell(l) = &src
        && l.denied.is_none()
    {
        crate::visits::record(crate::visits::Kind::Folder, &l.folder.parsing_name);
    }
    tab.name = src.parsing_name();
    tab.crumbs = loaded.crumbs;
    tab.icon = loaded.icon;
    tabs::set_title((*app).strip, t, &crate::connect::redact(&src.title()));
    if !refresh {
        if !(*app).secondary {
            (*app).recent.reload(); // another window's Clear or visits since
        }
        (*app).recent.push(&crate::connect::redact(&tab.name)); // recents are saved to disk
        if !(*app).secondary {
            (*app).recent.save();
            // Tests drive windows too, and the test scripts run on a scratch profile (they always set both
            // variables): neither may rewrite the user's jump list.
            let scratch = ["FILEBOX_REG_BASE", "FILEBOX_INSTALL_DIR"]
                .iter()
                .any(|v| std::env::var_os(v).is_some());
            if !cfg!(test) && !scratch {
                crate::refresh_jump_list((*app).recent.items().to_vec());
            }
        }
    }
    tab.source = Some(src);
    // An archive left for somewhere else: its password goes once no tab shows it (Back asks again).
    if let Some(a) = left_archive {
        forget_unshown(app, &a);
    }
    if active {
        // After Reset Folders the reload shows the folder's default columns, not the header it had.
        show(
            app,
            if refresh {
                Show::Restore {
                    top,
                    selected: keep,
                    columns: forget,
                }
            } else {
                Show::Fresh(keep)
            },
        );
        // The place reached is read once it has loaded: while loading, the crumbs were a stand-in.
        if was_loading {
            crate::breadcrumb::read_focus((*app).crumbs);
        }
        // The deleted rows are gone for good only when none of them is selected again.
        if let Some(next) = after_delete.filter(|_| list::selected_indices(list).is_empty())
            && let Some(l) = listing(app)
            && let Some(&i) =
                selection_matches(&[next], l.items.iter().map(|i| i.parsing_name())).first()
        {
            list::select_after_delete(list, i, l.items.len());
        }
        commands::rename_new_item(app, editing);
    } else {
        tab.top = top;
        tab.selected = keep;
    }
    // After `show`: a crash while the listing goes on screen still leaves the place recorded.
    note_loading(app);
    crate::instance::signal_loaded(hwnd);
    let tabs = &(*app).tabs;
    if let Some(Source::Shell(l)) = tabs.get(t).and_then(|x| x.source.as_ref())
        && places::is_this_pc(&l.folder.parsing_name)
    {
        places::read_space(app, &l.items);
    }
    let pending_search = if shell {
        (&mut (*app).tabs)[t].search_after.take()
    } else {
        None
    };
    if let Some(q) = pending_search {
        source::start_search(app, t, &q, true);
    }
    // A refresh reloads the same place; saving there made the settings folder refresh itself via session.txt.
    if !refresh {
        session_changed(app);
    }
}

/// Puts the active tab into the list (or the embedded browser), address bar, breadcrumb, title and toolbar; a
/// navigation still in flight then shows its destination over it.
pub(crate) unsafe fn show(app: *mut App, mode: Show) {
    stop_skeleton(app);
    show_source(app, mode);
    // Every way a place lands in the window comes here: a load, a tab switch, a tab closed.
    if !crate::dual::lent(app) {
        crate::shellwin::follow(app);
    }
    if cur(app).loading.is_some() {
        present_loading(app);
    }
    crate::compare_view::listing_shown(app);
}

/// Puts the active tab into the list; the window's chrome follows (`show_chrome`) unless the list is the other
/// pane's, lent for the call (`dual::lend`).
unsafe fn show_source(app: *mut App, mode: Show) {
    let lent = crate::dual::lent(app);
    list::set_groups(app, false);
    crate::tags::fresh(app);
    // Parked tabs and worker-completed listings may have an older Color
    // projection. Refresh their model before exposing the native row count.
    refresh_color_model(app);
    let hwnd = (*app).hwnd;
    let list = (*app).list;
    let non_folder_view = {
        let a = &mut *app;
        let tab = &mut a.tabs[a.active];
        match &mut tab.source {
            Some(Source::Shell(l)) => {
                l.resolve_presentation(&a.session.folders);
                None
            }
            Some(_) => {
                Some(tab.transient_view.unwrap_or_else(|| views::View::parse(&a.profile.view)))
            }
            None => None,
        }
    };
    if let Some(view) = non_folder_view {
        views::show_view(app, view);
    }
    let tab = cur(app);
    // A completed unsupported navigation leaves the workspace mode. A load
    // still in flight keeps the request until its destination is known.
    let left_columns = tab.column_browser
        && tab.loading.is_none()
        && !lent
        && !crate::column_browser::enabled(app);
    if left_columns {
        tab.column_browser = false;
    }
    let Some(src) = &tab.source else {
        if !lent {
            source::leave_browser(app);
        }
        if (*app).views.column_adapter && !crate::column_browser::enabled(app) {
            views::show_view(app, views::View::parse(&(*app).profile.view));
        }
        views::reconcile_images(app);
        views::reset(app, 0);
        SendMessageW(list, LVM_SETITEMCOUNT, Some(WPARAM(0)), Some(LPARAM(0)));
        set_columns(app, &[]);
        if !lent {
            show_chrome(app);
        }
        return;
    };

    // The embedded view shows in the focused pane only; the other pane's list stays empty under its name.
    match src {
        _ if lent => {}
        Source::Browser(b) => source::enter_browser(app, b),
        _ => source::leave_browser(app),
    }
    crate::own_cols::shown(app);
    let restore_native = (*app).views.column_adapter && !crate::column_browser::enabled(app);
    if (left_columns || restore_native) && matches!(src, Source::Shell(l) if is_home(l)) {
        views::show_view(app, views::View::parse(&(*app).profile.view));
    }
    if let Source::Shell(l) = src {
        // The folder's resolved view wins; only its default falls back to the profile.
        // A compare shows in Details (R5): its column is what a screen reader reads.
        if crate::compare_view::showing(app) {
            views::show_view(app, views::View::Details);
        } else if !is_home(l) {
            views::show_view(
                app,
                l.presentation
                    .view()
                    .unwrap_or_else(|| views::View::parse(&(*app).profile.view)),
            );
        }
        // By type, nothing read from disk: the first item may be a slow file.
        if !(*app).views.small_set && !l.items.is_empty() {
            let (himl, _) = source::sys_icon("x", false);
            if himl != 0 {
                views::set_small_source(app, HIMAGELIST(himl as isize));
            }
        }
    }
    if left_columns
        || restore_native
        || crate::column_browser::enabled(app)
        || !matches!(mode, Show::Restore { columns: false, .. })
    {
        set_columns(app, &src.columns());
        apply_layout(app);
    }

    views::reconcile_images(app);
    views::refresh_row_density(app);
    let count = src.len();
    views::reset(app, count);
    // The list asks for item text synchronously from here on, so the source must be in place first.
    SendMessageW(
        list,
        LVM_SETITEMCOUNT,
        Some(WPARAM(count)),
        Some(LPARAM(LVSICF_NOSCROLL as isize)),
    );
    list::set_groups(app, !crate::column_browser::enabled(app));
    // After the groups are back: dropping a watch with changes pending answers other programs' sent messages (#128).
    match src {
        // Afresh on every show, the old one dropped first: one kept through steady churn gets 3 s SHCNE_UPDATEDIR batches.
        Source::Shell(l) => {
            tab.watch = None;
            tab.watch = ChangeWatch::register(hwnd, &l.folder, WM_SHELL_CHANGE);
            if let Some(w) = &mut tab.watch {
                w.watch_gone(hwnd, crate::WM_SHELL_GONE);
            }
        }
        _ => tab.watch = None,
    }
    list::set_item_state(
        list,
        usize::MAX,
        LIST_VIEW_ITEM_STATE_FLAGS(0),
        LIST_VIEW_ITEM_STATE_FLAGS(LVIS_SELECTED.0 | LVIS_FOCUSED.0),
    );
    if !lent && !matches!(mode, Show::Restore { columns: false, .. }) && (*app).panes.tree.is_some()
    {
        SetTimer(Some(hwnd), crate::TIMER_TREE_SYNC, 1, None);
    }
    let select = |names: &[String]| -> Option<usize> {
        let hits = match src {
            Source::Shell(l) => selection_matches(names, l.items.iter().map(|i| i.parsing_name())),
            Source::Search(s) => {
                selection_matches(names, s.rows.iter().map(|r| r.item.parsing_name()))
            }
            _ => return None,
        };
        for &i in &hits {
            list::set_item_state(list, i, LVIS_SELECTED, LVIS_SELECTED);
        }
        hits.first().copied()
    };
    match mode {
        Show::Fresh(names) => {
            let i = select(&names).unwrap_or(0);
            if count > 0 && i == 0 {
                // The first item from its top: ENSUREVISIBLE shows the bottom of an item taller than the view (This PC's
                // drive tile at a large text size in a small window), and leaves a first group's header above it.
                SendMessageW(list, WM_VSCROLL, Some(WPARAM(SB_TOP.0 as usize)), None);
                list::set_item_state(list, i, LVIS_FOCUSED, LVIS_FOCUSED);
            } else if count > 0 {
                SendMessageW(list, LVM_ENSUREVISIBLE, Some(WPARAM(i)), Some(LPARAM(0)));
                list::set_item_state(list, i, LVIS_FOCUSED, LVIS_FOCUSED);
            }
        }
        Show::Restore { top, selected, .. } => {
            if let Some(i) = select(&selected) {
                list::set_item_state(list, i, LVIS_FOCUSED, LVIS_FOCUSED);
            }
            let per_page = SendMessageW(list, LVM_GETCOUNTPERPAGE, None, None).0 as i32;
            let last = (top + per_page - 1).min(count as i32 - 1);
            if top <= 0 {
                // In group view ENSUREVISIBLE(0) leaves the first group's header above the view.
                SendMessageW(list, WM_VSCROLL, Some(WPARAM(SB_TOP.0 as usize)), None);
            } else if last >= 0 {
                SendMessageW(
                    list,
                    LVM_ENSUREVISIBLE,
                    Some(WPARAM(last as usize)),
                    Some(LPARAM(0)),
                );
                SendMessageW(
                    list,
                    LVM_ENSUREVISIBLE,
                    Some(WPARAM(top.max(0) as usize)),
                    Some(LPARAM(0)),
                );
            }
        }
    }
    // All uses of the old source/item references are finished before
    // measuring Shell cells, whose providers can pump messages.
    if crate::column_browser::enabled(app) {
        crate::column_browser::fit_name_column(list);
    } else {
        crate::column_layout::apply(app, list, (*app).active, false, None);
    }
    if lent {
        return;
    }
    // The tree builds on this thread and can take a while (Quick Access, slow drives): only after the first
    // listing is on screen (WM_TIMER comes after paint).
    if (*app).session.show_tree && (*app).panes.tree.is_none() {
        SetTimer(Some(hwnd), TIMER_TREE, 1, None);
    }
    show_chrome(app);
}

/// The window's chrome for the active tab: address bar, title, search box, breadcrumb, sidebar, preview, the Home page
/// or Disk usage in the list's place, toolbar and status bar. After a show, and when the focus moves to the other pane.
pub(crate) unsafe fn show_chrome(app: *mut App) {
    let hwnd = (*app).hwnd;
    let tab = cur(app);
    let Some(src) = &tab.source else {
        let _ = EnableWindow((*app).search, true);
        panes::schedule_preview(app);
        set_address(app, &crate::connect::redact(&tab.name));
        set_text(hwnd, fm_core::PRODUCT_NAME);
        ui::set_crumbs(app);
        sync_home(app);
        crate::usage::sync(app);
        views::reconcile_images(app);
        update_chrome(app);
        crate::column_browser::schedule(app);
        return;
    };
    // The shell's FTP folder keeps user:password in its names; nothing on screen shows the password.
    set_address(app, &crate::connect::redact(&src.editing_name()));
    let parsing = if let Source::Shell(l) = src {
        l.folder.parsing_name.as_str()
    } else {
        ""
    };
    set_text(
        hwnd,
        &window_title(
            (*app).profile.full_path_title,
            &crate::connect::redact(&src.title()),
            parsing,
        ),
    );
    // Rewriting text the user is typing would move the caret to the start and drop trailing spaces.
    let needle = if let Source::Search(s) = src {
        s.needle.as_str()
    } else {
        ""
    };
    if window_text((*app).search).trim() != needle {
        set_text((*app).search, needle);
    }
    ui::set_crumbs(app);
    let color = if let Source::Search(s) = src {
        s.color
    } else {
        None
    };
    sidebar::select_current((*app).sidebar, &tab.name, color);
    let _ = EnableWindow((*app).search, color.is_none());
    panes::schedule_preview(app);
    sync_home(app);
    crate::usage::sync(app);
    views::reconcile_images(app);
    update_chrome(app);
    crate::column_browser::schedule(app);
}

/// Indices of the items whose parsing name is one of `names`, stopping at the last match. Exact matches come
/// first (a case-sensitive folder can hold `a.txt` and `A.txt`); a name with none falls back to an ASCII
/// case-insensitive match on an item not already hit, so a rename that only changed case still reselects.
pub(crate) fn selection_matches(
    names: &[String],
    mut parsing: impl Iterator<Item = String>,
) -> Vec<usize> {
    let mut wanted: std::collections::HashSet<&str> = names.iter().map(String::as_str).collect();
    let mut seen = Vec::new(); // kept for the fallback pass: parsing a name is a shell call
    let mut hits = Vec::new();
    while !wanted.is_empty() {
        let Some(p) = parsing.next() else { break };
        if wanted.remove(p.as_str()) {
            hits.push(seen.len());
        }
        seen.push(p);
    }
    if !wanted.is_empty() {
        // The walk ran out of items, so `seen` is all of them.
        let mut loose: std::collections::HashSet<String> =
            wanted.iter().map(|n| n.to_ascii_lowercase()).collect();
        let exact: std::collections::HashSet<usize> = hits.iter().copied().collect();
        for (i, p) in seen.iter().enumerate() {
            if loose.is_empty() {
                break;
            }
            if !exact.contains(&i) && loose.remove(&p.to_ascii_lowercase()) {
                hits.push(i);
            }
        }
        hits.sort_unstable();
    }
    hits
}

// ---- the Home page ----------------------------------------------------------------------------------

/// Shows the Home page in the list's place when the active tab is Home or Quick Access (and not showing the
/// skeleton), with the list's selection; otherwise the list. The hidden list keeps the items and mirrors the
/// page's selection, so every command, the status bar and the preview work on the page as on the list.
pub(crate) unsafe fn sync_home(app: *mut App) {
    let shown = match source(app) {
        Some(Source::Shell(l)) if !(*app).view.skeleton => l.home.as_ref().map(|c| (l, c)),
        _ => None,
    };
    let Some((l, content)) = shown else {
        return show_home(app, false);
    };
    let index: std::collections::HashMap<String, usize> = l
        .items
        .iter()
        .enumerate()
        .map(|(i, it)| (it.parsing_name().to_lowercase(), i))
        .collect();
    let mut content = content.clone();
    for e in content.tiles.iter_mut().chain(content.rows.iter_mut()) {
        if home::history_index(e.index) {
            continue; // Filebox shortcuts never become native listing rows.
        }
        e.index = index.get(&e.key.to_lowercase()).copied().unwrap_or(usize::MAX);
    }
    let (h, list) = ((*app).home, (*app).list);
    home::set_filter(h, cur(app).home_filter);
    home::set_content(h, content);
    let focus = SendMessageW(
        list,
        LVM_GETNEXTITEM,
        Some(WPARAM(usize::MAX)),
        Some(LPARAM(LVNI_FOCUSED as isize)),
    )
    .0;
    home::set_selection(
        h,
        &list::selected_indices(list),
        usize::try_from(focus).ok(),
    );
    show_home(app, true);
}

/// Swaps the Home page and the list (the embedded browser, when it shows, keeps the list hidden); the keyboard
/// focus follows.
unsafe fn show_home(app: *mut App, on: bool) {
    let (h, list) = ((*app).home, (*app).list);
    if IsWindowVisible(h).as_bool() == on {
        return;
    }
    let focus = GetFocus();
    let _ = ShowWindow(h, if on { SW_SHOW } else { SW_HIDE });
    ui::sync_view_buttons(app);
    if (*app).browser.is_none() {
        let _ = ShowWindow(list, if on { SW_HIDE } else { SW_SHOW });
    }
    if focus == h || focus == list {
        let _ = SetFocus(Some(ui::view_hwnd(app)));
    }
}

/// WM_NOTIFY from the Home page.
pub(crate) unsafe fn on_home_notify(app: *mut App, nm: &home::NmHome) {
    let list = (*app).list;
    match nm.hdr.code {
        home::HN_SELCHANGE => {
            let (sel, focus) = home::selection((*app).home);
            let none = LIST_VIEW_ITEM_STATE_FLAGS(0);
            list::set_item_state(
                list,
                usize::MAX,
                none,
                LIST_VIEW_ITEM_STATE_FLAGS(LVIS_SELECTED.0 | LVIS_FOCUSED.0),
            );
            for i in sel {
                list::set_item_state(list, i, LVIS_SELECTED, LVIS_SELECTED);
            }
            if let Some(f) = focus {
                list::set_item_state(list, f, LVIS_FOCUSED, LVIS_FOCUSED);
            }
        }
        home::HN_ACTIVATE if home::history_index(nm.index) => {
            open_history_shortcut(app, nm.index, GetKeyState(VK_CONTROL.0 as i32) < 0)
        }
        home::HN_ACTIVATE => activate_or_tab(app, nm.index, GetKeyState(VK_CONTROL.0 as i32) < 0),
        home::HN_CONTEXT | home::HN_CONTEXT_KEY if home::history_index(nm.index) => {
            let pt = if nm.hdr.code == home::HN_CONTEXT_KEY {
                home::menu_point((*app).home)
            } else {
                let mut pt = POINT::default();
                let _ = GetCursorPos(&mut pt);
                pt
            };
            history_popup(app, nm.index, pt);
        }
        home::HN_CONTEXT => list::show_menu(app, nm.index != usize::MAX, None),
        home::HN_CONTEXT_KEY => list::show_menu(
            app,
            nm.index != usize::MAX,
            Some(home::menu_point((*app).home)),
        ),
        home::HN_KEYDOWN => {
            let shortcuts = home::selected_history((*app).home);
            if shortcuts.is_empty() {
                list::on_key(app, VIRTUAL_KEY(nm.index as u16));
            } else if nm.index == VK_DELETE.0 as usize {
                hide_history_shortcuts(app, shortcuts);
            }
        }
        home::HN_RENAME => {
            if let Some((name, proof)) = home::take_rename((*app).home) {
                list::rename_item(app, nm.index, &name, false, &proof);
            }
        }
        home::HN_DRAG => list::begin_drag(app),
        home::HN_FILTER => cur(app).home_filter = home::filter((*app).home),
        _ => {}
    }
}

/// History entries are launch-only shortcuts; ordinary Home rows keep
/// the full Windows context menu. Remove from Home never deletes a file.
pub(crate) unsafe fn open_history_shortcut(app: *mut App, index: usize, background: bool) {
    let Some((path, folder)) = home::history_pick((*app).home, index) else {
        return;
    };
    if folder {
        if background {
            new_tab(app, Target::Name(path), false, None);
        } else {
            go(app, Target::Name(path), History::Push);
        }
    } else if !background {
        let hwnd = (*app).hwnd;
        if source::open_history_file(hwnd, &path)
            && crate::visits::record(crate::visits::Kind::File, &path)
        {
            SetTimer(Some(hwnd), TIMER_SESSION, 2000, None);
        }
    }
}

pub(crate) unsafe fn hide_history_shortcuts(app: *mut App, paths: Vec<String>) {
    if paths.is_empty() {
        return;
    }
    home::set_hidden(&paths, true);
    (*app).undo.record(fm_core::undo::Op::Home {
        keys: paths,
        hid: true,
    });
    SetTimer(Some((*app).hwnd), TIMER_REFRESH, 150, None);
}

unsafe fn history_popup(app: *mut App, index: usize, pt: POINT) {
    let page = (*app).home;
    let hwnd = (*app).hwnd;
    let Some(pick) = home::history_pick(page, index) else {
        return;
    };
    let active = cur(app).latest.clone();
    let generation = active.load(Ordering::Relaxed);
    let entries = [
        ui::Entry::new(1, tr("tb.action_open"), 0),
        ui::Entry::new(2, tr("side.remove_frequent"), 0),
    ];
    let action = ui::pick_entries(app, &entries, pt.x, pt.y);
    if !IsWindow(Some(hwnd)).as_bool()
        || !Arc::ptr_eq(&cur(app).latest, &active)
        || active.load(Ordering::Relaxed) != generation
        || home::history_pick(page, index).as_ref() != Some(&pick)
    {
        return;
    }
    match action {
        Some(1) => open_history_shortcut(app, index, false),
        Some(2) => hide_history_shortcuts(app, vec![pick.0]),
        _ => {}
    }
}

/// Toolbar enabled states and the status bar, after anything that changes the active tab.
pub(crate) unsafe fn update_chrome(app: *mut App) {
    let tab = cur(app);
    let nav = (*app).nav;
    toolbar::set_enabled(nav, CMD_BACK, !tab.back.is_empty());
    toolbar::set_enabled(nav, CMD_FORWARD, !tab.forward.is_empty());
    toolbar::set_enabled(
        nav,
        CMD_UP,
        tab.source.as_ref().is_some_and(|s| s.parent().is_some()),
    );
    // While a load the tab can give up runs, Stop (Esc) stands where Refresh is.
    let stop = stoppable(tab);
    toolbar::set_visible(nav, CMD_REFRESH, !stop);
    toolbar::set_visible(nav, CMD_STOP, stop);
    ui::update_status(app);
}

/// Keys; the draw sites translate.
pub(crate) const DATE_GROUPS: [&str; 9] = [
    "group.date.future",
    "group.date.today",
    "group.date.yesterday",
    "group.date.earlier_week",
    "group.date.last_week",
    "group.date.earlier_month",
    "group.date.last_month",
    "group.date.earlier_year",
    "group.date.long_ago",
];

/// Days since 1601-01-01 to (year, month, day): Howard Hinnant's civil_from_days, moved to that epoch.
fn civil(day: i64) -> (i64, i64, i64) {
    let z = day - 134_774 + 719_468;
    let (era, doe) = (z.div_euclid(146_097), z.rem_euclid(146_097));
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (
        yoe + era * 400 + (m <= 2) as i64,
        m,
        doy - (153 * mp + 2) / 5 + 1,
    )
}

/// The DATE_GROUPS index Explorer puts `day` in, seen from `today` (both days since 1601-01-01, which was a Monday);
/// the first rule that matches wins. `week_start` is the first day of the week, 0 = Monday.
fn date_group(day: i64, today: i64, week_start: i64) -> usize {
    let week = today - (today - week_start).rem_euclid(7);
    let ((y, m, _), (ty, tm, _)) = (civil(day), civil(today));
    let months = y * 12 + m - (ty * 12 + tm);
    match day {
        d if d > today => 0,
        d if d == today => 1,
        d if d == today - 1 => 2,
        d if d >= week => 3,
        d if d >= week - 7 => 4,
        _ if months == 0 => 5,
        _ if months == -1 => 6,
        _ if y == ty => 7,
        _ => 8,
    }
}

/// The local day of a UTC time, by the time zone's rules at that date (as Explorer shows it).
fn local_day(ft: FILETIME) -> Option<i64> {
    let (mut utc, mut local, mut out) = (
        SYSTEMTIME::default(),
        SYSTEMTIME::default(),
        FILETIME::default(),
    );
    unsafe {
        FileTimeToSystemTime(&ft, &mut utc).ok()?;
        SystemTimeToTzSpecificLocalTime(None, &utc, &mut local).ok()?;
        SystemTimeToFileTime(&local, &mut out).ok()?;
    }
    Some(((out.dwHighDateTime as i64) << 32 | out.dwLowDateTime as i64) / 864_000_000_000)
}

/// The user's first day of the week, 0 = Monday.
fn week_start() -> i64 {
    let mut n = [0u16; 2];
    unsafe {
        GetLocaleInfoEx(
            PCWSTR::null(),
            LOCALE_IFIRSTDAYOFWEEK | LOCALE_RETURN_NUMBER,
            Some(&mut n),
        )
    };
    n[0] as i64 % 7
}

pub(crate) const SIZE_GROUPS: [&str; 8] = [
    "group.size.gigantic",
    "group.size.huge",
    "group.size.large",
    "group.size.medium",
    "group.size.small",
    "group.size.tiny",
    "group.size.empty",
    "group.unspecified",
];

/// The SIZE_GROUPS index Explorer puts an item in (0 is the largest, as 0 is the newest date).
fn size_group(folder: bool, bytes: Option<u64>) -> usize {
    match bytes {
        _ if folder => 7,
        None => 7,
        Some(0) => 6,
        Some(b) if b < 16 << 10 => 5,
        Some(b) if b < 1 << 20 => 4,
        Some(b) if b < 128 << 20 => 3,
        Some(b) if b < 1 << 30 => 2,
        Some(b) if b <= 4 << 30 => 1,
        Some(_) => 0,
    }
}

/// A name's group: its first letter, "0 - 9" for a digit, else "Other".
fn name_group(name: &str) -> String {
    match name.chars().next() {
        Some(c) if c.is_ascii_digit() => "0 - 9".to_string(),
        Some(c) if c.is_alphabetic() => c.to_uppercase().collect(),
        _ => tr("group.other").to_string(),
    }
}

/// Ranks for text group labels: (rank per label, the distinct labels in rank order). An empty label is "Unspecified";
/// that and "Other" go last.
fn text_ranks(labels: Vec<String>) -> (Vec<usize>, Vec<String>) {
    let (unspecified, other) = (tr("group.unspecified"), tr("group.other"));
    let labels: Vec<String> = labels
        .into_iter()
        .map(|l| {
            if l.is_empty() {
                unspecified.to_string()
            } else {
                l
            }
        })
        .collect();
    let mut table = labels.clone();
    table.sort_by_cached_key(|l| (l == unspecified || l == other, l.to_lowercase()));
    table.dedup();
    (
        labels.iter().map(|l| table.iter().position(|t| t == l).unwrap_or(0)).collect(),
        table,
    )
}

/// Whether the lowest group rank comes first: always, unless the rows are sorted by the group column in the order that
/// is not its natural one.
fn groups_lowest_first(same_col: bool, sort_desc: bool, desc_first: bool) -> bool {
    !same_col || sort_desc == desc_first
}

/// (rank per item, labels by rank) for grouping `items` by column `c`; None when the column has no usable key.
unsafe fn group_ranks<'a>(
    folder: &ShellFolder,
    c: &Column,
    items: impl Iterator<Item = &'a ShellItem>,
) -> Option<(Vec<usize>, Vec<String>)> {
    // This PC by item type is Explorer's three groups, decided from the drive and not from the type's text.
    if places::is_drive_grouping(folder, c.index) {
        let ranks = items.map(|it| places::group_of(it) as usize).collect();
        return Some((
            ranks,
            places::PC_GROUP_LABELS.iter().map(|s| tr(s).to_string()).collect(),
        ));
    }
    if c.kind == SHCOLSTATE_TYPE_DATE {
        let key = folder.column_key(c.index)?;
        let (today, week) = (
            local_day(GetSystemTimeAsFileTime()).unwrap_or_default(),
            week_start(),
        );
        // An item without that date goes with the oldest.
        let ranks = items
            .map(|it| {
                it.property_time(&key)
                    .and_then(local_day)
                    .map_or(8, |d| date_group(d, today, week))
            })
            .collect();
        return Some((
            ranks,
            DATE_GROUPS.iter().map(|s| tr(s).to_string()).collect(),
        ));
    }
    if panes::size_and_type_columns(&folder.folder).0 == Some(c.index) {
        let ranks = items.map(|it| size_group(it.is_folder(), it.size())).collect();
        return Some((
            ranks,
            SIZE_GROUPS.iter().map(|s| tr(s).to_string()).collect(),
        ));
    }
    // shortcut: text groups read every row's cell on the UI thread; move to the worker if a big folder stalls
    let other = places::is_category_grouping(folder, c.index);
    Some(text_ranks(
        items
            .map(|it| {
                if c.index == 0 {
                    name_group(&it.display_name())
                } else {
                    it.detail(c.index)
                }
            })
            .map(|l| {
                if other && l.is_empty() {
                    tr("group.other").to_string()
                } else {
                    l
                }
            })
            .collect(),
    ))
}

/// Stable-sorts the sorted `items` by group `rank`, the lowest rank first when `desc` (newest first), so a
/// folders-first order cannot split a group. Returns the groups as (rank, first row).
fn group_rows<T>(
    items: &mut Vec<T>,
    rank: impl Fn(&T) -> usize,
    desc: bool,
) -> Vec<(usize, usize)> {
    let mut ranked: Vec<(usize, T)> = items.drain(..).map(|t| (rank(&t), t)).collect();
    ranked.sort_by_key(|&(r, _)| if desc { r } else { usize::MAX - r });
    let mut groups: Vec<(usize, usize)> = Vec::new();
    for (i, (r, t)) in ranked.into_iter().enumerate() {
        if groups.last().is_none_or(|g| g.0 != r) {
            groups.push((r, i));
        }
        items.push(t);
    }
    groups
}

const COLOR: u32 = crate::own_cols::BASE + crate::own_cols::Own::Color as u32;

fn uses_color_filter(l: &Listing) -> bool {
    l.filters.iter().any(|f| f.0 == COLOR)
}

fn uses_colors(l: &Listing) -> bool {
    l.sort_col == COLOR || uses_color_filter(l)
}

pub(crate) fn colors_stale(l: &Listing, revision: u64) -> bool {
    uses_colors(l) && l.color_revision != Some(revision)
}

/// Snapshot only the direct children which have labels, and only for a
/// sort/filter operation. The tag store remains the single data authority.
pub(crate) unsafe fn color_snapshot(
    app: *mut App,
    l: &Listing,
) -> Option<crate::tags::DirectoryColors> {
    uses_colors(l).then(|| (*app).tags.directory_colors(&l.folder.parsing_name))
}

unsafe fn refresh_color_model(app: *mut App) {
    let Some(l) = listing(app).filter(|l| colors_stale(l, (*app).tags.color_revision())) else {
        return;
    };
    if cur(app).loading.is_some() {
        return;
    }
    let colors = color_snapshot(app, l);
    if let Some(Source::Shell(l)) = &mut cur(app).source {
        apply_filters(l, colors.as_ref());
    }
}

/// Stable semantic rank, independent of language. Untagged values come
/// last in ascending order. Within a label retain name order.
fn color_rank(label: Option<fm_core::tags::ColorLabel>) -> usize {
    use fm_core::tags::ColorLabel;
    label
        .and_then(|c| ColorLabel::ALL.iter().position(|&v| v == c))
        .unwrap_or(ColorLabel::ALL.len())
}

fn color_ranks<'a>(
    colors: Option<&crate::tags::DirectoryColors>,
    items: impl Iterator<Item = &'a ShellItem>,
) -> (Vec<usize>, Vec<String>) {
    use fm_core::tags::ColorLabel;
    let colors = colors.filter(|c| !c.colors.is_empty());
    let ranks = items
        .map(|it| color_rank(colors.and_then(|c| c.color(&it.parsing_name()))))
        .collect();
    let labels = ColorLabel::ALL
        .into_iter()
        .map(Some)
        .chain([None])
        .map(|c| crate::tags::color_name(c).to_string())
        .collect();
    (ranks, labels)
}

pub(crate) unsafe fn sort_listing(l: &mut Listing, colors: Option<&crate::tags::DirectoryColors>) {
    let known = known_icons(l);
    let folder = &l.folder;
    let col = l.sort_col;
    let shell_col = if crate::own_cols::is_own(col) { 0 } else { col };
    fm_core::folder::stable_sort_by(&mut l.items, |a, b| folder.compare(shell_col, a, b));
    if col == COLOR {
        // Sorting by a Filebox-owned key never calls Shell CompareIDs for
        // that key. Each row's label is looked up at most once per operation.
        let (ranks, _) = color_ranks(colors, l.items.iter());
        let mut paired: Vec<_> = ranks.into_iter().zip(l.items.drain(..)).collect();
        paired.sort_by_key(|(r, _)| if l.sort_desc { usize::MAX - r } else { *r });
        l.items.extend(paired.into_iter().map(|(_, it)| it));
        if !uses_color_filter(l) {
            l.color_revision = colors.map(|c| c.revision);
        }
    } else if l.sort_desc {
        l.items.reverse();
    }
    let gc = l
        .group
        .and_then(|g| l.columns.iter().find(|c| c.index == g))
        .filter(|c| !crate::own_cols::is_own(c.index));
    l.groups = match gc.and_then(|c| group_ranks(folder, c, l.items.iter()).map(|r| (c, r))) {
        Some((c, (ranks, table))) => {
            let first = groups_lowest_first(c.index == col, l.sort_desc, c.descending_first());
            let mut paired: Vec<(usize, ShellItem)> =
                ranks.into_iter().zip(l.items.drain(..)).collect();
            let groups = group_rows(&mut paired, |p| p.0, first);
            l.items.extend(paired.into_iter().map(|p| p.1));
            groups.iter().map(|&(r, f)| (table[r].clone(), f)).collect()
        }
        None => Vec::new(),
    };
    l.icons = icons_of(&l.items, &known);
    l.cells.fill(Default::default());
}

/// The icons the listing's items have, by PIDL address: rows move, their PIDLs do not, so each keeps its icon (no
/// placeholder shown again while the worker looks it up once more).
fn known_icons(l: &Listing) -> std::collections::HashMap<usize, i32> {
    let known = l.items.iter().zip(&l.icons).filter(|p| *p.1 != ICON_UNKNOWN);
    known.map(|(it, &i)| (it.pidl.as_ptr() as usize, i)).collect()
}

/// The icons of `items` as `known_icons` kept them, ICON_UNKNOWN for the rest.
fn icons_of(items: &[ShellItem], known: &std::collections::HashMap<usize, i32>) -> Vec<i32> {
    items
        .iter()
        .map(|it| known.get(&(it.pidl.as_ptr() as usize)).copied().unwrap_or(ICON_UNKNOWN))
        .collect()
}

/// What a group's header says: its label and how many rows it holds (`first` is its first row, `next` the first row
/// of the group after it, or the row count).
pub(crate) fn group_header(label: &str, first: usize, next: usize) -> String {
    format!("{label} ({})", next - first)
}

impl Listing {
    pub(crate) fn resolve_presentation(&mut self, saved: &[(String, session::FolderView)]) {
        let explicit = saved
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(&self.folder.parsing_name))
            .map(|(_, f)| f);
        self.presentation = self.presentation_for(saved, explicit);
    }

    pub(crate) fn presentation_for(
        &self,
        saved: &[(String, session::FolderView)],
        explicit: Option<&session::FolderView>,
    ) -> crate::presentation::resolve::Resolved {
        let shared = self.kind.and_then(|kind| {
            saved.iter().find(|(k, _)| k.eq_ignore_ascii_case(kind.key())).map(|(_, f)| f)
        });
        crate::presentation::resolve::Resolved::resolve(
            explicit,
            shared,
            self.composition().and_then(crate::auto_view::classify),
            self.built_in_view,
        )
    }

    /// The header's visible counts, O(1), with no calls into the Shell.
    pub(crate) fn title_counts(&self) -> Option<(u64, u64)> {
        self.stats.as_ref()?.shown.counts()
    }

    /// Row kind for presentation decisions such as context menus: no live Shell provider call.
    pub(crate) fn cached_folder(&self, row: usize) -> Option<bool> {
        match self.stats.as_ref()?.kind(self.items.get(row)?) {
            ItemKind::Folder => Some(true),
            ItemKind::File(_) => Some(false),
            ItemKind::Unknown => None,
        }
    }

    /// Manual Auto uses exactly the same cached, displayed composition.
    pub(crate) fn composition(&self) -> Option<crate::auto_view::Composition> {
        self.stats.as_ref()?.shown.composition()
    }

    /// A label edit changes the current row immediately; its new name was
    /// already measured by the caller, before borrowing the listing.
    pub(crate) fn replace_item(&mut self, i: usize, target: ShellItem, renamed_name: &str) {
        if let Some(stats) = &mut self.stats {
            stats.replace_shown(&self.items[i], &target, renamed_name);
        }
        self.items[i] = target;
        self.content_gen = self.content_gen.wrapping_add(1);
    }

    /// The header text of group `id`.
    #[cfg(test)]
    pub(crate) fn header(&self, id: usize) -> Option<String> {
        let (label, first) = self.groups.get(id)?;
        Some(group_header(
            label,
            *first,
            self.groups.get(id + 1).map_or(self.items.len(), |g| g.1),
        ))
    }

    /// Whether `row` is in a group that is folded away.
    pub(crate) fn is_folded(&self, row: usize) -> bool {
        in_folded(&self.groups, &self.folded, row)
    }
}

/// Whether `row` is inside a group of `groups` (label, first row) whose label is in `folded`.
pub(crate) fn in_folded(
    groups: &[(String, usize)],
    folded: &std::collections::HashSet<String>,
    row: usize,
) -> bool {
    !folded.is_empty()
        && groups
            .get(groups.partition_point(|g| g.1 <= row).saturating_sub(1))
            .is_some_and(|g| folded.contains(&g.0))
}

// ---- header filters ----------------------------------------------------------------------------

/// The most values a filter offers.
const FILTER_VALUES: usize = 200;

/// Which of the `n` items pass every filter. `ranked[k]` is filter k's column as `group_ranks` makes it: each item's
/// rank and the labels by rank. A label no item has any more (its last item deleted) only stops matching: the filter
/// stays, even holding back every item, until the user clears it or the tab navigates.
fn resolve_filters(
    filters: &[(u32, Vec<String>)],
    ranked: &[(Vec<usize>, Vec<String>)],
    n: usize,
) -> Vec<bool> {
    let mut keep = vec![true; n];
    for ((_, allowed), (ranks, table)) in filters.iter().zip(ranked) {
        let passes: Vec<bool> = table.iter().map(|t| allowed.contains(t)).collect();
        for (k, &r) in keep.iter_mut().zip(ranks) {
            *k &= passes.get(r).copied().unwrap_or(false);
        }
    }
    keep
}

/// The labels some item has, each once, in rank order, at most `FILTER_VALUES`.
fn present_labels(ranks: &[usize], table: &[String]) -> Vec<String> {
    let mut seen = vec![false; table.len()];
    for &r in ranks {
        if let Some(s) = seen.get_mut(r) {
            *s = true;
        }
    }
    table
        .iter()
        .zip(seen)
        .filter(|p| p.1)
        .map(|p| p.0.clone())
        .take(FILTER_VALUES)
        .collect()
}

/// What the filters (`l.filters`) hold back: puts `held` back, splits the items by the filters, sorts and groups the
/// rest. A filter of a column the folder no longer has is dropped. The caller keeps the list in step (`list::refilter`).
pub(crate) unsafe fn apply_filters(l: &mut Listing, colors: Option<&crate::tags::DirectoryColors>) {
    // The shown set is re-split below, possibly to a same-count subset.
    l.content_gen = l.content_gen.wrapping_add(1);
    let known = known_icons(l);
    l.items.append(&mut l.held);
    let mut asked = Vec::new();
    let mut ranked = Vec::new();
    for (col, labels) in std::mem::take(&mut l.filters) {
        if let Some(r) = l.columns.iter().find(|c| c.index == col).and_then(|c| {
            if c.index == COLOR {
                Some(color_ranks(colors, l.items.iter()))
            } else if crate::own_cols::is_own(c.index) {
                None
            } else {
                group_ranks(&l.folder, c, l.items.iter())
            }
        }) {
            asked.push((col, labels));
            ranked.push(r);
        }
    }
    let mut keep = resolve_filters(&asked, &ranked, l.items.len()).into_iter();
    l.filters = asked;
    let hide = &l.hide;
    let (shown, held) = std::mem::take(&mut l.items).into_iter().partition(|it| {
        keep.next().unwrap_or(true)
            && (hide.is_empty() || !hide.contains(&it.file_name().to_lowercase()))
    });
    (l.items, l.held) = (shown, held);
    if let Some(stats) = &mut l.stats {
        stats.set_shown(&l.items);
    }
    l.icons = icons_of(&l.items, &known);
    l.cells = vec![std::cell::OnceCell::new(); l.items.len()];
    sort_listing(l, colors);
    l.color_revision = colors.map(|c| c.revision);
}

/// The values the filter of column `col` offers: its group labels over every item, held back or not.
pub(crate) unsafe fn filter_values(
    l: &Listing,
    col: u32,
    colors: Option<&crate::tags::DirectoryColors>,
) -> Vec<String> {
    let Some(c) = l.columns.iter().find(|c| c.index == col) else {
        return Vec::new();
    };
    let items = l.items.iter().chain(&l.held);
    let ranked = if col == COLOR {
        Some(color_ranks(colors, items))
    } else if crate::own_cols::is_own(col) {
        None
    } else {
        group_ranks(&l.folder, c, items)
    };
    ranked.map_or_else(Vec::new, |(ranks, table)| present_labels(&ranks, &table))
}

/// Whether header filters apply: a shell listing that is not Home (the Home page orders its own rows).
pub(crate) fn filterable(l: &Listing) -> bool {
    !is_home(l)
}

fn folder_record(
    l: &Listing,
    presentation: crate::presentation::resolve::Resolved,
    previous: Option<&session::FolderView>,
) -> session::FolderView {
    // Compare's extra column, its sort/group and native Details adapter are transient.
    let compare = crate::own_cols::Own::Compare.index();
    let sort = if l.sort_col == compare {
        previous.map(|f| f.sort).filter(|s| s.0 != compare).unwrap_or((0, false))
    } else {
        (l.sort_col, l.sort_desc)
    };
    let group = if l.group == Some(compare) {
        previous.and_then(|f| f.group).filter(|&g| g != compare)
    } else {
        l.group
    };
    session::FolderView {
        view: presentation.saved_view(),
        sort,
        group,
        cols: l.layout.iter().copied().filter(|c| c.0 != compare).collect(),
        density: presentation.saved_density(),
    }
}

/// Remembers the active folder's sort/group/columns without promoting
/// inherited/automatic view or density to explicit folder values.
pub(crate) unsafe fn remember_folder(app: *mut App) {
    let (key, record) = {
        let a = &*app;
        let Some(tab) = a.tabs.get(a.active) else {
            return;
        };
        let Some(Source::Shell(l)) = &tab.source else {
            return;
        };
        if is_home(l) || tab.loading.is_some() || tab.column_browser {
            return;
        }
        let previous = a
            .session
            .folders
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(&l.folder.parsing_name))
            .map(|(_, f)| f);
        (
            l.folder.parsing_name.clone(),
            folder_record(l, l.presentation, previous),
        )
    };
    (*app).session.remember(&key, record);
    session_changed(app);
}

/// An explicit presentation command first commits the existing folder
/// store, then changes the live listing. No modal/native UI calls within
/// the transaction. Failure leaves the prior logical choice in force.
pub(crate) unsafe fn commit_presentation(
    app: *mut App,
    presentation: crate::presentation::resolve::Resolved,
) -> bool {
    let (key, record) = {
        let Some(l) = listing(app) else { return false };
        // Finder stores path widths separately; folder_record reads only
        // the logical listing, not the temporary native Details adapter.
        if is_home(l) {
            return false;
        }
        let previous = (*app)
            .session
            .folders
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(&l.folder.parsing_name))
            .map(|(_, f)| f);
        (
            l.folder.parsing_name.clone(),
            folder_record(l, presentation, previous),
        )
    };
    let mut candidate = (*app).session.clone();
    candidate.remember(&key, record);
    if !session::save_folders(&mut candidate)
        || candidate.touched.iter().any(|k| k.eq_ignore_ascii_case(&key))
    {
        message((*app).hwnd, tr("fo.folders_save_failed"));
        return false;
    }
    (*app).session.adopt_folders(candidate);
    if let Some(Source::Shell(l)) = &mut cur(app).source {
        l.presentation = presentation;
    }
    true
}

/// A header change not yet read (TIMER_COLUMNS pending) is read now, while the list still shows the folder it was
/// made in: before that folder's tab is left, closed or navigated.
pub(crate) unsafe fn flush_columns(app: *mut App) {
    if KillTimer(Some((*app).hwnd), crate::TIMER_COLUMNS).is_ok() {
        remember_layout(app);
    }
}

// Header order is independent from a column's automatic/manual width mode.
const WIDTH_EDIT: PCWSTR = w!("Filebox.WidthEdit");

fn merge_width_modes(
    measured: Vec<(u32, i32)>,
    saved: &[(u32, i32)],
    edited: Option<u32>,
) -> Vec<(u32, i32)> {
    measured
        .into_iter()
        .map(|(id, width)| {
            (
                id,
                if edited == Some(id) {
                    width.max(1)
                } else {
                    saved.iter().find(|(col, _)| *col == id).map_or(0, |(_, w)| *w)
                },
            )
        })
        .collect()
}

pub(crate) unsafe fn mark_column_width(app: *mut App, pos: usize) {
    if crate::column_browser::enabled(app) {
        return;
    }
    let Some(id) = listing(app).and_then(|l| l.columns.get(pos)).map(|c| c.index) else {
        return;
    };
    let _ = SetPropW(
        (*app).list,
        WIDTH_EDIT,
        Some(windows::Win32::Foundation::HANDLE(
            (id as usize + 1) as *mut c_void,
        )),
    );
}

pub(crate) unsafe fn clear_column_width_mark(list: HWND) {
    let _ = RemovePropW(list, WIDTH_EDIT);
}

/// Only the explicitly resized column becomes manual. Reordering headers
/// preserves every column's prior automatic/manual mode.
pub(crate) unsafe fn remember_layout(app: *mut App) {
    let mark = GetPropW((*app).list, WIDTH_EDIT).0 as usize;
    clear_column_width_mark((*app).list);
    if crate::column_browser::enabled(app) {
        return;
    }
    let edited = mark.checked_sub(1).and_then(|n| u32::try_from(n).ok());
    let measured = header_layout(app);
    if measured.is_empty() {
        return;
    }
    if let Some(Source::Shell(l)) = &mut cur(app).source {
        l.layout = merge_width_modes(measured, &l.layout, edited);
    }
    remember_folder(app);
}

/// Fit All enables automatic sizing while preserving the chosen columns and display order.
fn auto_layout(mut layout: Vec<(u32, i32)>) -> Vec<(u32, i32)> {
    for (_, width) in &mut layout {
        *width = 0;
    }
    layout
}

pub(crate) unsafe fn remember_auto_columns(app: *mut App) {
    clear_column_width_mark((*app).list);
    if crate::column_browser::enabled(app) {
        return;
    }
    let layout = auto_layout(header_layout(app));
    if !layout.is_empty() {
        if let Some(Source::Shell(l)) = &mut cur(app).source {
            l.layout = layout;
        }
        remember_folder(app);
    }
}

/// `layout` with column `index` shown or hidden: removed when there, else appended at its default width. Name stays.
pub(crate) fn toggled(layout: &[(u32, i32)], index: u32) -> Vec<(u32, i32)> {
    let mut out: Vec<(u32, i32)> =
        layout.iter().copied().filter(|c| index == 0 || c.0 != index).collect();
    if index != 0 && out.len() == layout.len() {
        out.push((index, 0));
    }
    out
}

/// The shell columns to show: Name first (the list reads it as header position 0), then each layout column the
/// folder offers, once, in layout order.
pub(crate) fn chosen_columns(available: &[u32], layout: &[(u32, i32)]) -> Vec<u32> {
    let mut out = vec![0];
    for &(i, _) in layout {
        if available.contains(&i) && !out.contains(&i) {
            out.push(i);
        }
    }
    out
}

/// The layout's columns the header menu (`menu` indices) does not list: they come from the "More..." dialog.
pub(crate) fn extra_wanted(menu: &[u32], layout: &[(u32, i32)]) -> Vec<u32> {
    layout.iter().map(|c| c.0).filter(|i| !menu.contains(i)).collect()
}

/// Header positions in display order: the layout's columns that are shown, then any others as they are.
fn display_order(layout: &[(u32, i32)], shown: &[u32]) -> Vec<i32> {
    let mut out: Vec<i32> = Vec::new();
    for (i, _) in layout {
        if let Some(p) =
            shown.iter().position(|s| s == i).map(|p| p as i32).filter(|p| !out.contains(p))
        {
            out.push(p);
        }
    }
    let rest: Vec<i32> = (0..shown.len() as i32).filter(|p| !out.contains(p)).collect();
    out.extend(rest);
    out
}

/// The layout the header shows: its positions in display order and each position's width.
fn layout_of(order: &[i32], shown: &[u32], widths96: &[i32]) -> Vec<(u32, i32)> {
    order
        .iter()
        .filter_map(|&o| {
            Some((
                *shown.get(usize::try_from(o).ok()?)?,
                *widths96.get(o as usize)?,
            ))
        })
        .collect()
}

/// The active listing's layout as the header has it now; the listing's own outside Details (an icon view's header
/// is not there to ask).
pub(crate) unsafe fn header_layout(app: *mut App) -> Vec<(u32, i32)> {
    if crate::column_browser::enabled(app) {
        return Vec::new();
    }
    let Some(l) = listing(app) else {
        return Vec::new();
    };
    let list = (*app).list;
    let header = HWND(SendMessageW(list, LVM_GETHEADER, None, None).0 as *mut c_void);
    let n = l.columns.len();
    if (*app).views.view != views::View::Details
        || header.is_invalid()
        || SendMessageW(header, HDM_GETITEMCOUNT, None, None).0 as usize != n
    {
        return l.layout.clone();
    }
    let mut order = vec![0i32; n];
    SendMessageW(
        list,
        LVM_GETCOLUMNORDERARRAY,
        Some(WPARAM(n)),
        Some(LPARAM(order.as_mut_ptr() as isize)),
    );
    let dpi = GetDpiForWindow((*app).hwnd).max(96) as i32;
    let widths: Vec<i32> = (0..n)
        .map(|i| SendMessageW(list, LVM_GETCOLUMNWIDTH, Some(WPARAM(i)), None).0 as i32 * 96 / dpi)
        .collect();
    let shown: Vec<u32> = l.columns.iter().map(|c| c.index).collect();
    layout_of(&order, &shown, &widths)
}

/// The current display order with the stored manual/automatic modes. Toggling
/// a column must not freeze automatically calculated pixel widths.
pub(crate) unsafe fn selection_layout(app: *mut App) -> Vec<(u32, i32)> {
    let Some(l) = listing(app) else {
        return Vec::new();
    };
    let saved = l.layout.clone();
    header_layout(app)
        .into_iter()
        .map(|(id, _)| {
            (
                id,
                saved.iter().find(|(col, _)| *col == id).map_or(0, |(_, w)| *w),
            )
        })
        .collect()
}

/// Puts the listing's remembered widths and order on the header (after set_columns).
pub(crate) unsafe fn apply_layout(app: *mut App) {
    if crate::column_browser::enabled(app) {
        crate::column_browser::fit_name_column((*app).list);
        return;
    }
    let Some(l) = listing(app).filter(|l| !l.layout.is_empty()) else {
        return;
    };
    let (list, dpi) = ((*app).list, GetDpiForWindow((*app).hwnd).max(96) as i32);
    let shown: Vec<u32> = l.columns.iter().map(|c| c.index).collect();
    for &(index, w) in &l.layout {
        if let (true, Some(pos)) = (w > 0, shown.iter().position(|&s| s == index)) {
            SendMessageW(
                list,
                LVM_SETCOLUMNWIDTH,
                Some(WPARAM(pos)),
                Some(LPARAM((w.max(20) * dpi / 96) as isize)),
            );
        }
    }
    let order = display_order(&l.layout, &shown);
    SendMessageW(
        list,
        LVM_SETCOLUMNORDERARRAY,
        Some(WPARAM(order.len())),
        Some(LPARAM(order.as_ptr() as isize)),
    );
}

/// One solver for automatic layout in either pane; manual positive widths
/// stay fixed while automatic slots recalculate on window/scale changes.
pub(crate) unsafe fn resize_defaults(app: *mut App, list: HWND, tab: usize) {
    if list == (*app).list && tab == (*app).active && crate::column_browser::enabled(app) {
        crate::column_browser::fit_name_column(list);
        return;
    }
    crate::views::resize_grid(app, list);
    crate::column_layout::apply(app, list, tab, false, None);
}

pub(crate) unsafe fn set_columns(app: *mut App, columns: &[Column]) {
    let list = (*app).list;
    let column = crate::column_browser::enabled(app);
    let adapter_changed = (*app).views.column_adapter != column;
    (*app).views.column_adapter = column;
    if adapter_changed {
        crate::ui::sync_list_style_of(app, list);
    }
    let columns = if column {
        &columns[..columns.len().min(1)]
    } else {
        columns
    };
    let title = if column {
        source(app).map(|s| crate::connect::redact(&s.title()))
    } else {
        None
    };

    while SendMessageW(list, LVM_DELETECOLUMN, Some(WPARAM(0)), None).0 != 0 {}
    // Provisional insertion widths use the same constraints. The measured
    // solver replaces them as soon as the Details header is present.
    let dpi = GetDpiForWindow(list).max(96) as i32;
    for (i, c) in columns.iter().enumerate() {
        let mut title: Vec<u16> = title.as_deref().unwrap_or(&c.title).encode_utf16().collect();
        title.push(0);
        let role = if i == 0 {
            crate::layout::ColumnId::Name
        } else if c.index == COLOR {
            crate::layout::ColumnId::Color
        } else if c.right_align {
            crate::layout::ColumnId::Numeric
        } else {
            crate::layout::ColumnId::Other
        };
        let cx = crate::layout::scale_column(
            crate::layout::column_spec(role, theme::font_em(), 0, 0, 26),
            dpi,
        )
        .min;
        let col = LVCOLUMNW {
            mask: LVCF_TEXT | LVCF_WIDTH | LVCF_FMT | LVCF_SUBITEM,
            fmt: if c.right_align {
                LVCFMT_RIGHT
            } else {
                LVCFMT_LEFT
            },
            cx,
            pszText: PWSTR(title.as_mut_ptr()),
            iSubItem: i as i32,
            ..Default::default()
        };
        SendMessageW(
            list,
            LVM_INSERTCOLUMNW,
            Some(WPARAM(i)),
            Some(LPARAM(&col as *const _ as isize)),
        );
    }
    list::set_sort_arrow(app);
    if column {
        crate::column_browser::fit_name_column(list);
    }
}

/// Reloads the active tab; a search runs again. Nothing while a navigation is in flight: reloading the place being
/// left (a change in it, a tab switch) would cancel the navigation.
pub(crate) unsafe fn refresh(app: *mut App) {
    if cur(app).loading.is_some() {
        return;
    }
    // A reload would end a rename in progress (a new item's, right after its creation): wait for it, unless its item
    // is gone from the disk (deleted or renamed elsewhere): that edit ends unsaved (on_end_edit drops it too).
    if SendMessageW((*app).list, LVM_GETEDITCONTROL, None, None).0 != 0 {
        if (*app).renaming.as_ref().map(|r| r.path()).is_some_and(|p| {
            ui::is_fs_path(p)
                && std::fs::symlink_metadata(p)
                    .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
        }) {
            // Forgotten first: the cancel still ends the edit with its text, and that commit must find nothing to rename.
            (*app).renaming = None;
            SendMessageW((*app).list, LVM_CANCELEDITLABEL, None, None);
        } else {
            SetTimer(Some((*app).hwnd), TIMER_REFRESH, 500, None);
            return;
        }
    }
    let target = match source(app) {
        Some(Source::Search(s)) if s.dups.is_some() => {
            return crate::dups::start(app, (*app).active, false);
        }
        Some(Source::Usage(_)) => return crate::usage::start(app, false),
        Some(Source::Search(s)) => {
            if let Some(color) = s.color {
                return source::start_color(app, color, false);
            }
            let needle = s.needle.clone();
            source::start_search(app, (*app).active, &needle, false);
            return;
        }
        Some(s) => s.location(),
        None => return,
    };
    // This reload covers the changes notified so far, unless the other pane's folder still waits for its own.
    let other = crate::dual::other_tab(app).filter(|&t| t != (*app).active);
    let tabs = &(*app).tabs;
    if !other.and_then(|t| tabs.get(t)).is_some_and(|t| t.dirty) {
        let _ = KillTimer(Some((*app).hwnd), crate::TIMER_CHANGE);
        (*app).change_armed = false;
    }
    go(app, target, History::Refresh);
}

/// WM_SHELL_GONE: marks the tabs that show one of the removed or renamed `items`; whether the active tab is one.
pub(crate) unsafe fn mark_gone(app: *mut App, items: &[Pidl]) -> bool {
    for t in (*app).tabs.iter_mut() {
        t.dirty |= t.watch.as_ref().is_some_and(|w| items.iter().any(|p| w.is_on(p)));
    }
    let (mine, other) = (cur(app).dirty, crate::dual::other_tab(app));
    let tabs = &(*app).tabs;
    mine || other.and_then(|t| tabs.get(t)).is_some_and(|t| t.dirty)
}

/// WM_SHELL_CHANGE: marks the tabs whose folder the notified `items` are about as changed. Returns whether the
/// active tab is one. A notification that names no item, or no watched folder, concerns every tab.
#[allow(clippy::needless_borrow)] // the explicit borrow of a raw-pointer field silences rustc's dangerous_implicit_autorefs
pub(crate) unsafe fn mark_changed(app: *mut App, items: &[Pidl]) -> bool {
    let hit = |t: &Tab| t.watch.as_ref().is_some_and(|w| items.iter().any(|p| w.concerns(p)));
    let all = !(*app).tabs.iter().any(hit);
    // Watched tabs only: a search, archive or browser tab has nothing a shell change makes stale.
    let marks = |t: &Tab| t.watch.is_some() && (all || hit(t));
    for t in (*app).tabs.iter_mut() {
        t.dirty |= marks(t);
    }
    let other = crate::dual::other_tab(app);
    (&(*app).tabs).get((*app).active).is_some_and(marks)
        || other.and_then(|t| (&(*app).tabs).get(t)).is_some_and(marks)
}

pub(crate) unsafe fn go_back(app: *mut App) {
    // Back while a new place is still loading returns to the place it left, as in Explorer: the chrome already shows
    // the new place, but its history entry is only pushed when the load lands, so a plain jump would skip a step.
    let tab = cur(app);
    if back_cancels_load(
        tab.loading.as_ref().map(|l| l.history),
        tab.source.is_some(),
    ) {
        return cancel_load(app);
    }
    jump(app, true, 1);
}

/// Back cancels the load in flight when that load is a step forward into a new place (not a refresh, Back or
/// Forward, whose history is already moved) and there is a place on screen to stay on.
fn back_cancels_load(loading: Option<History>, has_source: bool) -> bool {
    loading == Some(History::Push) && has_source
}

/// Whether Esc and Stop can give up `tab`'s load: one runs and a place was shown before it (a new tab's first load
/// has none to go back to). The Stop button, the status line's "Esc to stop" and what a screen reader hears follow it.
pub(crate) fn stoppable(tab: &Tab) -> bool {
    tab.loading.is_some() && tab.source.is_some()
}

/// Esc or Stop: the active tab gives up the place it is loading and shows the one it was on, without a message.
/// False when there is no load it can give up (`stoppable`).
pub(crate) unsafe fn stop_loading(app: *mut App) -> bool {
    let stop = stoppable(cur(app));
    if stop {
        cancel_load(app);
    }
    stop
}

/// Drops the active tab's load in flight and shows the place it was leaving again, as a failed load does. A Back or
/// Forward given up puts its history entries back.
unsafe fn retire_load(app: *mut App, t: usize) {
    (*app).generation += 1;
    let tab = &mut (&mut (*app).tabs)[t];
    // The worker gives up (before it asks for a sign-in), and a result that still arrives no longer matches the tab.
    tab.pending = 0;
    tab.column_pick = None;
    tab.column_transition = None;
    tab.latest.store((*app).generation, Ordering::Relaxed);
    if let Some(Loading {
        history,
        step: Some(step),
        ..
    }) = tab.loading.take()
    {
        let skipped = std::mem::take(&mut tab.skipped);
        put_back(
            if history == History::Back {
                &mut tab.back
            } else {
                &mut tab.forward
            },
            step,
            skipped,
        );
    }
    note_loading(app);
    let tab = &(&(*app).tabs)[t];
    if let Some(s) = &tab.source {
        tabs::set_title((*app).strip, t, &crate::connect::redact(&s.title()));
    }
}

unsafe fn cancel_load(app: *mut App) {
    retire_load(app, (*app).active);
    save_view_state(app);
    let tab = cur(app);
    let (top, selected) = (tab.top, std::mem::take(&mut tab.selected));
    show(
        app,
        Show::Restore {
            top,
            selected,
            columns: true,
        },
    );
}

pub(crate) unsafe fn go_forward(app: *mut App) {
    jump(app, false, 1);
}

/// Goes `steps` entries back or forward. A load that fails loses the popped entries, as a single step always did.
pub(crate) unsafe fn jump(app: *mut App, back: bool, steps: usize) {
    let tab = cur(app);
    if steps == 0 || (if back { &tab.back } else { &tab.forward }).len() < steps {
        return;
    }
    // A Back or Forward still loading: its entries are the new jump's to count from.
    let earlier = tab
        .loading
        .as_mut()
        .and_then(|l| Some((l.history == History::Back, l.step.take()?)));
    let earlier =
        earlier.map(|(was_back, step)| (was_back, step, std::mem::take(&mut tab.skipped)));
    let Some(((target, label), skipped)) =
        jump_from(&mut tab.back, &mut tab.forward, earlier, back, steps)
    else {
        return;
    };
    tab.skipped = skipped;
    if let Target::Search(id, _) = &target
        && let Some(k) = tab.kept.iter().position(|k| k.listing.generation == *id)
    {
        let kept = tab.kept.remove(k);
        return restore_search(app, kept, back);
    }
    // Focusing an existing owner does not consume the originating
    // tab's history or transplant it into that owner.
    if let Some(owner) = reuse_target(app, &target).filter(|owner| owner.tab != (*app).active) {
        let tab = cur(app);
        let skipped = std::mem::take(&mut tab.skipped);
        put_back(
            if back {
                &mut tab.back
            } else {
                &mut tab.forward
            },
            (target, label),
            skipped,
        );
        if stoppable(cur(app)) {
            cancel_load(app);
        }
        focus_existing(app, owner, true, Vec::new());
        return;
    }
    let identity = cur(app).latest.clone();
    go(
        app,
        target.clone(),
        if back {
            History::Back
        } else {
            History::Forward
        },
    );
    if let Some(t) = find_tab((*app).tabs.iter().map(|tab| &tab.latest), &identity)
        && let Some(l) = &mut (&mut (*app).tabs)[t].loading
    {
        l.step = Some((target, label));
    }
}

/// Back or Forward onto kept search results: they come back as they were left, without searching again.
unsafe fn restore_search(app: *mut App, kept: Kept, back: bool) {
    (*app).generation += 1;
    let t = (*app).active;
    let tab = cur(app);
    // A load still in flight for this tab no longer lands here.
    tab.pending = 0;
    tab.column_pick = None;
    tab.column_transition = None;
    tab.latest.store((*app).generation, Ordering::Relaxed);
    tab.loading = None;
    tab.dirty = false;
    note_loading(app);
    save_view_state(app);
    let tab = cur(app);
    if let Some(old) = tab.source.take() {
        let left = tab.leave(old);
        let skipped = std::mem::take(&mut tab.skipped);
        land(
            if back {
                &mut tab.forward
            } else {
                &mut tab.back
            },
            left,
            skipped,
        );
    }
    let Kept {
        listing,
        top,
        selected,
        view,
    } = kept;
    let title = listing.title();
    tab.crumbs = listing.root_crumbs.clone();
    tab.crumbs.push(Crumb {
        name: title.clone(),
        parsing: String::new(),
        pidl: None,
    });
    tab.name = listing.root_parsing.clone();
    tab.source = Some(Source::Search(listing));
    tab.transient_view = view;
    tabs::set_title((*app).strip, t, &title);
    show(
        app,
        Show::Restore {
            top,
            selected,
            columns: true,
        },
    );
    session_changed(app);
}

/// Pops `steps` entries: the last popped is the destination, the rest (pop order) are skipped. None, stack untouched, for 0 or too many.
pub(crate) fn take_steps<T>(stack: &mut Vec<T>, steps: usize) -> Option<(T, Vec<T>)> {
    if steps == 0 || steps > stack.len() {
        return None;
    }
    let mut s = stack.split_off(stack.len() - steps);
    s.reverse();
    let t = s.pop()?;
    Some((t, s))
}

/// Undoes `take_steps`: the destination and the entries skipped go back on `stack` as they were.
fn put_back<T>(stack: &mut Vec<T>, destination: T, skipped: Vec<T>) {
    stack.push(destination);
    stack.extend(skipped.into_iter().rev());
}

/// The entries a jump of `steps` the way `back` takes (`take_steps`), made while the earlier jump `earlier` (its way,
/// destination and skipped entries) still loads: those go back on their stack first, and a jump the same way counts
/// from where the earlier one started. So Back, Back given up together puts the whole history back, and landing
/// keeps every entry passed over.
fn jump_from<T>(
    back_stack: &mut Vec<T>,
    forward: &mut Vec<T>,
    earlier: Option<(bool, T, Vec<T>)>,
    back: bool,
    steps: usize,
) -> Option<(T, Vec<T>)> {
    let mut steps = steps;
    if let Some((was_back, step, skipped)) = earlier {
        if was_back == back {
            steps += skipped.len() + 1;
        }
        put_back(
            if was_back {
                &mut *back_stack
            } else {
                &mut *forward
            },
            step,
            skipped,
        );
    }
    take_steps(if back { back_stack } else { forward }, steps)
}

/// The place left goes on the other stack, then the skipped ones, so they come back in order.
fn land<T>(other: &mut Vec<T>, left: T, skipped: Vec<T>) {
    other.push(left);
    other.extend(skipped);
}

/// Menu rows for a history stack: next destination first, `&` doubled (menus eat it), passwords redacted, at most 16.
fn history_entries(labels: &[&str]) -> Vec<(usize, String)> {
    labels
        .iter()
        .rev()
        .take(16)
        .enumerate()
        .map(|(k, l)| (k + 1, crate::connect::redact(l).replace('&', "&&")))
        .collect()
}

/// Right click on Back or Forward: the places that button would go through, newest first.
pub(crate) unsafe fn on_nav_context(app: *mut App, lparam: LPARAM) {
    let (x, y) = (lparam.0 as i16 as i32, (lparam.0 >> 16) as i16 as i32);
    if x == -1 && y == -1 {
        return;
    }
    let at = POINT { x, y };
    let hit = |cmd| {
        toolbar::button_rect((*app).nav, cmd)
            .filter(|r| windows::Win32::Graphics::Gdi::PtInRect(r, at).as_bool())
    };
    let (back, r) = match (hit(CMD_BACK), hit(CMD_FORWARD)) {
        (Some(r), _) => (true, r),
        (_, Some(r)) => (false, r),
        _ => return,
    };
    let tab = cur(app);
    let stack = if back { &tab.back } else { &tab.forward };
    let labels: Vec<&str> = stack.iter().map(|(_, l)| l.as_str()).collect();
    let entries = history_entries(&labels);
    if entries.is_empty() {
        return;
    }
    let picked = ui::popup(app, &entries, &[], crate::rtl::menu_x(&r), r.bottom);
    if picked != 0 {
        jump(app, back, picked);
    }
}

pub(crate) unsafe fn go_up(app: *mut App) {
    if let Some(p) = source(app).and_then(|s| s.parent()) {
        go(app, p, History::Push);
    }
}

// ---- tabs ---------------------------------------------------------------------------------------

/// Directory ownership lasts until navigation away commits. A request for
/// that folder returns to its existing source instead of duplicating it.
struct ReuseOwner {
    id: Arc<AtomicU64>,
    generation: u64,
    tab: usize,
    return_to_source: bool,
}

unsafe fn directory_owner(
    app: *mut App,
    name: &str,
    pidl: Option<&Pidl>,
    exclude: Option<usize>,
    pending: bool,
) -> Option<ReuseOwner> {
    let tabs = &(*app).tabs;
    let same = |folder: &ShellFolder| {
        pidl.is_some_and(|want| ILIsEqual(want.as_ptr(), folder.pidl.as_ptr()).as_bool())
            || crate::tab_reuse::same_directory(name, &folder.parsing_name)
    };
    let claims = tabs.iter().map(|tab| crate::tab_reuse::Claim {
        current: matches!(&tab.source, Some(Source::Shell(l)) if same(&l.folder)),
        pending: pending
            && tab
                .loading
                .as_ref()
                .is_some_and(|l| l.reuse && crate::tab_reuse::same_directory(name, &l.parsing)),
        departing: tab.loading.is_some(),
    });
    let (tab, return_to_source) = crate::tab_reuse::choose_owner(claims, exclude)?;
    Some(ReuseOwner {
        id: tabs[tab].latest.clone(),
        generation: tabs[tab].latest.load(Ordering::Relaxed),
        tab,
        return_to_source,
    })
}

/// No synchronous path resolution or filesystem probe for typed paths.
/// Canonical identity from the worker is checked again before installation.
unsafe fn reuse_target(app: *mut App, target: &Target) -> Option<ReuseOwner> {
    let (name, pidl) = match target {
        Target::Name(n) => (n.clone(), None),
        Target::Pidl(p) => {
            let parsing = SHGetNameFromIDList(p.as_ptr(), SIGDN_DESKTOPABSOLUTEPARSING)
                .map(|s| fm_core::com::take_cotaskmem_string(s))
                .unwrap_or_default();
            (parsing, Some(p))
        }
        Target::Search(..) => return None,
    };
    directory_owner(app, &name, pidl, None, true)
}

/// No new enumeration merely because an already open tab was requested.
unsafe fn focus_existing(
    app: *mut App,
    owner: ReuseOwner,
    activate: bool,
    selected: Vec<String>,
) -> Option<usize> {
    let t = find_tab((*app).tabs.iter().map(|tab| &tab.latest), &owner.id)?;
    if owner.id.load(Ordering::Relaxed) != owner.generation {
        return None;
    }
    if owner.return_to_source && (&(*app).tabs)[t].loading.is_some() {
        if t == (*app).active {
            cancel_load(app);
        } else if !crate::dual::in_other(app, t, |app| cancel_load(app)) {
            retire_load(app, t);
        }
    }
    let t = find_tab((*app).tabs.iter().map(|tab| &tab.latest), &owner.id)?;
    let mut ready_selection = Vec::new();
    if !selected.is_empty() {
        let tab = &mut (&mut (*app).tabs)[t];
        if tab.pending != 0 || tab.loading.is_some() {
            tab.select_after.extend(selected);
        } else if activate {
            ready_selection = selected;
        } else {
            tab.selected = selected;
        }
    }
    if activate && t != (*app).active {
        switch_tab(app, t);
    }
    if activate && !ready_selection.is_empty() && Arc::ptr_eq(&cur(app).latest, &owner.id) {
        if cur(app).loading.is_some() || cur(app).pending != 0 {
            cur(app).select_after.extend(ready_selection);
        } else {
            show(app, Show::Fresh(ready_selection));
        }
    }
    find_tab((*app).tabs.iter().map(|tab| &tab.latest), &owner.id)
}

pub(crate) unsafe fn new_tab(
    app: *mut App,
    target: Target,
    activate: bool,
    select_after: Option<String>,
) {
    let _ = open_tab(app, target, activate, select_after);
}

/// Return the surviving index to the startup/split adapter.
pub(crate) unsafe fn open_tab(
    app: *mut App,
    target: Target,
    activate: bool,
    select_after: Option<String>,
) -> usize {
    if let Some(owner) = reuse_target(app, &target) {
        fm_core::diag::event(
            "tab-reuse",
            format!("merged into tab {} (activate={activate})", owner.tab),
        );
        return focus_existing(app, owner, activate, select_after.into_iter().collect())
            .unwrap_or((*app).active);
    }
    append_tab(app, target, activate, select_after)
}

/// Empty split chooses an unowned namespace instead of sharing a tab.
pub(crate) unsafe fn open_split_partner(app: *mut App) -> Option<usize> {
    for place in [crate::ui::THIS_PC, "shell:Desktop", HOME] {
        let target = Target::Name(place.into());
        if reuse_target(app, &target).is_none() {
            return Some(append_tab(app, target, false, None));
        }
    }
    None
}

/// Only this function allocates a tab, after ownership was checked.
unsafe fn append_tab(
    app: *mut App,
    target: Target,
    activate: bool,
    select_after: Option<String>,
) -> usize {
    let name = match &target {
        Target::Name(n) => n.clone(),
        Target::Pidl(_) | Target::Search(..) => String::new(),
    };
    let title = if name.is_empty() {
        "…".to_string()
    } else {
        name.clone()
    };
    (*app).tabs.push(Tab {
        name,
        source: None,
        back: Vec::new(),
        forward: Vec::new(),
        skipped: Vec::new(),
        watch: None,
        dirty: false,
        pending: 0,
        latest: Arc::default(),
        top: 0,
        selected: Vec::new(),
        select_after: select_after.into_iter().collect(),
        search_after: None,
        crumbs: Vec::new(),
        icon: (0, 0),
        loading: None,
        home_filter: home::Filter::Recent,
        kept: Vec::new(),
        deleted: None,
        forget_view: false,
        column_browser: false,
        column_widths: Default::default(),
        transient_view: None,
        column_pick: None,
        column_transition: None,
    });
    let t = (*app).tabs.len() - 1;
    tabs::add((*app).strip, &title);
    // shortcut: a new tab never asks (a restored session, a hand-off and background tabs come this way); pass `asked`
    // in from the user's own "Open in new tab" if one should.
    navigate(app, t, target, History::Push, false);
    if t == 0 {
        show_tab(app, 0, false);
        if activate {
            note_focused_visit(app);
        }
    } else if activate {
        switch_tab(app, t);
    }
    session_changed(app);
    t
}

/// Ctrl+T and the tab strip's +: a tab at the profile's start place, as in Explorer.
pub(crate) unsafe fn new_start_tab(app: *mut App) {
    new_tab(app, Target::Name((*app).profile.start.clone()), true, None);
}

pub(crate) unsafe fn switch_tab(app: *mut App, t: usize) {
    crate::column_browser::cancel_pending_menu(app);
    let old = (*app).active;
    if t >= (*app).tabs.len() || t == old {
        return;
    }
    // The other pane's tab: the focus moves to that pane.
    if let Some(d) = crate::dual::on(app).filter(|d| d.other == t) {
        let side = d.focused.other();
        if crate::dual::focus(app, side) {
            let _ = SetFocus(Some(
                source::browser_hwnd(app).unwrap_or_else(|| ui::view_hwnd(app)),
            ));
        }
        return;
    }
    crate::compare_view::clear(app);
    crate::suggest_list::close(app);
    flush_columns(app);
    save_view_state(app);
    // A zip Send to makes in the tab left is not renamed in the one shown.
    if (*app).new_zip.is_some() {
        (*app).new_item = None;
    }
    show_tab(app, t, true);
    note_focused_visit(app);
}

/// A focus change to a loaded directory is a separate visit signal, not a
/// scan. A loading folder is counted only if its generation actually lands
/// while focused.
pub(crate) unsafe fn note_focused_visit(app: *mut App) {
    if !crate::visits::tracking() || crate::dual::lent(app) {
        return;
    }
    let tab = cur(app);
    if let Some(loading) = tab.loading.as_mut() {
        loading.visit = true;
    } else if let Some(Source::Shell(l)) = &tab.source
        && l.denied.is_none()
        && crate::visits::record(crate::visits::Kind::Folder, &l.folder.parsing_name)
    {
        SetTimer(Some((*app).hwnd), TIMER_SESSION, 2000, None);
    }
}

/// Keeps the active tab's scroll position and selection in the tab, unless the skeleton already replaced them.
pub(crate) unsafe fn save_view_state(app: *mut App) {
    if (*app).view.skeleton {
        return;
    }
    let list = (*app).list;
    let tab = cur(app);
    tab.top = SendMessageW(list, LVM_GETTOPINDEX, None, None).0 as i32;
    tab.selected = match &tab.source {
        Some(Source::Shell(l)) => list::selected_indices(list)
            .iter()
            .filter_map(|&i| l.items.get(i))
            .map(|i| i.parsing_name())
            .collect(),
        Some(Source::Search(s)) => list::selected_indices(list)
            .iter()
            .filter_map(|&i| s.rows.get(i))
            .map(|r| r.item.parsing_name())
            .collect(),
        _ => Vec::new(),
    };
}

// ---- loading state ------------------------------------------------------------------------------

/// The window's title: the folder's name, or with "full path in the title bar" its path when it is a file system
/// folder (other places keep their name).
fn window_title(full_path: bool, name: &str, parsing: &str) -> String {
    // The folder alone: no " - filebox" suffix (the taskbar icon already says it).
    if full_path && ui::is_fs_path(parsing) {
        crate::connect::redact(parsing)
    } else {
        name.to_string()
    }
}

/// What to call the place `name` on screen: a `shell:` or `::{GUID}` name by its folder's display name, anything
/// else as it is (without a password). Nothing here reaches a disk or the network.
pub(crate) fn shown_name(name: &str) -> String {
    destination(&Target::Name(name.to_string())).0
}

/// Display and parsing name of where a navigation goes, without loading it: PIDLs and `shell:` / `::{CLSID}`
/// names resolve in the namespace (no disk access); anything else shows as typed.
fn destination(target: &Target) -> (String, String) {
    let names = |p: *const windows::Win32::UI::Shell::Common::ITEMIDLIST| unsafe {
        let get = |k: SIGDN| {
            SHGetNameFromIDList(p, k)
                .map(|s| fm_core::com::take_cotaskmem_string(s))
                .unwrap_or_default()
        };
        (
            crate::connect::redact(&get(SIGDN_NORMALDISPLAY)),
            get(SIGDN_DESKTOPABSOLUTEPARSING),
        ) // the first is shown
    };
    match target {
        Target::Pidl(p) | Target::Search(_, p) => names(p.as_ptr()),
        Target::Name(n) => {
            let lower = n.to_ascii_lowercase();
            if lower.starts_with("shell:") || lower.starts_with("::") {
                let parse = |s: &str| {
                    let (wide, mut abs) = (HSTRING::from(s), std::ptr::null_mut());
                    let ok = unsafe {
                        SHParseDisplayName(PCWSTR(wide.as_ptr()), None, &mut abs, 0, None)
                    }
                    .is_ok();
                    if ok { abs } else { std::ptr::null_mut() }
                };
                let mut abs = parse(n);
                // Windows 10's shell parses some `::{CLSID}` places (Quick access) only as `shell:::{CLSID}`.
                if abs.is_null() && lower.starts_with("::") {
                    abs = parse(&format!("shell:{n}"));
                }
                if !abs.is_null() {
                    let p = unsafe { Pidl::from_raw(abs) };
                    let (name, parsing) = names(p.as_ptr());
                    if !name.is_empty() {
                        return (name, parsing);
                    }
                }
            }
            (crate::connect::redact(n), n.clone()) // the name is shown, the parsing name keeps the password for the load
        }
    }
}

/// The address bar's text, left alone while it is open for typing (closing it puts the place back, ui::hide_edit).
unsafe fn set_address(app: *mut App, text: &str) {
    if !IsWindowVisible((*app).addr).as_bool() {
        set_text((*app).addr, text);
    }
}

/// The active tab is loading: its destination in the title, tab, breadcrumb, address and sidebar; "Loading..."
/// in the status bar; the skeleton once the load has taken longer than SKELETON_DELAY.
unsafe fn present_loading(app: *mut App) {
    let hwnd = (*app).hwnd;
    let lent = crate::dual::lent(app);
    let tab = cur(app);
    let Some(l) = &tab.loading else { return };
    let waited = l.since.elapsed();
    if !lent {
        set_text(
            hwnd,
            &window_title((*app).profile.full_path_title, &l.name, &l.parsing),
        );
        set_address(app, &crate::connect::redact(&l.parsing));
        sidebar::select((*app).sidebar, &l.parsing);
        ui::set_crumbs(app);
    }
    if waited >= SKELETON_DELAY {
        begin_skeleton(app);
    }
    // Next the skeleton, then the slow line.
    if let Some(next) = [SKELETON_DELAY, SLOW_DELAY].into_iter().find(|&d| waited < d) {
        SetTimer(
            Some(hwnd),
            TIMER_SKELETON,
            (next - waited).as_millis() as u32 + 1,
            None,
        );
    }
    if lent {
        return;
    }
    // The nav bar's Stop in Refresh's place, and the status line.
    update_chrome(app);
    // Once per load, a screen reader reads the slow line wherever the focus is.
    if cur(app).loading.as_mut().is_some_and(Loading::tell_now) {
        fm_core::access::say((*app).status, Some(0));
    }
}

/// TIMER_SKELETON: a load (or a search with nothing found yet) is still running in the active tab.
pub(crate) unsafe fn on_skeleton_timer(app: *mut App) {
    let tab = cur(app);
    if tab.loading.is_some() {
        present_loading(app);
    } else if matches!(&tab.source, Some(Source::Search(s)) if s.running && s.rows.is_empty()) {
        begin_skeleton(app);
    }
}

/// Empties the list (the old items stay in the tab) and lets it draw placeholder rows that pulse.
unsafe fn begin_skeleton(app: *mut App) {
    if (*app).view.skeleton {
        return;
    }
    save_view_state(app);
    (*app).view.skeleton = true;
    show_home(app, false);
    let list = (*app).list;
    list::set_groups(app, false);
    views::reset(app, 0);
    SendMessageW(list, LVM_SETITEMCOUNT, Some(WPARAM(0)), Some(LPARAM(0)));
    panes::schedule_preview(app);
    SetTimer(Some((*app).hwnd), TIMER_PULSE, PULSE_MS, None);
    let _ = InvalidateRect(Some(list), None, true);
}

/// TIMER_PULSE: the skeleton alternates between two shades.
pub(crate) unsafe fn on_pulse_timer(app: *mut App) {
    if (*app).view.skeleton {
        (*app).pulse = !(*app).pulse;
        let _ = InvalidateRect(Some((*app).list), None, false);
        SetTimer(Some((*app).hwnd), TIMER_PULSE, PULSE_MS, None);
    }
}

pub(crate) unsafe fn stop_skeleton(app: *mut App) {
    if std::mem::take(&mut (*app).view.skeleton) {
        let _ = KillTimer(Some((*app).hwnd), TIMER_PULSE);
        let _ = InvalidateRect(Some((*app).list), None, true);
    }
}

/// Makes `t` the active tab without saving the previous one's view state.
unsafe fn show_tab(app: *mut App, t: usize, refresh_after: bool) {
    (*app).active = t;
    tabs::set_active((*app).strip, t);
    let tab = cur(app);
    let (top, selected) = (tab.top, std::mem::take(&mut tab.selected));
    // A watched folder reloads only if it changed while away. Virtual folders (Home) get no matching notifications,
    // shares may send none (WSL, WebDAV), and a tab whose load landed while away watches none or the folder it left:
    // those catch up on every show.
    let catch_up = matches!(&tab.source, Some(Source::Shell(l)) if tab.dirty || !tab.watch.as_ref().is_some_and(|w| w.is_on(&l.folder.pidl)) || !ui::is_fs_path(&l.folder.parsing_name) || ui::is_remote(&l.folder.parsing_name))
        // An SFTP folder an upload, rename or delete changed while away (`sftp_view::mark_changed`).
        || matches!(&tab.source, Some(Source::Sftp(_)) if tab.dirty);
    show(
        app,
        Show::Restore {
            top,
            selected,
            columns: true,
        },
    );
    // A folder tab left with nothing selected comes back with a focused row, as a fresh listing does: a screen reader
    // reads that row, and with none only the list's name.
    let list = (*app).list;
    let count = SendMessageW(list, LVM_GETITEMCOUNT, None, None).0;
    let focused = SendMessageW(
        list,
        LVM_GETNEXTITEM,
        Some(WPARAM(usize::MAX)),
        Some(LPARAM(LVNI_FOCUSED as isize)),
    )
    .0;
    if IsWindowVisible(list).as_bool() && count > 0 && focused < 0 {
        list::set_item_state(
            list,
            top.clamp(0, count as i32 - 1) as usize,
            LVIS_FOCUSED,
            LVIS_FOCUSED,
        );
    }
    if catch_up && refresh_after {
        refresh(app);
    }
    session_changed(app);
}

/// A tab sent to another window that did not take it is waiting in RETURNED. The message carries no pointer: any
/// program on the desktop can post it.
pub(crate) const WM_TAB_RETURN: u32 = WM_APP + 14;
static RETURNED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// The tabs handed back since the last call.
pub(crate) fn take_returned() -> Vec<String> {
    RETURNED.lock().map(|mut v| std::mem::take(&mut *v)).unwrap_or_default()
}

/// A tab dropped outside the window: onto another filebox window it moves there as a new tab, else it opens in a
/// window of its own. Only a place a command line can carry moves out (no FTP password, not empty); the last tab stays.
pub(crate) unsafe fn tear_tab(app: *mut App, t: usize) {
    // A tab a pane shows leaves dual mode first.
    if crate::dual::other_tab(app).is_some_and(|o| o == t || t == (*app).active)
        && !crate::dual::set_on(app, false)
    {
        let _ = MessageBeep(MB_OK);
        return;
    }
    let tabs = &(*app).tabs;
    let name = tabs.get(t).map(|t| t.name.clone()).unwrap_or_default();
    if tabs.len() < 2 || instance::new_window_args(&name).len() != 2 {
        let _ = MessageBeep(MB_OK);
        return;
    }
    // Where the button came up: the message being handled is the strip's WM_LBUTTONUP.
    let pos = GetMessagePos();
    let pt = ((pos & 0xFFFF) as i16 as i32, (pos >> 16) as i16 as i32);
    let at = WindowFromPoint(POINT { x: pt.0, y: pt.1 });
    match instance::other_main_window(at, (*app).hwnd)
        .filter(|&w| instance::release_lands_on(w, pt))
    {
        Some(other) => {
            // A busy window can take seconds to answer: the hand-off runs on a worker, and a refusal brings the tab back.
            let (other, own, payload) = (
                other.0 as isize,
                (*app).hwnd.0 as isize,
                instance::tab_payload(&name),
            );
            close_tab(app, t);
            std::thread::spawn(move || {
                if !instance::send(HWND(other as *mut c_void), &payload) {
                    if let Ok(mut v) = RETURNED.lock() {
                        v.push(name);
                    }
                    let _ = unsafe {
                        PostMessageW(
                            Some(HWND(own as *mut c_void)),
                            WM_TAB_RETURN,
                            WPARAM(0),
                            LPARAM(0),
                        )
                    };
                }
            });
        }
        None if instance::open_new_window(&name) => close_tab(app, t),
        None => {
            let _ = MessageBeep(MB_OK);
        }
    }
}

pub(crate) unsafe fn close_tab(app: *mut App, t: usize) {
    crate::suggest_list::close(app);
    flush_columns(app);
    let n = (*app).tabs.len();
    if t >= n {
        return;
    }
    if n == 1 {
        let _ = DestroyWindow((*app).hwnd);
        return;
    }
    // Dual pane: a pane whose tab closes takes the next tab the other pane does not show; with none left, one pane.
    let other = crate::dual::other_tab(app);
    if other.is_some_and(|o| n == 2 && (t == o || t == (*app).active))
        && !crate::dual::set_on(app, false)
    {
        let _ = MessageBeep(MB_OK);
        return;
    }
    let other = crate::dual::other_tab(app);
    if other == Some(t) && crate::dual::lent(app) {
        return;
    }
    let active = (*app).active;
    let removed = (*app).tabs.remove(t);
    // Its load gives up, and asks for no sign-in over the tabs left.
    (*app).generation += 1;
    removed.latest.store((*app).generation, Ordering::Relaxed);
    tabs::remove((*app).strip, t);
    let skip = |i: usize, not: usize| if i == not { (i + 1) % (n - 1) } else { i };
    if let Some(o) = other {
        let a = if t < active { active - 1 } else { active };
        if t == o {
            (*app).active = a;
            tabs::set_active((*app).strip, a);
            if let Some(d) = crate::dual::on(app) {
                d.other = skip(t.min(n - 2), a);
            }
            crate::dual::show_other(app);
        } else if let Some(d) = crate::dual::on(app) {
            d.other = if t < o { o - 1 } else { o };
            let o = d.other;
            if t < active {
                (*app).active = active - 1;
                tabs::set_active((*app).strip, active - 1);
            } else if t == active {
                show_tab(app, skip(t.min(n - 2), o), true);
            }
        }
        crate::dual::mark_partner(app);
    } else if t < active {
        (*app).active = active - 1;
        tabs::set_active((*app).strip, active - 1);
    } else if t == active {
        show_tab(app, t.min(n - 2), true);
    }
    // Members extracted to show them; another tab on the same archive extracts again as it needs. Its password
    // goes too, once no other tab shows the archive.
    if let Some(Source::Archive(a)) = &removed.source {
        archive_view::cleanup_dir(&archive_view::show_dir(&a.listing.archive));
        forget_unshown(app, &a.listing.archive);
    }
    drop(removed);
    note_loading(app);
    session_changed(app);
}

/// Drops the password typed for `archive` unless a tab still shows it.
unsafe fn forget_unshown(app: *mut App, archive: &std::path::Path) {
    let shown = (*app).tabs.iter().any(
        |t| matches!(&t.source, Some(Source::Archive(b)) if b.listing.archive.as_path() == archive),
    );
    if !shown {
        fm_core::archive::forget_password(archive);
    }
}

/// TN_MOVE: the strip already moved its title; the tab, the active index and the session follow.
pub(crate) unsafe fn tab_moved(app: *mut App, from: usize, to: usize) {
    let n = (*app).tabs.len();
    if from >= n || to >= n || from == to {
        return;
    }
    let t = (*app).tabs.remove(from);
    (*app).tabs.insert(to, t);
    (*app).active = tabs::moved((*app).active, from, to);
    if let Some(d) = crate::dual::on(app) {
        d.other = tabs::moved(d.other, from, to);
    }
    crate::dual::mark_partner(app);
    session_changed(app);
}

const TAB_CLOSE: usize = 2;
const TAB_CLOSE_OTHERS: usize = 3;
const TAB_CLOSE_RIGHT: usize = 4;

/// Tabs that "Close other tabs" (others) or "Close tabs to the right" close around tab `i`, highest first so the indexes stay valid.
fn to_close(n: usize, i: usize, others: bool) -> Vec<usize> {
    (0..n).rev().filter(|&j| if others { j != i } else { j > i }).collect()
}

/// TN_CONTEXT: the tab's right-click menu.
#[allow(clippy::needless_borrow)] // the explicit borrow of a raw-pointer field silences rustc's dangerous_implicit_autorefs
pub(crate) unsafe fn tab_menu(app: *mut App, i: usize, at: Option<POINT>) {
    let n = (*app).tabs.len();
    if i >= n {
        return;
    }
    let entries = [
        Entry::new(TAB_CLOSE, &hinted("tabs.close", "Ctrl+W"), 0),
        Entry::new(TAB_CLOSE_OTHERS, tr("tabs.close_others"), 0).enabled(n > 1),
        Entry::new(TAB_CLOSE_RIGHT, tr("tabs.close_right"), 0).enabled(i + 1 < n),
    ];
    let pt = at.unwrap_or_else(|| {
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        pt
    });
    match ui::pick_entries(app, &entries, pt.x, pt.y) {
        Some(TAB_CLOSE) => close_tab(app, i),
        Some(c @ (TAB_CLOSE_OTHERS | TAB_CLOSE_RIGHT)) => {
            // The kept tab is shown first, so closing the active one does not load a neighbour on the way.
            if c == TAB_CLOSE_OTHERS || (*app).active > i {
                switch_tab(app, i);
            }
            for j in to_close(n, i, c == TAB_CLOSE_OTHERS) {
                close_tab(app, j);
            }
        }
        _ => {}
    }
}

pub(crate) unsafe fn cycle_tab(app: *mut App, delta: isize) {
    let n = (*app).tabs.len() as isize;
    let mut next = ((*app).active as isize + delta).rem_euclid(n);
    // The other pane's tab is not one to cycle to.
    if crate::dual::other_tab(app) == Some(next as usize) {
        next = (next + delta).rem_euclid(n);
    }
    if n > 1 && next as usize != (*app).active {
        switch_tab(app, next as usize);
    }
}

/// Middle-click on a folder item: open it in a background tab.
pub(crate) unsafe fn open_in_background(app: *mut App, index: usize) {
    let Some(l) = listing(app) else { return };
    let Some(item) = l.items.get(index) else {
        return;
    };
    if item.is_folder() {
        new_tab(app, Target::Pidl(l.folder.child_pidl(item)), false, None);
    }
}

/// Ctrl+double-click opens a folder in a background tab. In single-click mode comctl32 may report a Ctrl+click as an
/// activation, which would steal multi-select, so that mode keeps its plain activation.
pub(crate) fn opens_tab(ctrl: bool, folder: bool, single_click: bool) -> bool {
    ctrl && folder && !single_click
}

pub(crate) unsafe fn activate_or_tab(app: *mut App, index: usize, ctrl: bool) {
    let folder = listing(app).and_then(|l| l.items.get(index)).is_some_and(|i| i.is_folder());
    if opens_tab(ctrl, folder, (*app).profile.single_click) {
        open_in_background(app, index);
    } else {
        source::activate(app, index);
    }
}

/// Opens the paths (and the `--select` target) of command-line args or a forwarded payload, each in a new tab.
/// Returns false when the args name nothing to open.
pub(crate) unsafe fn open_args(app: *mut App, a: &cli::Args) -> bool {
    for p in &a.paths {
        new_tab(app, Target::Name(p.clone()), true, None);
    }
    if let Some(sel) = &a.select {
        let parent = std::path::Path::new(sel)
            .parent()
            .map(|p| p.display().to_string())
            .filter(|p| !p.is_empty());
        new_tab(
            app,
            Target::Name(parent.unwrap_or_else(|| sel.clone())),
            true,
            Some(sel.clone()),
        );
    }
    !a.paths.is_empty() || a.select.is_some()
}

/// `--search <text>`: searches the active tab now, or once its load lands. Call after the tabs exist.
pub(crate) unsafe fn apply_search(app: *mut App, a: &cli::Args) {
    let Some(q) = a.search.clone() else { return };
    if (*app).tabs.is_empty() {
        return;
    }
    let tab = cur(app);
    if tab.pending == 0 && matches!(tab.source, Some(Source::Shell(_) | Source::Search(_))) {
        source::start_search(app, (*app).active, &q, true);
    } else {
        tab.search_after = Some(q);
    }
}

// ---- session ------------------------------------------------------------------------------------

/// Saves now, or within 2 s when a save just happened.
pub(crate) unsafe fn session_changed(app: *mut App) {
    if (*app).debounce.should_save(std::time::Instant::now()) {
        save_session(app);
    } else {
        SetTimer(Some((*app).hwnd), TIMER_SESSION, 2000, None);
    }
}

thread_local! {
    /// What `note_loading` last wrote; None until the first write replaces the previous run's record.
    static NOTED: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

/// Records the places tabs are loading (crash::save_state, one per line, no password), for `skip_crashed`. A
/// separate window has no crash recovery.
pub(crate) unsafe fn note_loading(app: *mut App) {
    if (*app).secondary {
        return;
    }
    let places: Vec<String> = (*app)
        .tabs
        .iter()
        .filter_map(|t| t.loading.as_ref())
        .map(|l| crate::connect::redact(&l.parsing))
        .filter(|p| !p.contains(['\r', '\n']))
        .collect();
    let text = places.join("\n");
    NOTED.with(|n| {
        if n.borrow().as_deref() != Some(&text) {
            crash::save_state(&text);
            *n.borrow_mut() = Some(text);
        }
    });
}

/// `--recover`: a saved tab whose place was loading when the app crashed would crash it again, so it opens Home.
pub(crate) fn skip_crashed(saved: Vec<String>) -> Vec<String> {
    let loading = crash::read_state().unwrap_or_default();
    session::recover_tabs(
        saved,
        &loading,
        |n| destination(&Target::Name(n.to_string())).1,
        HOME,
    )
}

pub(crate) unsafe fn save_session(app: *mut App) {
    crate::visits::flush();
    if (*app).restartable {
        let names: Vec<&str> = (*app).tabs.iter().map(|t| t.name.as_str()).collect();
        let line = crate::instance::restart_command((*app).secondary, &names);
        let _ = windows::Win32::System::Recovery::RegisterApplicationRestart(
            &HSTRING::from(line.as_str()),
            crate::instance::RESTART_FLAGS,
        );
    }
    if (*app).secondary {
        // A separate window keeps no tabs, but what its folders remember is the profile's.
        session::save_folders(&mut (*app).session);
        return;
    }
    let a = &mut *app;
    let named: Vec<(usize, &Tab)> =
        a.tabs.iter().enumerate().filter(|(_, t)| !t.name.is_empty()).collect();
    a.session.active = named.iter().position(|(i, _)| *i == a.active).unwrap_or(0);
    // Dual pane: the other pane's tab, remapped like the active one (none when it has no name to save).
    if let Some(d) = a.dual.as_deref() {
        a.session.split = d.on.then(|| named.iter().position(|(i, _)| *i == d.other)).flatten();
        a.session.split_focus_second = d.focused == crate::dual::Side::Second;
        a.session.split_ratio = d.ratio;
    }
    a.session.tabs = named.iter().map(|(_, t)| t.name.clone()).collect();
    if let Some(tab) = a.tabs.get(a.active) {
        let logical = match &tab.source {
            Some(Source::Shell(l)) => l.presentation.view(),
            _ => tab.transient_view,
        };
        a.session.view =
            logical.unwrap_or_else(|| views::View::parse(&a.profile.view)).name().into();
    }
    session::save(&mut a.session);
}

#[cfg(test)]
#[path = "nav_tests.rs"]
mod tests;

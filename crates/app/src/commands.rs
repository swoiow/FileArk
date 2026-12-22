//! The command bar under the header, as Explorer has it: New v | Cut, Copy, Paste, Rename, Share, Delete | Sort v, View v |
//! More, and Preview at the right edge. Each command is a shell verb on the selection or the folder background, or
//! a menu of them; the buttons are enabled for what the active tab can do right now.

use std::collections::HashSet;

use rexplorer_core::i18n::{tr, trf};
use rexplorer_core::query::{self, Family};
use rexplorer_core::undo::Op;
use windows::Win32::System::DataExchange::{IsClipboardFormatAvailable, RegisterClipboardFormatW};

use super::*;
use crate::nav::{cur, listing, source};
use crate::ui::{Entry, tip};

pub(crate) unsafe fn create(hwnd: HWND) -> Result<HWND> {
    let (cut, copy, paste, rename, delete, preview) = (
        tip("tb.cut", "Ctrl+X"),
        tip("tb.copy", "Ctrl+C"),
        tip("tb.paste", "Ctrl+V"),
        tip("tb.rename", "F2"),
        tip("tb.delete", "Del"),
        tip("tb.preview", "Alt+P"),
    );
    let bar = toolbar::create(
        hwnd,
        ID_CMDBAR,
        &[
            (0xE710, CMD_NEW, tr("tb.new")),
            toolbar::SEPARATOR,
            (0xE8C6, CMD_CUT, &cut),
            (0xE8C8, CMD_COPY, &copy),
            (0xE77F, CMD_PASTE, &paste),
            (0xE8AC, CMD_RENAME, &rename),
            (0xE72D, CMD_SHARE, tr("tb.share")),
            (0xE74D, CMD_DELETE, &delete),
            toolbar::SEPARATOR,
            (0xE8CB, CMD_SORT, tr("tb.sort")),
            (0xE8A9, CMD_VIEW_MENU, tr("tb.view")),
            (0xE71C, CMD_SEARCH_OPTIONS, tr("tb.search_options")),
            toolbar::SEPARATOR,
            (0xE712, CMD_MORE, tr("tb.more")),
            toolbar::SPACER,
            (0xE7B3, CMD_TOGGLE_PREVIEW, &preview),
        ],
    )?;
    let _ = SetWindowTextW(bar, &HSTRING::from(tr("tb.cmdbar_name"))); // the accessible name
    toolbar::set_label(bar, CMD_NEW, tr("tb.new_label"), true);
    toolbar::set_label(bar, CMD_SORT, tr("tb.sort_label"), true);
    toolbar::set_label(bar, CMD_VIEW_MENU, tr("tb.view_label"), true);
    toolbar::set_label(bar, CMD_SEARCH_OPTIONS, tr("tb.search_options"), true);
    toolbar::set_visible(bar, CMD_SEARCH_OPTIONS, false);
    toolbar::set_label(bar, CMD_TOGGLE_PREVIEW, tr("tb.preview_label"), false);
    toolbar::set_menu(bar, CMD_MORE);
    Ok(bar)
}

/// Files on the clipboard: CF_HDROP (15) or the shell's own "Shell IDList Array".
pub(crate) unsafe fn clipboard_has_files() -> bool {
    let idlist = RegisterClipboardFormatW(w!("Shell IDList Array"));
    IsClipboardFormatAvailable(15).is_ok()
        || (idlist != 0 && IsClipboardFormatAvailable(idlist).is_ok())
}

/// Whether the active tab is a shell listing that has finished loading (the only place Paste can act).
unsafe fn shell_ready(app: *mut App) -> bool {
    let tab = cur(app);
    tab.loading.is_none() && matches!(tab.source, Some(Source::Shell(_)))
}

unsafe fn sftp_ready(app: *mut App) -> bool {
    let tab = cur(app);
    tab.loading.is_none() && matches!(tab.source, Some(Source::Sftp(_)))
}

/// Paste's enabled state alone, for a clipboard change: skips the selection and attribute reads of `update`.
pub(crate) unsafe fn update_paste(app: *mut App) {
    if (*app).tabs.is_empty() {
        return;
    }
    toolbar::set_enabled(
        (*app).cmdbar,
        CMD_PASTE,
        (shell_ready(app) || sftp_ready(app)) && clipboard_has_files(),
    );
}

/// Enabled states for the active tab: nothing while it loads; selection verbs in a shell listing (Copy and Delete
/// in search results too, which act on each file's own folder); Paste with files on the clipboard; New not on the
/// Home page (Sort there orders its table).
pub(crate) unsafe fn update(app: *mut App) {
    let a = &*app;
    if a.tabs.is_empty() {
        return;
    }
    let tab = cur(app);
    let search = tab.loading.is_none() && matches!(tab.source, Some(Source::Search(_)));
    let shell = shell_ready(app);
    let sftp = sftp_ready(app);
    let home = IsWindowVisible(a.home).as_bool();
    let sel = SendMessageW(a.list, LVM_GETSELECTEDCOUNT, None, None).0 as usize;
    let bar = a.cmdbar;
    for (cmd, on) in [
        (CMD_NEW, shell && !home),
        (CMD_CUT, shell && sel > 0),
        (CMD_COPY, (shell || search || sftp) && sel > 0),
        (CMD_PASTE, (shell || sftp) && clipboard_has_files()),
        (
            CMD_RENAME,
            (shell || search || sftp) && if home || sftp { sel == 1 } else { sel >= 1 },
        ),
        (CMD_SHARE, shell && sel > 0),
        (
            CMD_DELETE,
            sftp && sel > 0
                || (shell || search)
                    && sel > 0
                    && list::delete_acts(app, &list::selected_indices(a.list)),
        ),
        (CMD_SORT, shell || search),
    ] {
        toolbar::set_enabled(bar, cmd, on);
    }
    // Search options belongs to the results of a search, and to nothing else.
    toolbar::set_visible(
        bar,
        CMD_SEARCH_OPTIONS,
        search && source::is_search(&tab.source),
    );
    toolbar::set_checked(bar, CMD_TOGGLE_PREVIEW, a.session.show_preview);
}

/// Share: the Windows share sheet for the selected files. Folders cannot be shared (as in Explorer): beeps.
pub(crate) unsafe fn share(app: *mut App) {
    let rows = list::selected_indices((*app).list);
    let paths: Vec<String> = listing(app)
        .map(|l| {
            rows.iter()
                .filter_map(|&i| l.items.get(i))
                .map(|i| i.parsing_name())
                .filter(|p| std::path::Path::new(p).is_file())
                .collect()
        })
        .unwrap_or_default();
    if paths.is_empty() || share_files((*app).hwnd, paths).is_err() {
        let _ = MessageBeep(MB_OK);
    }
}

/// Opens the share sheet over `hwnd` for `paths`. The shell's own "Windows.ModernShare" verb fails from a desktop
/// app (0x80070578, invalid window), so this goes through IDataTransferManagerInterop as Microsoft documents.
unsafe fn share_files(hwnd: HWND, paths: Vec<String>) -> windows::core::Result<()> {
    use windows::ApplicationModel::DataTransfer::{DataRequestedEventArgs, DataTransferManager};
    use windows::Foundation::TypedEventHandler;
    use windows::Storage::{IStorageItem, StorageFile};
    use windows::Win32::UI::Shell::IDataTransferManagerInterop;
    use windows::core::{HSTRING, Interface, Ref};
    use windows_collections::IIterable;
    // The handler registered by the previous Share, removed so one request does not fill the sheet twice.
    static TOKEN: std::sync::Mutex<Option<i64>> = std::sync::Mutex::new(None);
    let interop = windows::core::factory::<DataTransferManager, IDataTransferManagerInterop>()?;
    let manager: DataTransferManager = unsafe { interop.GetForWindow(hwnd)? };
    if let Some(t) = TOKEN.lock().unwrap_or_else(|e| e.into_inner()).take() {
        let _ = manager.RemoveDataRequested(t);
    }
    let handler = TypedEventHandler::new(move |_, args: Ref<DataRequestedEventArgs>| {
        let data = args.ok()?.Request()?.Data()?;
        let title = match &paths[..] {
            [one] => std::path::Path::new(one)
                .file_name()
                .map_or(one.clone(), |n| n.to_string_lossy().into_owned()),
            many => rexplorer_core::i18n::trn("status.items", many.len() as u64),
        };
        data.Properties()?.SetTitle(&HSTRING::from(title))?;
        let mut items = Vec::new();
        for p in &paths {
            items.push(Some(
                StorageFile::GetFileFromPathAsync(&HSTRING::from(p.as_str()))?
                    .join()?
                    .cast::<IStorageItem>()?,
            ));
        }
        data.SetStorageItemsReadOnly(&IIterable::<IStorageItem>::from_marshaled(items)?)
    });
    *TOKEN.lock().unwrap_or_else(|e| e.into_inner()) = Some(manager.DataRequested(&handler)?);
    unsafe { interop.ShowShareUIForWindow(hwnd) }
}

/// Below the button that sends `cmd`.
unsafe fn anchor(app: *mut App, cmd: u16) -> (i32, i32) {
    let r = toolbar::button_rect((*app).cmdbar, cmd).unwrap_or_default();
    (crate::rtl::menu_x(&r), r.bottom)
}

/// New v: "Folder", then the shell's own New submenu (its file types). The new item is renamed in place once the
/// change watch's refresh shows it.
pub(crate) unsafe fn new_menu(app: *mut App) {
    let hwnd = (*app).hwnd;
    let Some(menu) = listing(app).and_then(|l| ContextMenu::for_background(&l.folder, hwnd).ok())
    else {
        return;
    };
    // shortcut: an empty list when the New submenu cannot be found; "Folder" still works through the verb
    let types = menu.new_items().unwrap_or_default();
    let mut entries = vec![(1, tr("menu.new.folder").to_string())];
    if !types.is_empty() {
        entries.push((0, String::new()));
    }
    entries.extend(types.iter().enumerate().map(|(i, (_, text))| (i + 2, text.clone())));
    let (x, y) = anchor(app, CMD_NEW);
    let picked = ui::popup(app, &entries, &[], x, y);
    if picked == 0 {
        return;
    }
    add_item(app, &menu, |m| match picked {
        1 => m.invoke_verb(hwnd, "NewFolder", false),
        n => m.invoke_command(hwnd, types[n - 2].0),
    });
}

/// Ctrl+Shift+N: a new folder without the menu.
pub(crate) unsafe fn new_folder(app: *mut App) {
    if let Some(Source::Sftp(_)) = source(app) {
        return crate::sftp_view::new_folder(app);
    }
    let hwnd = (*app).hwnd;
    let Some(menu) = listing(app).and_then(|l| ContextMenu::for_background(&l.folder, hwnd).ok())
    else {
        return;
    };
    add_item(app, &menu, |m| m.invoke_verb(hwnd, "NewFolder", false));
}

/// Runs `invoke` and arms the rename of the item it adds.
unsafe fn add_item(
    app: *mut App,
    menu: &ContextMenu,
    invoke: impl FnOnce(&ContextMenu) -> Result<()>,
) {
    // The popup pumps messages: a refresh may have replaced the listing meanwhile.
    let Some(before) = names_now(app) else { return };
    match invoke(menu) {
        // The change watch may reload first; whichever reload starts cancels the other.
        Ok(()) => new_item_made(app, before),
        Err(_) => {
            let _ = MessageBeep(MB_OK);
        }
    }
}

/// The current folder and what is in it now (lowercased parsing names), taken before a context menu's New runs: the
/// listing's items (on the Desktop root these include This PC and the Public Desktop's files, which no read_dir sees),
/// plus the disk for a folder on a fixed drive, since a change notification may reload the listing with the new item
/// while the menu is still open. Not read on other drives: this runs on the UI thread before every background menu.
pub(crate) unsafe fn names_now(app: *mut App) -> Option<(String, HashSet<String>)> {
    let l = listing(app)?;
    let folder = l.folder.parsing_name.clone();
    let disk = ui::is_fixed_drive(&folder).then(|| std::fs::read_dir(&folder).ok()).flatten();
    let on_disk = disk
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok())
        .map(|e| e.path().to_string_lossy().into_owned());
    Some((
        folder,
        names_before(l.items.iter().map(|i| i.parsing_name()), on_disk),
    ))
}

/// The lowercased union of what the listing shows and what the disk holds.
fn names_before(
    listed: impl Iterator<Item = String>,
    on_disk: impl Iterator<Item = String>,
) -> HashSet<String> {
    listed.chain(on_disk).map(|n| n.to_lowercase()).collect()
}

/// The context menu's New has made an item in `before`'s folder (from `names_now`): rename and record it as the
/// toolbar's New does, at the next load.
pub(crate) unsafe fn new_item_made(app: *mut App, before: (String, HashSet<String>)) {
    (*app).new_item = Some(before);
    (*app).new_zip = None;
    SetTimer(Some((*app).hwnd), TIMER_REFRESH, 300, None);
}

/// Send to > Compressed folder has run on the selection: the shell writes the zip on its own thread, so the next
/// loads for a few seconds select and rename the first zip made from now on in the folder shown, as Explorer does.
/// No list of the folder is taken: that would slow every item menu in a big folder.
pub(crate) unsafe fn zip_expected(app: *mut App) {
    let Some(l) = listing(app) else { return };
    new_item_made(app, (l.folder.parsing_name.clone(), HashSet::new()));
    (*app).new_zip = Some(std::time::SystemTime::now());
}

const ZIP_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// Send to's zip armed at `armed` has not come by its time: a zip after that is somebody else's.
pub(crate) fn zip_overdue(armed: std::time::SystemTime) -> bool {
    armed.elapsed().map_or(true, |d| d > ZIP_WAIT)
}

/// The position of Send to's zip armed at `armed` among `names` (a load's parsing names), once it has come. The
/// folder window and both desktop views pick it with this.
pub(crate) fn sent_zip(names: &[String], armed: std::time::SystemTime) -> Option<usize> {
    added_items(names, &HashSet::new(), Some(armed), created_on_disk)
        .first()
        .copied()
}

fn created_on_disk(path: &str) -> Option<std::time::SystemTime> {
    std::fs::metadata(path).and_then(|m| m.created()).ok()
}
/// How much older than the arming the zip may be: the shell may create it before the menu call returns, and file
/// times are coarse.
const ZIP_SLACK: std::time::Duration = std::time::Duration::from_secs(2);

/// The positions of `names` (a load's parsing names) not in `before`; for Send to's zip armed at `zip`, that of the
/// newest `.zip` file `created` (a file's creation time) dates from then on: a download that landed a moment before
/// is older. A zip with no creation time is never taken.
fn added_items(
    names: &[String],
    before: &HashSet<String>,
    zip: Option<std::time::SystemTime>,
    created: impl Fn(&str) -> Option<std::time::SystemTime>,
) -> Vec<usize> {
    let Some(armed) = zip else {
        return names
            .iter()
            .enumerate()
            .filter(|(_, n)| !before.contains(&n.to_lowercase()))
            .map(|(i, _)| i)
            .collect();
    };
    let zips = names.iter().enumerate().filter(|(_, n)| n.to_lowercase().ends_with(".zip"));
    let newest = zips
        .filter_map(|(i, n)| created(n).filter(|c| *c + ZIP_SLACK >= armed).map(|c| (c, i)))
        .max_by_key(|(c, _)| *c);
    newest.map(|(_, i)| i).into_iter().collect()
}

/// After a load: the item New made has appeared, so select it and edit its name. New > Shortcut's stub is only
/// selected: its wizard, open now, names it.
/// `editing`: the user had a rename open when the load came (its new rows end that edit).
pub(crate) unsafe fn rename_new_item(app: *mut App, editing: bool) {
    let Some((folder, before)) = &(*app).new_item else {
        return;
    };
    let Some(l) = listing(app) else { return };
    if !l.folder.parsing_name.eq_ignore_ascii_case(folder) {
        return;
    }
    // The user's own rename is theirs: what New or Send to made does not take the keyboard from it.
    if editing {
        (*app).new_item = None;
        return;
    }
    let zip = (*app).new_zip;
    if zip.is_some_and(zip_overdue) {
        (*app).new_item = None;
        return;
    }
    let names: Vec<String> = l.items.iter().map(|it| it.parsing_name()).collect();
    let added = match zip {
        Some(armed) => sent_zip(&names, armed).into_iter().collect(),
        None => added_items(&names, before, None, created_on_disk),
    };
    // A New that made nothing must not stay armed: a later download would be renamed and claimed for undo. The zip
    // may not be written yet.
    let Some(&i) = added.first() else {
        if zip.is_none() {
            (*app).new_item = None;
        }
        return;
    };
    let path = l.items[i].parsing_name();
    let shortcut = path.to_lowercase().ends_with(".lnk");
    // Two new items: one is somebody else's (a download landing now), so undo must not claim either.
    if added.len() == 1 && !shortcut && zip.is_none() {
        (*app).undo.record(Op::created(vec![path]));
    }
    (*app).new_item = None;
    let list = (*app).list;
    let both = LIST_VIEW_ITEM_STATE_FLAGS(LVIS_SELECTED.0 | LVIS_FOCUSED.0);
    list::set_item_state(list, usize::MAX, LIST_VIEW_ITEM_STATE_FLAGS(0), both);
    list::set_item_state(list, i, both, both);
    SendMessageW(list, LVM_ENSUREVISIBLE, Some(WPARAM(i)), Some(LPARAM(0)));
    if !shortcut {
        list::begin_rename(app);
    }
}

const SORT_ASC: usize = 0x100;
const SORT_DESC: usize = 0x101;
const GROUP_NONE: usize = 0x103;
const FOLD_ALL: usize = 0x104;
const UNFOLD_ALL: usize = 0x105;
/// Group by the column at position `id - GROUP_BASE`.
const GROUP_BASE: usize = 0x200;
/// Filter by the column at position `id - FILTER_BASE`.
const FILTER_BASE: usize = 0x400;

/// Sort entries: the listing's columns (id = position + 1, the active one checked), then the direction, then
/// the grouping (none, or by a column; the sort stays).
/// (entries, checked); empty off a shell listing.
pub(crate) unsafe fn sort_entries(app: *mut App) -> (Vec<(usize, String)>, Vec<usize>) {
    // Home: its table's columns and the two directions; no groups.
    if IsWindowVisible((*app).home).as_bool() {
        let (cols, sort) = home::sort((*app).home);
        let mut entries: Vec<(usize, String)> =
            cols.into_iter().enumerate().map(|(i, t)| (i + 1, t)).collect();
        entries.extend([
            (0, String::new()),
            (SORT_ASC, tr("menu.sort.ascending").to_string()),
            (SORT_DESC, tr("menu.sort.descending").to_string()),
        ]);
        let checked = sort.map_or_else(Vec::new, |(c, desc)| {
            vec![c + 1, if desc { SORT_DESC } else { SORT_ASC }]
        });
        return (entries, checked);
    }
    // Search results: their four columns and the direction (the header sorts them too).
    if let Some(src @ Source::Search(s)) = source(app) {
        let mut entries: Vec<(usize, String)> =
            src.columns().into_iter().enumerate().map(|(i, c)| (i + 1, c.title)).collect();
        entries.extend([
            (0, String::new()),
            (SORT_ASC, tr("menu.sort.ascending").to_string()),
            (SORT_DESC, tr("menu.sort.descending").to_string()),
        ]);
        let (col, desc) = s.sort.unwrap_or((0, false));
        return (
            entries,
            vec![col + 1, if desc { SORT_DESC } else { SORT_ASC }],
        );
    }
    let Some(l) = listing(app) else {
        return (Vec::new(), Vec::new());
    };
    // Not sorted, grouped or filtered by: a column rexplorer works out itself (its values arrive later).
    let shell = |c: &&Column| !crate::own_cols::is_own(c.index);
    let mut entries: Vec<(usize, String)> = l
        .columns
        .iter()
        .enumerate()
        .filter(|(_, c)| shell(c))
        .map(|(i, c)| (i + 1, c.title.clone()))
        .collect();
    entries.extend([
        (0, String::new()),
        (SORT_ASC, tr("menu.sort.ascending").to_string()),
        (SORT_DESC, tr("menu.sort.descending").to_string()),
    ]);
    entries.extend([(0, String::new()), (GROUP_NONE, tr("menu.sort.no_groups").to_string())]);
    entries.extend(
        l.columns.iter().enumerate().filter(|(_, c)| shell(c)).map(|(p, c)| {
            (
                GROUP_BASE + p,
                trf("menu.sort.group_by", &[("column", &c.title)]),
            )
        }),
    );
    if !l.groups.is_empty() {
        entries.extend([
            (0, String::new()),
            (FOLD_ALL, tr("menu.sort.collapse_all").to_string()),
            (UNFOLD_ALL, tr("menu.sort.expand_all").to_string()),
        ]);
    }
    if nav::filterable(l) {
        entries.push((0, String::new()));
        entries.extend(
            l.columns.iter().enumerate().filter(|(_, c)| shell(c)).map(|(p, c)| {
                (
                    FILTER_BASE + p,
                    trf("menu.sort.filter_by", &[("column", &c.title)]),
                )
            }),
        );
    }
    let filtered = l
        .filters
        .iter()
        .filter_map(|f| l.columns.iter().position(|c| c.index == f.0))
        .map(|p| FILTER_BASE + p);
    let active = l.columns.iter().position(|c| c.index == l.sort_col).map(|i| i + 1);
    let checked = active
        .into_iter()
        .chain([
            if l.sort_desc { SORT_DESC } else { SORT_ASC },
            l.group
                .and_then(|g| l.columns.iter().position(|c| c.index == g))
                .map_or(GROUP_NONE, |p| GROUP_BASE + p),
        ])
        .chain(filtered)
        .collect();
    (entries, checked)
}

/// Header menu ids past every column's (1 + its shell index).
const COL_FIT_ONE: usize = 0x10001;
const COL_FIT_ALL: usize = 0x10002;
const COL_MORE: usize = 0x10003;

/// The header menu: Size column to fit (over a column), Size all columns to fit | the columns | More...
fn header_menu(columns: Vec<(usize, String)>, over_column: bool) -> Vec<(usize, String)> {
    let mut entries = Vec::new();
    if over_column {
        entries.push((COL_FIT_ONE, tr("menu.column.fit_one").to_string()));
    }
    entries.extend([(COL_FIT_ALL, tr("menu.column.fit_all").to_string()), (0, String::new())]);
    entries.extend(columns);
    entries.extend([(0, String::new()), (COL_MORE, tr("menu.column.more").to_string())]);
    entries
}

/// The columns the header menu lists: the folder's, then the shown ones it does not list (picked in "More...").
fn menu_pool(l: &nav::Listing) -> Vec<Column> {
    let mut all = l.folder.menu_columns();
    all.extend(crate::own_cols::offered(&l.folder.parsing_name));
    let beyond: Vec<Column> = l
        .columns
        .iter()
        .filter(|c| !all.iter().any(|a| a.index == c.index))
        .cloned()
        .collect();
    all.extend(beyond);
    all
}

/// The header position under screen point (x, y), None past the last column (or when the menu came from the keyboard).
unsafe fn header_position_at(app: *mut App, x: i32, y: i32) -> Option<usize> {
    use windows::Win32::UI::Controls::{
        HDHITTESTINFO,
        HDM_HITTEST,
        HHT_ONDIVIDER,
        HHT_ONDIVOPEN,
        HHT_ONHEADER,
    };
    if (x, y) == (-1, -1) {
        return None;
    }
    let header = HWND(SendMessageW((*app).list, LVM_GETHEADER, None, None).0 as *mut c_void);
    let mut ht = HDHITTESTINFO {
        pt: POINT { x, y },
        ..Default::default()
    };
    let _ = windows::Win32::Graphics::Gdi::ScreenToClient(header, &mut ht.pt);
    SendMessageW(
        header,
        HDM_HITTEST,
        None,
        Some(LPARAM(&mut ht as *mut _ as isize)),
    );
    if ht.flags.0 & (HHT_ONHEADER.0 | HHT_ONDIVIDER.0 | HHT_ONDIVOPEN.0) == 0 {
        return None;
    }
    usize::try_from(ht.iItem).ok()
}

/// Header right-click: size the column under the pointer or all of them to fit, the columns the folder offers (the
/// shown ones checked; a pick shows or hides that column), and "More..." for the rest.
pub(crate) unsafe fn column_menu(app: *mut App, x: i32, y: i32) {
    if cur(app).loading.is_some() {
        return;
    }
    let Some(l) = nav::listing(app) else { return };
    let over = header_position_at(app, x, y).filter(|&p| p < l.columns.len());
    let all = menu_pool(l);
    let columns: Vec<(usize, String)> = all
        .iter()
        .filter(|c| !c.title.is_empty())
        .map(|c| (1 + c.index as usize, c.title.clone()))
        .collect();
    let checked: Vec<usize> = l.columns.iter().map(|c| 1 + c.index as usize).collect();
    let folder = l.folder.parsing_name.clone();
    let picked = ui::popup(app, &header_menu(columns, over.is_some()), &checked, x, y);
    // The popup pumps messages: a navigation that finished meanwhile shows another folder, whose columns differ.
    let same = nav::listing(app).is_some_and(|l| l.folder.parsing_name == folder);
    match picked {
        0 => {}
        COL_FIT_ONE if same => list::fit_column(app, over),
        COL_FIT_ALL if same => list::fit_columns(app),
        COL_MORE if same => more_columns(app),
        n if same && n < COL_FIT_ONE => toggle_column(app, &all, n as u32 - 1),
        _ => {}
    }
}

/// The dialog's rows for the columns of `pool` (shell index, title): the shown ones first, then the rest, each by title.
fn details_rows(pool: &[(u32, String)], shown: &[u32]) -> Vec<(u32, String, bool)> {
    let mut rows: Vec<(u32, String, bool)> =
        pool.iter().map(|(i, t)| (*i, t.clone(), shown.contains(i))).collect();
    rows.sort_by_cached_key(|r| (!r.2, r.1.to_lowercase()));
    rows
}

/// The layout after the dialog: the columns of `base` that stay (Name always) with their order and widths, then the
/// newly checked ones in `picked` order at their default width.
fn layout_after(base: &[(u32, i32)], picked: &[u32]) -> Vec<(u32, i32)> {
    let mut out: Vec<(u32, i32)> =
        base.iter().copied().filter(|c| c.0 == 0 || picked.contains(&c.0)).collect();
    for &i in picked {
        if !out.iter().any(|c| c.0 == i) {
            out.push((i, 0));
        }
    }
    out
}

/// "More...": every column the folder names in the Choose Details dialog; OK applies all its changes at once.
pub(crate) unsafe fn more_columns(app: *mut App) {
    let Some(l) = nav::listing(app) else { return };
    let folder = l.folder.parsing_name.clone();
    // shortcut: asks the folder about up to 1000 columns on the UI thread; a slow namespace folder stalls the dialog's opening.
    let mut pool = l.folder.all_columns();
    pool.extend(crate::own_cols::offered(&folder));
    for c in &l.columns {
        if !pool.iter().any(|a| a.index == c.index) {
            pool.push(c.clone());
        }
    }
    let shown: Vec<u32> = l.columns.iter().map(|c| c.index).collect();
    let titled: Vec<(u32, String)> = pool.iter().map(|c| (c.index, c.title.clone())).collect();
    let rows: Vec<choose_details::Row> = details_rows(&titled, &shown)
        .into_iter()
        .map(|(index, title, checked)| choose_details::Row {
            index,
            title,
            checked,
        })
        .collect();
    let Some(picked) = choose_details::run((*app).hwnd, &(*app).theme, &rows) else {
        return;
    };
    // The dialog pumps messages: a navigation that finished meanwhile shows another folder.
    if !nav::listing(app).is_some_and(|l| l.folder.parsing_name == folder) {
        return;
    }
    let mut base = nav::header_layout(app);
    if base.is_empty() {
        base = shown.iter().map(|&i| (i, 0)).collect();
    }
    apply_columns(app, &pool, layout_after(&base, &picked));
}

/// Shows or hides shell column `index` on the active listing, keeping the widths and order the header has now.
unsafe fn toggle_column(app: *mut App, all: &[Column], index: u32) {
    let Some(l) = nav::listing(app) else { return };
    let mut base = nav::header_layout(app);
    if base.is_empty() {
        base = l.columns.iter().map(|c| (c.index, 0)).collect();
    }
    apply_columns(app, all, nav::toggled(&base, index));
}

/// Makes `layout` the active listing's columns, taken from `all`: widths and order as given, the sort, grouping and
/// filters of a column that goes dropped.
unsafe fn apply_columns(app: *mut App, all: &[Column], new: Vec<(u32, i32)>) {
    let available: Vec<u32> = all.iter().map(|c| c.index).collect();
    let cols: Vec<Column> = nav::chosen_columns(&available, &new)
        .into_iter()
        .filter_map(|i| all.iter().find(|c| c.index == i).cloned())
        .collect();
    let (mut resort, mut refilter) = (false, false);
    if let Some(source::Source::Shell(l)) = &mut cur(app).source {
        l.columns = cols;
        l.layout = new;
        // Rows hold cells sized for the old columns.
        l.cells.fill(Default::default());
        let shown = |i: u32| l.columns.iter().any(|c| c.index == i);
        if !shown(l.sort_col) {
            (l.sort_col, l.sort_desc) = (0, false);
            resort = true;
        }
        if l.group.is_some_and(|g| !shown(g)) {
            l.group = None;
            resort = true;
        }
        refilter = l.filters.iter().any(|f| !shown(f.0));
    }
    if let Some(s) = nav::source(app) {
        nav::set_columns(app, &s.columns());
    }
    nav::apply_layout(app);
    if refilter {
        // The held items come back, whichever filter left with its column.
        list::refilter(app, |l| {
            let shown: Vec<u32> = l.columns.iter().map(|c| c.index).collect();
            l.filters.retain(|f| shown.contains(&f.0));
        });
    } else if resort && let Some(l) = nav::listing(app) {
        list::sort_by(app, l.sort_col, l.sort_desc);
    }
    let _ = InvalidateRect(Some((*app).list), None, true);
    crate::own_cols::shown(app);
    nav::remember_folder(app);
}

/// Home's sort after Sort menu pick `id` over its `ncols` columns; a direction without a column sorts by name.
fn home_pick(id: usize, ncols: usize, sort: Option<(usize, bool)>) -> Option<(usize, bool)> {
    match id {
        SORT_ASC | SORT_DESC => Some((sort.map_or(0, |s| s.0), id == SORT_DESC)),
        n if (1..=ncols).contains(&n) => Some(home::next_sort(sort, n - 1, false)),
        _ => None,
    }
}

/// Applies a pick from `sort_entries`.
pub(crate) unsafe fn pick_sort(app: *mut App, id: usize) {
    let h = (*app).home;
    if IsWindowVisible(h).as_bool() {
        let (cols, sort) = home::sort(h);
        if let Some(picked) = home_pick(id, cols.len(), sort) {
            home::set_sort(h, Some(picked));
        }
        return;
    }
    if let Some(Source::Search(s)) = source(app) {
        let (col, desc) = s.sort.unwrap_or((0, false));
        match id {
            SORT_ASC | SORT_DESC => source::sort_search(app, col, id == SORT_DESC),
            // As the header does: a new column starts ascending, the size column biggest first.
            n if (1..=4).contains(&n) => {
                source::sort_search(app, n - 1, if n - 1 == col { !desc } else { n == 4 })
            }
            _ => {}
        }
        return;
    }
    let Some(l) = listing(app) else { return };
    let (cols, col, desc): (Vec<(u32, bool)>, u32, bool) = (
        l.columns.iter().map(|c| (c.index, c.descending_first())).collect(),
        l.sort_col,
        l.sort_desc,
    );
    match id {
        0 => {}
        SORT_ASC => list::sort_by(app, col, false),
        SORT_DESC => list::sort_by(app, col, true),
        FOLD_ALL | UNFOLD_ALL => list::fold_all(app, id == FOLD_ALL),
        id if id >= FILTER_BASE => list::filter_by(app, id - FILTER_BASE, anchor(app, CMD_SORT)),
        id if id == GROUP_NONE || id >= GROUP_BASE => {
            let Some(group) = (if id == GROUP_NONE {
                Some(None)
            } else {
                cols.get(id - GROUP_BASE).map(|c| Some(c.0))
            }) else {
                return;
            };
            if let Some(source::Source::Shell(l)) = &mut cur(app).source {
                l.group = group;
            }
            list::sort_by(app, col, desc);
        }
        n => {
            if let Some(&(c, first)) = cols.get(n - 1) {
                list::sort_by(app, c, if c == col { desc } else { first });
            }
        }
    }
}

/// Sort v on the command bar.
pub(crate) unsafe fn sort_menu(app: *mut App) {
    let (entries, checked) = sort_entries(app);
    if entries.is_empty() {
        return;
    }
    let (x, y) = anchor(app, CMD_SORT);
    pick_sort(app, ui::popup(app, &entries, &checked, x, y));
}

const SEARCH_HERE: usize = 1;
const SEARCH_ALL: usize = 2;
/// The Search options submenus' ids start here, one value per id after it (1-based).
const SEARCH_KIND: usize = 0x100;
const SEARCH_DATE: usize = 0x200;
const SEARCH_SIZE: usize = 0x300;

/// What the Search options submenus offer: the value typed into the box and the key of its name. Values the filters
/// already know; the sizes are Explorer's.
const KINDS: [(&str, &str); 5] = [
    ("folder", "menu.search.kind_folder"),
    ("picture", "menu.search.kind_picture"),
    ("document", "menu.search.kind_document"),
    ("music", "menu.search.kind_music"),
    ("video", "menu.search.kind_video"),
];
const DATES: [(&str, &str); 8] = [
    ("today", "menu.search.date_today"),
    ("yesterday", "menu.search.date_yesterday"),
    ("this week", "menu.search.date_this_week"),
    ("last week", "menu.search.date_last_week"),
    ("this month", "menu.search.date_this_month"),
    ("last month", "menu.search.date_last_month"),
    ("this year", "menu.search.date_this_year"),
    ("last year", "menu.search.date_last_year"),
];
const SIZES: [(&str, &str); 7] = [
    ("empty", "menu.search.size_empty"),
    ("tiny", "menu.search.size_tiny"),
    ("small", "menu.search.size_small"),
    ("medium", "menu.search.size_medium"),
    ("large", "menu.search.size_large"),
    ("huge", "menu.search.size_huge"),
    ("gigantic", "menu.search.size_gigantic"),
];

/// The Search options menu for a search of the folder alone (`shallow`) or of all below it, over the box's `text`: the
/// two scopes (one checked), then Kind, Date modified and Size with the value `text` already holds checked.
fn search_options(shallow: bool, text: &str) -> Vec<Entry> {
    let sub = |name: &str, family: Family, base: usize, values: &[(&str, &'static str)]| {
        let entries: Vec<(usize, String)> = values
            .iter()
            .enumerate()
            .map(|(i, (_, key))| (i + 1, tr(key).to_string()))
            .collect();
        let checked: Vec<usize> = values
            .iter()
            .enumerate()
            .filter(|(_, (v, _))| query::has_filter(text, family, v))
            .map(|(i, _)| i + 1)
            .collect();
        Entry::submenu(name, 0, &entries, &checked, base)
    };
    vec![
        Entry {
            checked: shallow,
            ..Entry::new(SEARCH_HERE, tr("menu.search.here"), 0)
        },
        Entry {
            checked: !shallow,
            ..Entry::new(SEARCH_ALL, tr("menu.search.all"), 0)
        },
        Entry::sep(),
        sub(tr("menu.search.kind"), Family::Kind, SEARCH_KIND, &KINDS),
        sub(tr("menu.search.date"), Family::Date, SEARCH_DATE, &DATES),
        sub(tr("menu.search.size"), Family::Size, SEARCH_SIZE, &SIZES),
    ]
}

/// The filter a Search options pick `id` stands for: its family and the value typed.
fn filter_of(id: usize) -> Option<(Family, &'static str)> {
    [
        (SEARCH_KIND, Family::Kind, &KINDS[..]),
        (SEARCH_DATE, Family::Date, &DATES[..]),
        (SEARCH_SIZE, Family::Size, &SIZES[..]),
    ]
    .into_iter()
    .find_map(|(base, family, values)| {
        id.checked_sub(base + 1).and_then(|k| values.get(k)).map(|(v, _)| (family, *v))
    })
}

/// The box's text after picking `value` of `family`: the filter put in place of an earlier one of its family, or taken
/// out when the text already holds it.
fn picked_text(text: &str, family: Family, value: &str) -> String {
    if query::has_filter(text, family, value) {
        query::without_filter(text, family)
    } else {
        query::with_filter(text, family, value)
    }
}

/// Search options v on the command bar (results only): the scope, and a kind, date or size put into the search box
/// and searched at once.
pub(crate) unsafe fn search_options_menu(app: *mut App) {
    let Some(Source::Search(s)) = source(app) else {
        return;
    };
    let entries = search_options(s.shallow, &window_text((*app).search));
    let needle = s.needle.clone();
    let (x, y) = anchor(app, CMD_SEARCH_OPTIONS);
    let picked = ui::pick_entries(app, &entries, x, y);
    // The menu pumps messages: the tab may have left its results (or another tab's search shows) meanwhile.
    if !matches!(source(app), Some(Source::Search(s)) if s.needle == needle) {
        return;
    }
    match picked {
        Some(id @ (SEARCH_HERE | SEARCH_ALL)) => source::set_scope(app, id == SEARCH_HERE),
        Some(id) => {
            let Some((family, value)) = filter_of(id) else {
                return;
            };
            let text = picked_text(&window_text((*app).search), family, value);
            set_text((*app).search, &text);
            // Nothing left to search for: the box's own change timer takes the tab back to its folder.
            if !text.is_empty() {
                source::start_search(app, (*app).active, &text, false);
            }
        }
        None => {}
    }
}

/// The View menu's list views, in Explorer's order, then Thumbnails (ours). The chords are the default ACCELS.
/// (command, name key, key hint); the hint is code so it survives translation.
const VIEW_MENU: [(u16, &str, &str); 9] = [
    (CMD_VIEW_XL, "menu.view.extra_large", "Ctrl+Shift+1"),
    (CMD_VIEW1 + 1, "menu.view.large", "Ctrl+Shift+2"),
    (CMD_VIEW_MEDIUM, "menu.view.medium", "Ctrl+Shift+3"),
    (CMD_VIEW_SMALL, "menu.view.small", "Ctrl+Shift+4"),
    (CMD_VIEW_LIST, "menu.view.list", "Ctrl+Shift+5"),
    (CMD_VIEW1, "menu.view.details", "Ctrl+Shift+6"),
    (CMD_VIEW_TILES, "menu.view.tiles", "Ctrl+Shift+7"),
    (CMD_VIEW_CONTENT, "menu.view.content", "Ctrl+Shift+8"),
    (CMD_VIEW1 + 2, "menu.view.thumbnails", ""),
];

/// View entries: the list views, then the panes, each checked when it is on. (entries, checked).
pub(crate) unsafe fn view_entries(app: *mut App) -> (Vec<(usize, String)>, Vec<usize>) {
    let s = &(*app).session;
    let mut entries: Vec<(usize, String)> = VIEW_MENU
        .iter()
        .map(|&(id, key, hint)| {
            (
                id as usize,
                if hint.is_empty() {
                    tr(key).to_string()
                } else {
                    ui::hinted(key, hint)
                },
            )
        })
        .collect();
    // The columns can be chosen without the mouse too, while Details shows a folder listing (header menu's More...).
    if (*app).views.view == crate::views::View::Details
        && nav::listing(app).is_some()
        && cur(app).loading.is_none()
    {
        entries.push((
            CMD_CHOOSE_DETAILS as usize,
            tr("menu.view.choose_details").to_string(),
        ));
    }
    entries.extend([
        (0, String::new()),
        (
            CMD_TOGGLE_SIDEBAR as usize,
            ui::hinted("menu.view.sidebar", "Ctrl+B"),
        ),
        (
            CMD_FOLDER_TREE as usize,
            tr("menu.view.folder_tree").to_string(),
        ),
        (
            CMD_TOGGLE_PREVIEW as usize,
            ui::hinted("menu.view.preview_pane", "Alt+P"),
        ),
        (
            CMD_TOGGLE_DETAILS as usize,
            ui::hinted("menu.view.details_pane", "Alt+Shift+P"),
        ),
        (
            CMD_DUAL_PANE as usize,
            ui::hinted("menu.view.dual_pane", "F9"),
        ),
        (0, String::new()),
        (CMD_COMPACT as usize, tr("menu.view.compact").to_string()),
        (0, String::new()),
        (
            CMD_ITEM_CHECKS as usize,
            tr("menu.view.item_checks").to_string(),
        ),
        (
            CMD_FILE_EXTS as usize,
            tr("menu.view.extensions").to_string(),
        ),
        (CMD_HIDDEN as usize, tr("menu.view.hidden").to_string()),
    ]);
    let mut checked = vec![(*app).views.view.command() as usize];
    if let Some(d) = crate::dual::on(app) {
        checked.push(CMD_DUAL_PANE as usize);
        // Compare and sync live with dual pane, as a menu entry cannot be greyed here.
        let differences = d.differences_only;
        let at = entries
            .iter()
            .position(|e| e.0 == CMD_DUAL_PANE as usize)
            .map_or(entries.len(), |p| p + 1);
        let dual = [
            (
                CMD_COMPARE as usize,
                ui::hinted("menu.view.compare", "Shift+F9"),
            ),
            (
                CMD_DIFFERENCES_ONLY as usize,
                ui::hinted("menu.view.differences_only", "Ctrl+Shift+F9"),
            ),
            (
                CMD_COMPARE_CONTENT as usize,
                tr("menu.view.compare_content").to_string(),
            ),
            (CMD_SYNC as usize, ui::hinted("menu.view.sync", "Ctrl+F9")),
            (
                CMD_WIDEN_PANE as usize,
                ui::hinted("menu.view.widen_pane", "Alt+F9"),
            ),
        ];
        entries.splice(at..at, dual);
        for (on, cmd) in [
            (crate::compare_view::showing(app), CMD_COMPARE),
            (differences, CMD_DIFFERENCES_ONLY),
            (s.compare_content, CMD_COMPARE_CONTENT),
        ] {
            if on {
                checked.push(cmd as usize);
            }
        }
    }
    for (on, cmd) in [
        (s.show_sidebar, CMD_TOGGLE_SIDEBAR),
        (s.show_tree, CMD_FOLDER_TREE),
        (s.show_preview, CMD_TOGGLE_PREVIEW),
        (s.show_details, CMD_TOGGLE_DETAILS),
    ] {
        if on {
            checked.push(cmd as usize);
        }
    }
    let p = &(*app).profile;
    for (on, cmd) in [
        (p.compact_view, CMD_COMPACT),
        (p.item_checkboxes, CMD_ITEM_CHECKS),
        (p.show_extensions, CMD_FILE_EXTS),
        (p.show_hidden, CMD_HIDDEN),
    ] {
        if on {
            checked.push(cmd as usize);
        }
    }
    (entries, checked)
}

/// Applies a pick from `view_entries`.
pub(crate) unsafe fn pick_view(app: *mut App, id: usize) {
    if id != 0 {
        on_command(app, id as u16);
    }
}

/// View v on the command bar.
pub(crate) unsafe fn view_menu(app: *mut App) {
    let (entries, checked) = view_entries(app);
    let (x, y) = anchor(app, CMD_VIEW_MENU);
    pick_view(app, ui::popup(app, &entries, &checked, x, y));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn home_sort_menu_picks() {
        assert_eq!(
            home_pick(SORT_DESC, 6, None),
            Some((0, true)),
            "a direction alone sorts by name"
        );
        assert_eq!(home_pick(SORT_ASC, 6, Some((2, true))), Some((2, false)));
        assert_eq!(
            home_pick(2, 6, None),
            Some((1, true)),
            "Date modified starts newest first"
        );
        assert_eq!(
            home_pick(2, 6, Some((1, false))),
            Some((1, false)),
            "the menu keeps the direction"
        );
        assert_eq!(
            (
                home_pick(7, 6, None),
                home_pick(0, 6, None),
                home_pick(GROUP_NONE, 6, None)
            ),
            (None, None, None)
        );
    }

    #[test]
    fn the_header_menu_sizes_columns_first_and_ends_with_more() {
        let cols = vec![(1, "Name".to_string()), (4, "Date".to_string())];
        let ids = |e: &[(usize, String)]| e.iter().map(|x| x.0).collect::<Vec<_>>();
        let over = header_menu(cols.clone(), true);
        assert_eq!(ids(&over), [COL_FIT_ONE, COL_FIT_ALL, 0, 1, 4, 0, COL_MORE]);
        assert_eq!(
            (over[0].1.as_str(), over[1].1.as_str(), over[6].1.as_str()),
            ("Size column to fit", "Size all columns to fit", "More...")
        );
        assert_eq!(
            ids(&header_menu(cols, false)),
            [COL_FIT_ALL, 0, 1, 4, 0, COL_MORE],
            "right of the last column: no single column to size"
        );
        // A column's id is 1 + its shell index, at most 1000 of them: none can be taken for a menu command.
        assert!(1 + 1000 < COL_FIT_ONE.min(COL_FIT_ALL).min(COL_MORE));
    }

    #[test]
    fn the_details_dialog_lists_the_shown_columns_first_each_by_title() {
        let pool: Vec<(u32, String)> =
            [(5, "Title"), (0, "Name"), (3, "date"), (9, "Authors"), (1, "Size")]
                .iter()
                .map(|&(i, t)| (i, t.to_string()))
                .collect();
        let rows = details_rows(&pool, &[0, 3, 1]);
        let got: Vec<(u32, &str, bool)> = rows.iter().map(|r| (r.0, r.1.as_str(), r.2)).collect();
        assert_eq!(
            got,
            [
                (3, "date", true),
                (0, "Name", true),
                (1, "Size", true),
                (9, "Authors", false),
                (5, "Title", false)
            ]
        );
    }

    #[test]
    fn the_dialog_keeps_what_stays_and_appends_what_is_new() {
        let base = [(0, 300), (3, 120), (1, 80)];
        // 3 is unchecked, 7 and 5 are new, Name is kept whatever the answer says.
        assert_eq!(
            layout_after(&base, &[1, 7, 5]),
            [(0, 300), (1, 80), (7, 0), (5, 0)]
        );
        assert_eq!(layout_after(&base, &[0, 3, 1]), base, "no change");
        assert_eq!(layout_after(&[], &[0, 2]), [(0, 0), (2, 0)]);
    }

    #[test]
    fn send_to_waits_for_a_new_zip_only() {
        let s = |v: &[&str]| v.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        let before: HashSet<String> =
            ["c:\\t\\a.txt", "c:\\t\\old.zip"].iter().map(|n| n.to_string()).collect();
        let armed = std::time::SystemTime::now();
        let secs = std::time::Duration::from_secs;
        // Creation times: the old zip from an hour ago, the temporary file and A.zip from after the arming, Just.zip
        // from a second before it (the shell made it before the menu call returned), Moved.zip with none.
        let created = |p: &str| match p {
            "C:\\t\\Old.zip" => Some(armed - secs(3600)),
            "C:\\t\\Just.zip" => Some(armed - secs(1)),
            "C:\\t\\Moved.zip" => None,
            _ => Some(armed + secs(1)),
        };
        // The shell's temporary file shows first: not a zip, so nothing yet, and the old zip never counts.
        assert!(
            added_items(
                &s(&["C:\\t\\a.txt", "C:\\t\\Old.zip", "C:\\t\\~tmp1A.tmp", "C:\\t\\Moved.zip"]),
                &before,
                Some(armed),
                created
            )
            .is_empty()
        );
        // Then the new zip next to the old one, in either order with the temporary file.
        assert_eq!(
            added_items(
                &s(&["C:\\t\\a.txt", "C:\\t\\A.zip", "C:\\t\\~tmp1A.tmp", "C:\\t\\Old.zip"]),
                &before,
                Some(armed),
                created
            ),
            [1]
        );
        assert_eq!(
            added_items(
                &s(&["C:\\t\\~tmp1A.tmp", "C:\\t\\Old.zip", "C:\\t\\A.zip"]),
                &before,
                Some(armed),
                created
            ),
            [2]
        );
        assert_eq!(
            added_items(
                &s(&["C:\\t\\Old.zip", "C:\\t\\Just.zip"]),
                &before,
                Some(armed),
                created
            ),
            [1]
        );
        // Two since the arming: the newer one is Send to's, wherever the list sorts it.
        assert_eq!(
            added_items(
                &s(&["C:\\t\\A.zip", "C:\\t\\Just.zip"]),
                &before,
                Some(armed),
                created
            ),
            [0]
        );
        assert_eq!(
            added_items(
                &s(&["C:\\t\\Just.zip", "C:\\t\\A.zip"]),
                &before,
                Some(armed),
                created
            ),
            [1]
        );
        // A zip made well before the arming is somebody else's.
        assert!(
            added_items(
                &s(&["C:\\t\\Just.zip"]),
                &before,
                Some(armed + secs(3)),
                created
            )
            .is_empty()
        );
        // New takes whatever appeared.
        assert_eq!(
            added_items(
                &s(&["C:\\t\\a.txt", "C:\\t\\New.txt"]),
                &before,
                None,
                created
            ),
            [1]
        );
    }

    #[test]
    fn sent_zip_reads_the_disk_and_expires() {
        let dir = std::env::temp_dir().join(format!("rexplorer-sent-zip-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let armed = std::time::SystemTime::now();
        let zip = dir.join("a.zip");
        std::fs::write(&zip, b"PK").unwrap();
        let names = vec![dir.join("a.txt").display().to_string(), zip.display().to_string()];
        let found = sent_zip(&names, armed);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(found, Some(1));
        assert!(!zip_overdue(armed));
        assert!(zip_overdue(armed - std::time::Duration::from_secs(6)));
    }

    #[test]
    fn new_item_is_told_apart_on_the_desktop_root() {
        let listed = [
            "::{20D04FE0-3AEA-1069-A2D8-08002B30309D}",
            "C:\\Users\\Public\\Desktop\\Edge.lnk",
            "C:\\Users\\u\\Desktop\\a.txt",
        ];
        // The stub landed before the menu returned, the listing has not reloaded yet: the disk sees it, the listing does not.
        let on_disk = ["c:\\users\\u\\desktop\\a.txt", "c:\\users\\u\\desktop\\stub.lnk"];
        let before = names_before(
            listed.iter().map(|s| s.to_string()),
            on_disk.iter().map(|s| s.to_string()),
        );
        let after = [
            listed[0],
            listed[1],
            listed[2],
            "C:\\Users\\u\\Desktop\\Stub.lnk",
            "C:\\Users\\u\\Desktop\\Nuevo documento.txt",
        ];
        let added: Vec<&str> =
            after.iter().copied().filter(|n| !before.contains(&n.to_lowercase())).collect();
        assert_eq!(added, ["C:\\Users\\u\\Desktop\\Nuevo documento.txt"]);
        // No disk read (a share): the listing alone still keeps This PC and the Public Desktop out.
        let before = names_before(listed.iter().map(|s| s.to_string()), std::iter::empty());
        assert_eq!(
            after.iter().filter(|n| !before.contains(&n.to_lowercase())).count(),
            2
        );
    }

    #[test]
    fn the_search_options_menu_checks_what_the_box_holds() {
        let e = search_options(false, "budget tipo:imagen date:last week size:>1kb");
        let names: Vec<&str> = e.iter().map(|x| x.text.as_str()).collect();
        assert_eq!(
            names,
            ["Current folder only", "All subfolders", "", "Kind", "Date modified", "Size"]
        );
        assert_eq!(
            (e[0].checked, e[1].checked),
            (false, true),
            "all subfolders is the default"
        );
        let checked = |i: usize| {
            e[i].sub
                .iter()
                .filter(|x| x.checked)
                .map(|x| x.text.as_str())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            (checked(3), checked(4), checked(5)),
            (vec!["Picture"], vec!["Last week"], Vec::<&str>::new()),
            "a Spanish key is the same filter; a range is no menu value"
        );
        assert!(search_options(true, "")[0].checked);
        // Every value is a menu entry, its id past the submenu's base.
        assert_eq!(
            (e[3].sub.len(), e[4].sub.len(), e[5].sub.len()),
            (KINDS.len(), DATES.len(), SIZES.len())
        );
        assert_eq!(e[4].sub[0].id, SEARCH_DATE + 1);
    }

    #[test]
    fn a_pick_is_a_filter_put_in_or_taken_out_of_the_box() {
        assert_eq!(filter_of(SEARCH_KIND + 2), Some((Family::Kind, "picture")));
        assert_eq!(
            filter_of(SEARCH_DATE + 8),
            Some((Family::Date, "last year"))
        );
        assert_eq!(filter_of(SEARCH_SIZE + 7), Some((Family::Size, "gigantic")));
        for id in [
            0,
            SEARCH_HERE,
            SEARCH_ALL,
            SEARCH_KIND,
            SEARCH_KIND + 6,
            SEARCH_DATE + 9,
            SEARCH_SIZE + 8,
            0x400,
        ] {
            assert_eq!(filter_of(id), None, "{id:#x}");
        }
        assert_eq!(
            picked_text("a kind:picture", Family::Kind, "video"),
            "a kind:video",
            "in place of the earlier one"
        );
        assert_eq!(
            picked_text("a kind:picture", Family::Kind, "picture"),
            "a",
            "the checked one goes"
        );
        assert_eq!(
            picked_text("a tipo:imagen", Family::Kind, "picture"),
            "a",
            "whatever its spelling"
        );
        assert_eq!(picked_text("", Family::Size, "tiny"), "size:tiny");
        assert_eq!(
            picked_text("size:tiny", Family::Size, "tiny"),
            "",
            "nothing is left: the search ends"
        );
    }

    #[test]
    fn view_menu_chords_match_accels() {
        let ids: Vec<u16> = VIEW_MENU.iter().map(|e| e.0).collect();
        assert_eq!(
            ids,
            [
                CMD_VIEW_XL,
                CMD_VIEW1 + 1,
                CMD_VIEW_MEDIUM,
                CMD_VIEW_SMALL,
                CMD_VIEW_LIST,
                CMD_VIEW1,
                CMD_VIEW_TILES,
                CMD_VIEW_CONTENT,
                CMD_VIEW1 + 2
            ]
        );
        for (id, label, hint) in VIEW_MENU {
            match hint.strip_prefix("Ctrl+Shift+") {
                Some(n) => {
                    let key = VK_0.0 + n.parse::<u16>().unwrap();
                    assert!(
                        ACCELS.iter().any(|a| a.fVirt.0 == FVIRTKEY.0 | FCONTROL.0 | FSHIFT.0
                            && a.key == key
                            && a.cmd == id),
                        "{label}"
                    );
                }
                None => assert!(
                    hint.is_empty() && label == "menu.view.thumbnails",
                    "{label}"
                ),
            }
        }
    }
}

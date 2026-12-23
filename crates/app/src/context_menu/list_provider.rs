//! Primary list/search provider. Only a semantically eligible action is exposed; rendering is independent
//! of the Shell provider. The collapsed route defers native menu handlers until requested.
use rexplorer_core::i18n::tr;
use rexplorer_core::settings::TerminalKind;

use crate::list::{
    MAX_TABS,
    OPEN_LOCATION,
    OPEN_TAB,
    OPEN_WINDOW,
    SORT_BASE,
    VIEW_BASE,
    bin_has_items,
    folder_targets,
    location_target,
    native_menu,
    open_location,
    runs_elevated,
    verb_on_selection,
};
use crate::nav::{self, listing, source};
use crate::source::Source;
use crate::ui::Entry;
use crate::*;

/// Distinguish Filebox's configured terminal from a separate Windows Shell
/// extension (which may also offer its own Open in Terminal command).
pub(crate) fn terminal_entry(kind: TerminalKind) -> Entry {
    let name = if kind == TerminalKind::Auto {
        rexplorer_core::PRODUCT_NAME
    } else {
        crate::terminal::name(kind)
    };
    Entry::new(
        CMD_TERMINAL as usize,
        &format!("{} ({name})", tr("tb.terminal")),
        0xE756,
    )
}

type PresentationMenu = (Vec<(usize, String)>, Vec<usize>);

/// The two independently gated contributions belong to the Filebox menu,
/// never to the toolbar. Providers must not even compute a hidden submenu.
fn presentation_items(
    view_enabled: bool,
    sort_enabled: bool,
    view: impl FnOnce() -> PresentationMenu,
    sort: impl FnOnce() -> PresentationMenu,
) -> Vec<(&'static str, Entry)> {
    let mut entries = Vec::new();
    if view_enabled {
        let (items, checked) = view();
        if !items.is_empty() {
            entries.push((
                "dynamic.view",
                Entry::submenu(tr("menu.list.view"), 0xE8A9, &items, &checked, VIEW_BASE),
            ));
        }
    }
    if sort_enabled {
        let (items, checked) = sort();
        if !items.is_empty() {
            entries.push((
                "dynamic.sort",
                Entry::submenu(tr("menu.list.sort_by"), 0xE8CB, &items, &checked, SORT_BASE),
            ));
        }
    }
    entries
}

/// Shared by the Filebox-first and combined/native list background routes.
pub(crate) unsafe fn presentation_entries(app: *mut App) -> Vec<(&'static str, Entry)> {
    let view = (*app).profile.context_menu_view;
    let sort = (*app).profile.context_menu_sort;
    presentation_items(
        view,
        sort,
        || commands::view_entries(app),
        || commands::sort_entries(app),
    )
}

/// Both presentation modes use the same semantic context identifiers.
pub(crate) fn menu_context(
    home: bool,
    search: bool,
    on_item: bool,
    all_folders: bool,
    count: usize,
) -> &'static str {
    if home {
        "context.home"
    } else if search {
        if on_item {
            "context.search"
        } else {
            "context.search.background"
        }
    } else if !on_item {
        "context.folder.background"
    } else {
        match (all_folders, count == 1) {
            (true, true) => "context.folder.single",
            (true, false) => "context.folder.multi",
            (false, true) => "context.file.single",
            (false, false) => "context.file.multi",
        }
    }
}

/// Classify the preset independently of whether a particular provider can
/// open a folder. Both modes use the same cheap enumeration facts.
pub(crate) unsafe fn selected_folders(
    app: *mut App,
    on_item: bool,
    rows: &[usize],
    home: bool,
    home_has_openable_folders: bool,
) -> bool {
    on_item
        && !rows.is_empty()
        && rows.len() <= 64
        && match source(app) {
            Some(Source::Shell(l)) if !home => {
                rows.iter().all(|&i| l.cached_folder(i) == Some(true))
            }
            Some(Source::Search(s)) => {
                rows.iter().all(|&i| s.rows.get(i).is_some_and(|r| r.is_folder))
            }
            Some(Source::Shell(_)) => home_has_openable_folders,
            _ => false,
        }
}

/// Background targets the opened folder, never an accidentally retained selection.
pub(crate) unsafe fn pin_background(app: *mut App, snapshot: &crate::context_menu::Snapshot) {
    let folder = listing(app).map(|l| l.folder.pidl.clone());
    let menu = folder.and_then(|pidl| {
        let (parent, item) = ShellFolder::split_pidl(&pidl)?;
        ContextMenu::for_items(&parent, &[&item], (*app).hwnd).ok()
    });
    if let Some(m) = menu
        && snapshot.current(app)
        && m.invoke_verb((*app).hwnd, "pintohome", false).is_ok()
    {
        panes::sidebar_changed(app);
    }
}

/// Filebox-first: the popup is drawn from eligible actions, not from a shell handler's HMENU.
/// Shell COM context menu creation is deferred to an explicit Windows menu action.
pub(crate) unsafe fn filebox_menu(
    app: *mut App,
    on_item: bool,
    pt: POINT,
    snapshot: &crate::context_menu::Snapshot,
) {
    const WINDOWS: usize = 0x3010;
    let rows = snapshot.indices();
    let home = listing(app).is_some_and(nav::is_home);
    let search = matches!(source(app), Some(Source::Search(_)));
    let local = listing(app).is_some_and(|l| {
        !nav::is_home(l)
            && ui::is_fs_path(&l.folder.parsing_name)
            && !rexplorer_core::menu::in_recycle_bin(&l.folder.parsing_name)
    });
    // The normal filesystem provider consumes the listing's enumeration-time kind facts.
    // Home shortcuts have no such summary; only that special case reads the selected rows now.
    let home_opens = if home && on_item {
        folder_targets(app, &rows)
    } else {
        Vec::new()
    };
    if !snapshot.current(app) {
        return;
    }
    let all_folders = selected_folders(app, on_item, &rows, home, !home_opens.is_empty());
    let has_files = local
        && listing(app).is_some_and(|l| rows.iter().any(|&i| l.cached_folder(i) == Some(false)));
    let context = menu_context(home, search, on_item, all_folders, rows.len());
    let mut entries: Vec<(&'static str, Entry)> = Vec::new();
    let entry = |id: u16, key, icon| Entry::new(id as usize, tr(key), icon);
    if on_item {
        if rows.len() == 1 {
            entries.push(("cmd.enter", entry(CMD_ENTER, "tb.action_open", 0xE8E5)));
        }
        if all_folders {
            entries.push((
                "cmd.open_tab",
                Entry::new(OPEN_TAB, tr("side.open_tab"), 0xE8A7),
            ));
            if rows.len() == 1 {
                entries.push((
                    "cmd.new_window",
                    Entry::new(OPEN_WINDOW, tr("side.open_window"), 0xE8A7),
                ));
            }
        }
        if search || home {
            // The selected item's location is resolved only when this action is chosen.
            if rows.len() == 1 && (search || !all_folders) {
                entries.push((
                    "cmd.open_location",
                    Entry::new(OPEN_LOCATION, tr("menu.list.open_location"), 0xE7B7),
                ));
            }
        }
        entries.push(("-", Entry::sep()));
        entries.push(("cmd.copy", entry(CMD_COPY, "tb.copy", 0xE8C8)));
        // Unknown virtual shell entries keep their provider's own capabilities in the Windows menu;
        // don't pretend every device/namespace is a writable file system.
        if local || search {
            if local {
                entries.push(("cmd.cut", entry(CMD_CUT, "tb.cut", 0xE8C6)));
            }
            if snapshot.one().is_some() && snapshot.focused_selected() {
                entries.push(("cmd.rename", entry(CMD_RENAME, "tb.rename", 0xE8AC)));
            } else if rows.len() > 1 {
                entries.push((
                    "cmd.rename_several",
                    entry(CMD_RENAME_SEVERAL, "menu.list.rename_several", 0xE8AC),
                ));
            }
            entries.push(("cmd.delete", entry(CMD_DELETE, "tb.delete", 0xE74D)));
            entries.push((
                "cmd.copy_path",
                entry(CMD_COPY_PATH, "menu.list.copy_path", 0xE8C8),
            ));
            if has_files {
                entries.push((
                    "cmd.copy_sha256",
                    entry(CMD_COPY_SHA256, "menu.list.copy_sha256", 0xE8C8),
                ));
            }
            entries.push(("cmd.tags", entry(CMD_TAGS, "menu.list.tags", 0xE8EC)));
            entries.push((
                "cmd.remove_tags",
                entry(CMD_REMOVE_TAGS, "menu.list.remove_tags", 0xE894),
            ));
            if snapshot.has_other()
                && dual::other_tab(app).and_then(|t| nav::listing_of(app, t)).is_some_and(|l| {
                    !nav::is_home(l)
                        && ui::is_fs_path(&l.folder.parsing_name)
                        && !rexplorer_core::menu::in_recycle_bin(&l.folder.parsing_name)
                })
            {
                entries.push((
                    "cmd.copy_to_other",
                    entry(CMD_COPY_TO_OTHER, "menu.more.copy_to_other", 0xE8B0),
                ));
                entries.push((
                    "cmd.move_to_other",
                    entry(CMD_MOVE_TO_OTHER, "menu.more.move_to_other", 0xE8AB),
                ));
            }
        }
        if local && all_folders {
            entries.push(("cmd.pin", entry(CMD_PIN, "menu.more.pin_home", 0xE718)));
        }
        if local
            && let Some(i) = snapshot.one()
            && listing(app)
                .and_then(|l| l.items.get(i))
                .cloned()
                .is_some_and(|it| runs_elevated(&it.file_name()))
        {
            entries.push((
                "cmd.run_as_admin",
                entry(CMD_RUN_AS, "menu.list.run_as_admin", 0xEA18),
            ));
        }
        if home && all_folders {
            // Home's pinned state changes a shortcut, not the underlying file.
            let pinned = listing(app).and_then(|l| l.home.as_ref()).is_some_and(|page| {
                home_opens
                    .iter()
                    .any(|p| page.tiles.iter().any(|t| t.pinned && t.key.eq_ignore_ascii_case(p)))
            });
            let (key, label, id) = if pinned {
                ("cmd.unpin", "menu.list.unpin_home", 0x3011)
            } else {
                ("cmd.pin", "menu.more.pin_home", 0x3012)
            };
            let glyph = if id == 0x3011 { 0xE77A } else { 0xE718 };
            entries.push((key, Entry::new(id, tr(label), glyph)));
        }
        entries.push(("-", Entry::sep()));
        entries.push((
            "cmd.properties",
            entry(CMD_PROPERTIES, "menu.more.properties", 0xE946),
        ));
    } else {
        entries.extend(presentation_entries(app));
        entries.push(("-", Entry::sep()));
        if local {
            entries.push((
                "cmd.new_folder",
                entry(CMD_NEW_FOLDER, "menu.new.folder", 0xE8F4),
            ));
            let clipboard = commands::clipboard_has_files();
            entries.push((
                "cmd.paste",
                entry(CMD_PASTE, "menu.list.paste", 0xE77F).enabled(clipboard),
            ));
            entries.push((
                "cmd.paste_shortcut",
                entry(CMD_PASTE_SHORTCUT, "menu.list.paste_shortcut", 0xE77F).enabled(clipboard),
            ));
            entries.push(("cmd.pin", entry(CMD_PIN, "menu.more.pin_home", 0xE718)));
            entries.push(("cmd.terminal", terminal_entry((*app).profile.terminal)));
        }
        if bin_has_items(app) {
            entries.push((
                "cmd.restore_all",
                entry(CMD_RESTORE_ALL, "menu.more.restore_all", 0xE777),
            ));
        }
        entries.push((
            "cmd.refresh",
            entry(CMD_REFRESH, "menu.list.refresh", 0xE72C),
        ));
    }
    if on_item || listing(app).is_some() || search {
        entries.push(("-", Entry::sep()));
        entries.push((
            "cmd.windows_menu",
            Entry::new(WINDOWS, tr("menu.list.windows_menu"), 0xE712),
        ));
    }
    let own = crate::context_menu::arrange(context, entries);
    if !snapshot.current(app) {
        return;
    }
    let Some(id) = ui::pick_entries(app, &own, pt.x, pt.y) else {
        return;
    };
    // Gate the context again after the popup loop before dispatching a selection-based action.
    if !dual::command_gate(app, false) || !snapshot.current(app) {
        let _ = MessageBeep(MB_OK);
        return;
    }
    match id {
        WINDOWS => native_menu(app, on_item, pt, snapshot, false),
        0x3011 | 0x3012 => {
            verb_on_selection(
                app,
                if id == 0x3011 {
                    "unpinfromhome"
                } else {
                    "pintohome"
                },
                false,
            );
            panes::sidebar_changed(app);
            SetTimer(Some((*app).hwnd), TIMER_REFRESH, 300, None);
        }
        OPEN_TAB => {
            let opens = folder_targets(app, &rows);
            if !snapshot.current(app) {
                return;
            }
            for p in opens.into_iter().take(MAX_TABS) {
                nav::new_tab(app, nav::Target::Name(p), false, None);
            }
        }
        OPEN_WINDOW => {
            let opens = folder_targets(app, &rows);
            if snapshot.current(app)
                && let [p] = &opens[..]
            {
                instance::open_new_window(p);
            }
        }
        OPEN_LOCATION => {
            let location = location_target(app, &rows, home);
            if snapshot.current(app)
                && let Some(path) = location
            {
                open_location(app, &path);
            }
        }
        id if id >= SORT_BASE => commands::pick_sort(app, id - SORT_BASE),
        id if id >= VIEW_BASE => commands::pick_view(app, id - VIEW_BASE),
        id if id == CMD_ENTER as usize => {
            if let Some(i) = snapshot.one() {
                source::activate(app, i);
            }
        }
        id if id == CMD_DELETE as usize => verb_on_selection(app, "delete", false),
        id if id == CMD_PASTE as usize || id == CMD_PASTE_SHORTCUT as usize => {
            if snapshot.clipboard_current() && commands::clipboard_has_files() {
                on_command(app, id as u16);
            } else {
                let _ = MessageBeep(MB_OK);
            }
        }
        id if id == CMD_PIN as usize && !on_item => pin_background(app, snapshot),
        id => on_command(app, id as u16),
    }
}

#[cfg(test)]
mod presentation_tests {
    use super::*;

    #[test]
    fn toggles_independently_gate_real_background_menu_contributions() {
        for view in [false, true] {
            for sort in [false, true] {
                let produce = || (vec![(1, "sample".into())], vec![1]);
                let entries = presentation_items(
                    view,
                    sort,
                    || {
                        assert!(view, "hidden View must not be computed");
                        produce()
                    },
                    || {
                        assert!(sort, "hidden Sort must not be computed");
                        produce()
                    },
                );
                assert_eq!(entries.iter().any(|(id, _)| *id == "dynamic.view"), view);
                assert_eq!(entries.iter().any(|(id, _)| *id == "dynamic.sort"), sort);
                for (id, entry) in &entries {
                    assert_eq!(
                        entry.sub[0].id,
                        if *id == "dynamic.view" {
                            VIEW_BASE + 1
                        } else {
                            SORT_BASE + 1
                        }
                    );
                    assert!(entry.sub[0].checked);
                }
            }
        }
        assert!(presentation_items(true, true, Default::default, Default::default).is_empty());
    }
}

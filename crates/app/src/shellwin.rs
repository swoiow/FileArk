//! "Show in folder" from other programs: the window's side of `core::shell_windows`. The window's entry in the shell's
//! window list follows the active tab's folder; the item a program asks for arrives as WM_SHOW_ITEM and is selected
//! here, on the window's thread.

use std::cell::RefCell;

use rexplorer_core::shell_windows::{Place, Registrar, same_place};
use windows::Win32::UI::Shell::{
    ILCombine,
    SHGetNameFromIDList,
    SIGDN_DESKTOPABSOLUTEPARSING,
    SVSI_DESELECTOTHERS,
    SVSI_ENSUREVISIBLE,
    SVSI_FOCUSED,
    SVSI_SELECT,
};

use super::*;
use crate::nav::{Listing, is_home};

/// A program asked to show an item: (folder the entry was at, the item as one ID in it or None, SVSI_* flags).
pub(crate) const WM_SHOW_ITEM: u32 = WM_APP + 19;
pub(crate) static SHOW_ITEM: mailbox::Mailbox<(Pidl, Option<Pidl>, u32)> = mailbox::Mailbox::new();

thread_local! {
    static REG: RefCell<Option<Registrar>> = const { RefCell::new(None) };
}

/// Starts the window's entry thread; the entry itself waits for the first place shown.
pub(crate) fn start(hwnd: HWND) {
    let h = hwnd.0 as isize;
    let reg = Registrar::start(
        hwnd,
        std::sync::Arc::new(move |folder, item, flags| {
            let _ = SHOW_ITEM.post(h, WM_SHOW_ITEM, (folder, item, flags));
        }),
    );
    REG.with(|r| *r.borrow_mut() = Some(reg));
}

/// Revokes the entry (the window is closing); waits at most 2 s for explorer.exe.
pub(crate) fn stop() {
    if let Some(reg) = REG.with(|r| r.borrow_mut().take())
        && !reg.stop(Duration::from_secs(2))
    {
        crash::log("exit: the shell's window list did not answer in 2 s");
    }
}

/// Whether a place gets an entry: a shell folder, not Home or Quick Access, not FTP (the shell's view of it is not
/// what the tab shows). Archives opened inside the app, search results and the embedded view have none.
fn has_entry(shell_listing: bool, home: bool, parsing: &str) -> bool {
    shell_listing && !home && !crate::connect::is_ftp(parsing)
}

/// The active tab's place for the entry, after a load landed or another tab became active.
pub(crate) unsafe fn follow(app: *mut App) {
    let place = match nav::source(app) {
        Some(Source::Shell(l)) if has_entry(true, is_home(l), &l.folder.parsing_name) => {
            Some(Place {
                folder: l.folder.pidl.clone(),
                name: l.folder.name.clone(),
            })
        }
        _ => None,
    };
    REG.with(|r| {
        if let Some(reg) = r.borrow().as_ref() {
            reg.show(place);
        }
    });
}

/// WM_SHOW_ITEM: selects and reveals the item in the tab showing that folder. The first item of a request clears the
/// selection (SVSI_DESELECTOTHERS), so several end up selected together. An item the listing does not hold yet (a
/// file just written) is selected when the reload it triggers lands.
pub(crate) unsafe fn on_show_item(app: *mut App, (folder, item, flags): (Pidl, Option<Pidl>, u32)) {
    let at = |t: &Tab| matches!(&t.source, Some(Source::Shell(l)) if same_place(&l.folder.pidl, &folder));
    let tabs = &(*app).tabs;
    let Some(t) = Some((*app).active)
        .filter(|&a| tabs.get(a).is_some_and(at))
        .or_else(|| tabs.iter().position(at))
    else {
        return;
    };
    nav::switch_tab(app, t);
    let list = (*app).list;
    // A rename being typed would be saved half done when the list takes the focus below: another program must not do that.
    // Forgotten first, as in `nav::refresh`: the cancel still ends the edit with its text.
    if SendMessageW(list, LVM_GETEDITCONTROL, None, None).0 != 0 {
        (*app).renaming = None;
        SendMessageW(list, LVM_CANCELEDITLABEL, None, None);
    }
    if flags & SVSI_DESELECTOTHERS.0 as u32 != 0 {
        list::set_item_state(
            list,
            usize::MAX,
            LIST_VIEW_ITEM_STATE_FLAGS(0),
            LVIS_SELECTED,
        );
        cur(app).select_after.clear();
    }
    if let Some(item) = item {
        // The name is only compared with the listing's own items: nothing is opened or parsed from it.
        let full = ILCombine(Some(folder.as_ptr()), Some(item.as_ptr()));
        if full.is_null() {
            return;
        }
        let full = Pidl::from_raw(full);
        let name = SHGetNameFromIDList(full.as_ptr(), SIGDN_DESKTOPABSOLUTEPARSING)
            .map(|s| rexplorer_core::com::take_cotaskmem_string(s))
            .unwrap_or_default();
        let find = |items: &[ShellItem]| {
            nav::selection_matches(
                std::slice::from_ref(&name),
                items.iter().map(|i| i.parsing_name()),
            )
            .first()
            .copied()
        };
        let mut row = nav::listing(app).and_then(|l: &Listing| find(&l.items));
        // Held back by a column filter: the file asked for is worth more than the filter.
        if row.is_none() && nav::listing(app).is_some_and(|l| find(&l.held).is_some()) {
            list::refilter(app, |l| l.filters.clear());
            row = nav::listing(app).and_then(|l| find(&l.items));
        }
        match row {
            Some(i) => {
                // A row of a folded group cannot be selected nor seen.
                if let Some(g) = nav::listing(app).filter(|l| l.is_folded(i)).and_then(|l| {
                    (0..l.groups.len())
                        .find(|&g| list::group_span(&l.groups, l.items.len(), g).contains(&i))
                }) {
                    list::set_folded(app, g, false);
                }
                let select = if flags & SVSI_SELECT.0 as u32 != 0 {
                    LVIS_SELECTED
                } else {
                    LIST_VIEW_ITEM_STATE_FLAGS(0)
                };
                list::set_item_state(list, i, select, LVIS_SELECTED);
                if flags & SVSI_FOCUSED.0 as u32 != 0 {
                    list::set_item_state(list, i, LVIS_FOCUSED, LVIS_FOCUSED);
                    SendMessageW(list, LVM_SETSELECTIONMARK, None, Some(LPARAM(i as isize)));
                }
                if flags & SVSI_ENSUREVISIBLE.0 as u32 != 0 {
                    SendMessageW(list, LVM_ENSUREVISIBLE, Some(WPARAM(i)), Some(LPARAM(0)));
                }
            }
            None if !name.is_empty() => {
                let tab = cur(app);
                tab.select_after.push(name);
                // A load in flight lands with it; else the listing is older than the file.
                if tab.pending == 0 {
                    nav::refresh(app);
                }
            }
            None => {}
        }
    }
    let hwnd = (*app).hwnd;
    if IsIconic(hwnd).as_bool() {
        let _ = ShowWindow(hwnd, SW_RESTORE);
    }
    // Windows decides: the program that asked is in front and may hand it over; else the taskbar button flashes.
    let _ = SetForegroundWindow(hwnd);
    let _ = SetFocus(Some(list));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_shell_folders_other_than_home_and_ftp_get_an_entry() {
        assert!(has_entry(true, false, r"C:\Users"));
        assert!(
            has_entry(true, false, "::{20D04FE0-3AEA-1069-A2D8-08002B30309D}"),
            "This PC"
        );
        assert!(!has_entry(true, true, nav::HOME), "Home");
        assert!(!has_entry(true, false, "ftp://example.org/pub"));
        // Search results, an archive opened inside the app, the embedded view, no place yet.
        assert!(!has_entry(false, false, r"C:\Users"));
    }
}

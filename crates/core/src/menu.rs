use std::cell::RefCell;
use std::path::Path;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::DeleteObject;
use windows::Win32::System::Com::{IDataObject, IPersist};
use windows::Win32::UI::Controls::{DRAWITEMSTRUCT, MEASUREITEMSTRUCT, ODT_MENU};
use windows::Win32::UI::Shell::{
    BHID_DataObject,
    CMF_CANRENAME,
    CMF_DEFAULTONLY,
    CMF_EXPLORE,
    CMF_EXTENDEDVERBS,
    CMF_NORMAL,
    CMF_OPTIMIZEFORINVOKE,
    CMIC_MASK_PTINVOKE,
    CMIC_MASK_SHIFT_DOWN,
    CMINVOKECOMMANDINFO,
    CMINVOKECOMMANDINFOEX,
    FOLDERID_Desktop,
    GCS_VERBW,
    IContextMenu,
    IContextMenu2,
    IContextMenu3,
    ILCombine,
    KF_FLAG_DEFAULT,
    SEE_MASK_NOASYNC,
    SEE_MASK_UNICODE,
    SHCreateShellItemArrayFromIDLists,
    SHGetDesktopFolder,
    SHGetKnownFolderPath,
    SHMultiFileProperties,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreatePopupMenu,
    DeleteMenu,
    DestroyMenu,
    GET_MENU_DEFAULT_ITEM_FLAGS,
    GMDI_GOINTOPOPUPS,
    GetMenuDefaultItem,
    GetMenuItemCount,
    GetMenuItemID,
    GetMenuItemInfoW,
    GetMenuStringW,
    GetSubMenu,
    HMENU,
    InsertMenuItemW,
    InsertMenuW,
    MENUITEMINFOW,
    MF_BYCOMMAND,
    MF_BYPOSITION,
    MF_POPUP,
    MF_STRING,
    MFT_SEPARATOR,
    MFT_STRING,
    MIIM_BITMAP,
    MIIM_FTYPE,
    MIIM_ID,
    MIIM_STRING,
    SW_SHOWNORMAL,
    TPM_LAYOUTRTL,
    TPM_NOANIMATION,
    TPM_RETURNCMD,
    TPM_RIGHTBUTTON,
    TrackPopupMenuEx,
    WM_DRAWITEM,
    WM_INITMENUPOPUP,
    WM_MEASUREITEM,
    WM_MENUCHAR,
};
use windows::core::{HSTRING, Interface, PCSTR, PCWSTR, PSTR, PWSTR, Result};

use crate::com::{Pidl, take_cotaskmem_string};
use crate::folder::ShellFolder;
use crate::item::ShellItem;
use crate::packaged::{self, Target};

const ID_FIRST: u32 = 1;
// Below the packaged commands' ids (PACKAGED_FIRST..OWN_FIRST); the shell never gets more than this many.
const ID_LAST: u32 = 0x6FFF;
const PACKAGED_FIRST: u32 = 0x7000;
/// The "Compress to" submenu's subcommands take ids from here (at most `COMPRESS_MAX`), above the packaged commands'.
const COMPRESS_FIRST: u32 = 0x7F00;
const COMPRESS_MAX: usize = 16;
/// The caller's own entries (`show_in`) take ids from here, above the shell's range.
pub const OWN_FIRST: u32 = 0x8000;

/// What the user picked from a shown menu.
pub enum Picked {
    /// The shell handled it (open, copy, delete, properties, third-party verbs...); carries the canonical verb, empty
    /// when the handler has none.
    Invoked(String),
    /// Rename is the one verb the view must perform itself.
    Rename,
    /// Delete, not run yet: the view runs it (to record it for undo).
    Delete,
    /// An entry of the New submenu, already run: the view renames and records what appears.
    New,
    /// Send to's zip entry, already run: the shell writes the zip after this returns, the view renames it when it appears.
    SentToZip,
    Cancelled,
    /// One of the caller's own entries of a `show_in` menu: its id minus `OWN_FIRST`.
    Own(usize),
}

/// The shell context menu for a selection or for the folder background.
pub struct ContextMenu {
    menu: IContextMenu,
    hmenu: HMENU,
    menu2: Option<IContextMenu2>,
    menu3: Option<IContextMenu3>,
    routing: RefCell<Option<MenuRouting>>,
    built: Built,
    /// Absolute PIDLs of items from several folders (`for_scattered`), else empty: the desktop's menu over them
    /// does nothing for Properties, so that verb goes to SHMultiFileProperties.
    scattered: Vec<Pidl>,
    /// Canonical verbs of shell entries `show_in` leaves out (the caller shows its own entry for them).
    hidden: Vec<&'static str>,
    /// The caller's entries (id, text) placed right after the shell's Open, in this order, else first among the shell's.
    after_open: Vec<(usize, String)>,
}

/// Only the Shell's own popup handles receive its submenu protocol.
/// The top-level menu is shared, so remember the Shell roots before the
/// app inserts packaged/compress commands or desktop-specific entries.
struct MenuRouting {
    root: HMENU,
    shell_roots: Vec<HMENU>,
}

fn popup_children(menu: HMENU) -> Vec<HMENU> {
    unsafe {
        (0..GetMenuItemCount(Some(menu)))
            .map(|i| GetSubMenu(menu, i))
            .filter(|m| !m.is_invalid())
            .collect()
    }
}

impl MenuRouting {
    fn capture(root: HMENU, caller_popups: &[HMENU]) -> Self {
        Self {
            root,
            shell_roots: popup_children(root)
                .into_iter()
                .filter(|m| !caller_popups.contains(m))
                .collect(),
        }
    }

    fn observe_root_changes(&mut self, before: &[HMENU]) {
        let current = popup_children(self.root);
        self.shell_roots.retain(|m| current.contains(m));
        for m in current {
            // Only children introduced during the actual Shell callback
            // qualify. Filebox submenus added earlier are still excluded.
            if !before.contains(&m) && !self.shell_roots.contains(&m) {
                self.shell_roots.push(m);
            }
        }
    }

    fn owns_popup(&self, menu: HMENU) -> bool {
        if menu.is_invalid() {
            return false;
        }
        if menu == self.root {
            return true;
        }
        // Traverse actual descendants at dispatch time: Shell extensions
        // may lazily add nested submenus in WM_INITMENUPOPUP.
        let mut pending: Vec<_> = popup_children(self.root)
            .into_iter()
            .filter(|m| self.shell_roots.contains(m))
            .collect();
        let mut seen = Vec::new();
        while let Some(popup) = pending.pop() {
            if popup == menu {
                return true;
            }
            if !seen.contains(&popup) {
                seen.push(popup);
                pending.extend(popup_children(popup));
            }
        }
        false
    }

    unsafe fn forwards(&self, msg: u32, wparam: WPARAM, lparam: LPARAM) -> bool {
        match msg {
            WM_INITMENUPOPUP => {
                // HIWORD(lParam) is nonzero for the window's system menu.
                (lparam.0 as usize >> 16) & 0xffff == 0
                    && self.owns_popup(HMENU(wparam.0 as *mut _))
            }
            WM_MENUCHAR => self.owns_popup(HMENU(lparam.0 as *mut _)),
            // A control can have id 0. Verify CtlType too; DRAWITEMSTRUCT's
            // hwndItem is the containing menu handle when CtlType is ODT_MENU.
            WM_DRAWITEM if wparam.0 == 0 && lparam.0 != 0 => {
                // SAFETY: the caller forwards the live WndProc notification synchronously.
                let item = unsafe { &*(lparam.0 as *const DRAWITEMSTRUCT) };
                item.CtlType == ODT_MENU && self.owns_popup(HMENU(item.hwndItem.0))
            }
            WM_MEASUREITEM if wparam.0 == 0 && lparam.0 != 0 => {
                // SAFETY: as above; MEASUREITEMSTRUCT has no menu handle.
                // Filebox's own entries use only native strings/bitmaps,
                // never MFT_OWNERDRAW, so only the Shell needs menu measurement.
                let item = unsafe { &*(lparam.0 as *const MEASUREITEMSTRUCT) };
                item.CtlType == ODT_MENU
            }
            _ => false,
        }
    }
}

// WM_DRAWITEM and WM_MEASUREITEM report TRUE when processed. Unlike
// these notifications, WM_MENUCHAR must preserve the handler's packed LRESULT.
fn handled_menu_result(msg: u32, result: LRESULT) -> LRESULT {
    if matches!(msg, WM_DRAWITEM | WM_MEASUREITEM) {
        LRESULT(1)
    } else {
        result
    }
}

/// What the menu was built for, so `show_in` can ask the packaged commands about the same selection.
enum Built {
    Items(Vec<ShellItem>),
    /// The folder's file system path; None when it has none (virtual folders).
    Background(Option<String>),
}

/// What `prepare` added to a menu, for `track` to run.
pub struct Prepared {
    selection: (Vec<Target>, Vec<String>),
    cmds: Vec<packaged::Command>,
    compress: Vec<String>,
}

impl Drop for Prepared {
    fn drop(&mut self) {
        for b in self.cmds.iter().filter_map(|c| c.icon) {
            let _ = unsafe { DeleteObject(b.into()) };
        }
    }
}

impl ContextMenu {
    pub fn for_items(folder: &ShellFolder, items: &[&ShellItem], hwnd: HWND) -> Result<Self> {
        let pidls: Vec<_> = items.iter().map(|i| i.pidl.as_ptr()).collect();
        let menu: IContextMenu = unsafe { folder.folder.GetUIObjectOf(hwnd, &pidls, None)? };
        Self::new(
            menu,
            Built::Items(items.iter().map(|i| (*i).clone()).collect()),
        )
    }

    /// Items of several folders, each with its folder's absolute PIDL (search results): the desktop folder builds
    /// one menu over their absolute PIDLs, as no single parent folder holds them all.
    pub fn for_scattered(items: &[(&Pidl, &ShellItem)], hwnd: HWND) -> Result<Self> {
        let abs: Vec<Pidl> = items
            .iter()
            .map(|(f, i)| unsafe {
                Pidl::from_raw(ILCombine(Some(f.as_ptr()), Some(i.pidl.as_ptr())))
            })
            .collect();
        let pidls: Vec<_> = abs.iter().map(Pidl::as_ptr).collect();
        let menu: IContextMenu =
            unsafe { SHGetDesktopFolder()?.GetUIObjectOf(hwnd, &pidls, None)? };
        let mut m = Self::new(
            menu,
            Built::Items(items.iter().map(|(_, i)| (*i).clone()).collect()),
        )?;
        m.scattered = abs;
        Ok(m)
    }

    pub fn for_background(folder: &ShellFolder, hwnd: HWND) -> Result<Self> {
        let menu: IContextMenu = unsafe { folder.folder.CreateViewObject(hwnd)? };
        // The desktop root has no path of its own; its background is the user's Desktop folder.
        let path = if folder.pidl.is_empty() {
            unsafe { SHGetKnownFolderPath(&FOLDERID_Desktop, KF_FLAG_DEFAULT, None) }
                .ok()
                .map(|p| unsafe { take_cotaskmem_string(p) })
        } else {
            Some(folder.parsing_name.clone()).filter(|p| !p.starts_with("::"))
        };
        Self::new(menu, Built::Background(path))
    }

    /// The default menu of `items`, or of the folder's background when empty, without extension handlers: only the
    /// shell's built-in verbs (copy, cut, paste). Running those through `for_items` / `for_background` loads every
    /// registered handler, and one of them (Work Folders, Windows 11) leaves a thread behind for each menu.
    pub fn builtin(folder: &ShellFolder, items: &[&ShellItem], hwnd: HWND) -> Result<Self> {
        use std::mem::ManuallyDrop;

        use windows::Win32::UI::Shell::{DEFCONTEXTMENU, SHCreateDefaultContextMenu};
        // The API takes mutable pointers but only reads them.
        let mut pidls: Vec<_> = items.iter().map(|i| i.pidl.as_ptr().cast_mut()).collect();
        let mut dcm = DEFCONTEXTMENU {
            hwnd,
            pidlFolder: folder.pidl.as_ptr().cast_mut(),
            psf: ManuallyDrop::new(Some(folder.folder.clone())),
            cidl: pidls.len() as u32,
            apidl: if pidls.is_empty() {
                std::ptr::null_mut()
            } else {
                pidls.as_mut_ptr()
            },
            ..Default::default()
        };
        let menu: Result<IContextMenu> = unsafe { SHCreateDefaultContextMenu(&dcm) };
        unsafe { ManuallyDrop::drop(&mut dcm.psf) };
        let built = if items.is_empty() {
            Built::Background(Some(folder.parsing_name.clone()).filter(|p| !p.starts_with("::")))
        } else {
            Built::Items(items.iter().map(|i| (*i).clone()).collect())
        };
        Self::new(menu?, built)
    }

    fn new(menu: IContextMenu, built: Built) -> Result<Self> {
        let hmenu = unsafe { CreatePopupMenu()? };
        Ok(ContextMenu {
            menu2: menu.cast().ok(),
            menu3: menu.cast().ok(),
            routing: RefCell::new(None),
            menu,
            hmenu,
            built,
            scattered: Vec::new(),
            hidden: Vec::new(),
            after_open: Vec::new(),
        })
    }

    /// Shows the caller's `menu` at screen point (x, y) with the shell's entries inserted at position `at`, and
    /// invokes a chosen shell command. The caller's entries carry ids `OWN_FIRST + n` and come back as
    /// `Picked::Own(n)`. The owning window must forward menu messages to `handle_message` while this runs.
    pub fn show_in(
        &self,
        hwnd: HWND,
        menu: HMENU,
        at: u32,
        x: i32,
        y: i32,
        extended: bool,
    ) -> Result<Picked> {
        self.show_in_checked(hwnd, menu, at, x, y, extended, || true, || true)
    }

    /// Explicit provider with a caller-owned snapshot: reject stale context after any modal loop.
    /// `valid` is the context itself (tab, selection, place). `paste_current` is consulted only when the
    /// pick is a paste verb: the caller planned the transfer (and its undo record) from the clipboard as
    /// it was when the menu was built, so a clipboard changed meanwhile must not paste different files
    /// under that record — while a copy elsewhere must not cancel an unrelated Open or Properties pick.
    #[allow(clippy::too_many_arguments)]
    pub fn show_in_checked(
        &self,
        hwnd: HWND,
        menu: HMENU,
        at: u32,
        x: i32,
        y: i32,
        extended: bool,
        valid: impl Fn() -> bool,
        paste_current: impl Fn() -> bool,
    ) -> Result<Picked> {
        if !valid() {
            return Ok(Picked::Cancelled);
        }
        let prepared = self.prepare(menu, at, extended)?;
        if !valid() {
            return Ok(Picked::Cancelled);
        }
        self.track_checked(hwnd, menu, &prepared, x, y, valid, paste_current)
    }

    /// The slow half of `show_in`: asks the shell's handlers and the packaged commands, and inserts their entries.
    pub fn prepare(&self, menu: HMENU, at: u32, extended: bool) -> Result<Prepared> {
        let mut flags = CMF_EXPLORE | CMF_CANRENAME;
        if extended {
            flags |= CMF_EXTENDEDVERBS;
        }
        unsafe {
            // Reset before querying: handlers can pump messages while building.
            self.routing.replace(None);
            let caller_popups = popup_children(menu);
            self.menu.QueryContextMenu(menu, at, ID_FIRST, ID_LAST, flags).ok()?;
            self.drop_hidden(menu, at);
            self.routing.replace(Some(MenuRouting::capture(menu, &caller_popups)));
            self.insert_after_open(menu, at);
            let (selection, cmds) = self.add_packaged(menu, at);
            let compress = self.add_compress(menu, at);
            Ok(Prepared {
                selection,
                cmds,
                compress,
            })
        }
    }

    /// The other half of `show_in`: shows a prepared menu and runs the pick.
    pub fn track(
        &self,
        hwnd: HWND,
        menu: HMENU,
        prepared: &Prepared,
        x: i32,
        y: i32,
    ) -> Result<Picked> {
        self.track_checked(hwnd, menu, prepared, x, y, || true, || true)
    }

    #[allow(clippy::too_many_arguments)]
    fn track_checked(
        &self,
        hwnd: HWND,
        menu: HMENU,
        prepared: &Prepared,
        x: i32,
        y: i32,
        valid: impl Fn() -> bool,
        paste_current: impl Fn() -> bool,
    ) -> Result<Picked> {
        let Prepared {
            selection,
            cmds,
            compress,
        } = prepared;
        unsafe {
            // TPM_LAYOUTRTL mirrors the alignment too: left alignment then opens the menu leftwards from the point.
            let rtl = if crate::i18n::is_rtl() {
                TPM_LAYOUTRTL.0
            } else {
                0
            };
            // Without the fade-in: Windows now and then never paints a menu it fades in, which stays white until hovered.
            let picked = TrackPopupMenuEx(
                menu,
                (TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NOANIMATION).0 | rtl,
                x,
                y,
                hwnd,
                None,
            )
            .0 as u32;
            if picked == 0 || !valid() {
                return Ok(Picked::Cancelled);
            }
            if picked >= OWN_FIRST {
                return Ok(Picked::Own((picked - OWN_FIRST) as usize));
            }
            if (COMPRESS_FIRST..OWN_FIRST).contains(&picked) {
                packaged::compress_invoke_on(
                    compress,
                    &self.item_array()?,
                    (picked - COMPRESS_FIRST) as usize,
                )?;
                return Ok(Picked::Invoked(String::new()));
            }
            if (PACKAGED_FIRST..COMPRESS_FIRST).contains(&picked) {
                let Some(cmd) = cmds.get((picked - PACKAGED_FIRST) as usize) else {
                    return Ok(Picked::Cancelled);
                };
                packaged::invoke(&cmd.clsid, &selection.1)?;
                return Ok(Picked::Invoked(String::new()));
            }
            if picked < ID_FIRST {
                return Ok(Picked::Cancelled);
            }
            let id = picked - ID_FIRST;
            let verb = self.verb_of(id);
            if !valid() {
                return Ok(Picked::Cancelled);
            }
            if verb.eq_ignore_ascii_case("rename") {
                return Ok(Picked::Rename);
            }
            if verb.eq_ignore_ascii_case("delete") {
                return Ok(Picked::Delete);
            }
            let new = self.in_new_menu(menu, picked);
            // Send to's entries have no verb: only then is the Send to folder read.
            let zip = !new && verb.is_empty() && is_send_to_zip(menu, picked);
            if !valid() {
                return Ok(Picked::Cancelled);
            }
            // Paste and Paste shortcut act on the clipboard as it is now, not as the caller planned
            // for: only these verbs consult the clipboard snapshot, nothing else is cancelled by it.
            if (verb.eq_ignore_ascii_case("paste") || verb.eq_ignore_ascii_case("pastelink"))
                && !paste_current()
            {
                return Ok(Picked::Cancelled);
            }
            if verb.eq_ignore_ascii_case("properties") && self.scattered_properties()? {
                return Ok(Picked::Invoked(verb));
            }
            if !valid() {
                return Ok(Picked::Cancelled);
            }
            self.invoke_id(hwnd, id, Some(POINT { x, y }), false)?;
            Ok(if new {
                Picked::New
            } else if zip {
                Picked::SentToZip
            } else {
                Picked::Invoked(verb)
            })
        }
    }

    /// Whether the shell's menu has an entry for the canonical `verb` (it is built and read, not shown).
    pub fn has_verb(&self, verb: &str) -> bool {
        unsafe {
            if self
                .menu
                .QueryContextMenu(self.hmenu, 0, ID_FIRST, ID_LAST, CMF_NORMAL)
                .ok()
                .is_err()
            {
                return false;
            }
            (0..GetMenuItemCount(Some(self.hmenu)).max(0))
                .map(|i| GetMenuItemID(self.hmenu, i))
                .any(|id| {
                    (ID_FIRST..=ID_LAST).contains(&id)
                        && self.verb_of(id - ID_FIRST).eq_ignore_ascii_case(verb)
                })
        }
    }

    /// Leaves the shell's entry for `verb` out of `show_in`'s menu (the caller has its own, as Pin to Home).
    pub fn hide_verb(&mut self, verb: &'static str) {
        self.hidden.push(verb);
    }

    /// Puts the caller's entry `id` (returned as `Picked::Own(id)`) after the shell's "open" entry in `show_in`'s menu,
    /// behind the entries added before it.
    pub fn add_after_open(&mut self, id: usize, text: &str) {
        self.after_open.push((id, text.to_string()));
    }

    unsafe fn insert_after_open(&self, menu: HMENU, at: u32) {
        if self.after_open.is_empty() {
            return;
        }
        let n = unsafe { GetMenuItemCount(Some(menu)) }.max(0) as u32;
        let is_open = |p: &u32| {
            let i = unsafe { GetMenuItemID(menu, *p as i32) };
            (ID_FIRST..=ID_LAST).contains(&i)
                && self.verb_of(i - ID_FIRST).eq_ignore_ascii_case("open")
        };
        // Inside a ZIP the shell's first entry carries no "open" verb: its default entry is that Open.
        let default = || {
            Some(unsafe { GetMenuDefaultItem(menu, 1, GET_MENU_DEFAULT_ITEM_FLAGS(0)) })
                .filter(|&p| p != u32::MAX && p >= at && p < n)
        };
        let mut pos = (at..n).find(is_open).or_else(default).map_or(at, |p| p + 1);
        for (id, text) in &self.after_open {
            let t = HSTRING::from(text.as_str());
            if unsafe {
                InsertMenuW(
                    menu,
                    pos,
                    MF_BYPOSITION | MF_STRING,
                    OWN_FIRST as usize + id,
                    PCWSTR(t.as_ptr()),
                )
            }
            .is_ok()
            {
                pos += 1;
            }
        }
    }

    /// Deletes the top-level shell entries at or past `at` whose verb is hidden.
    unsafe fn drop_hidden(&self, menu: HMENU, at: u32) {
        if self.hidden.is_empty() {
            return;
        }
        let n = unsafe { GetMenuItemCount(Some(menu)) }.max(0) as u32;
        for pos in (at..n).rev() {
            let id = unsafe { GetMenuItemID(menu, pos as i32) };
            if (ID_FIRST..=ID_LAST).contains(&id)
                && self.hidden.iter().any(|v| self.verb_of(id - ID_FIRST).eq_ignore_ascii_case(v))
            {
                let _ = unsafe { DeleteMenu(menu, pos, MF_BYPOSITION) };
            }
        }
    }

    /// Whether command `id` (as the menu holds it) sits in the New submenu of `menu`.
    unsafe fn in_new_menu(&self, menu: HMENU, id: u32) -> bool {
        unsafe {
            (0..GetMenuItemCount(Some(menu)))
                .map(|p| GetSubMenu(menu, p))
                .filter(|s| !s.is_invalid())
                .any(|sub| {
                    let ids: Vec<u32> =
                        (0..GetMenuItemCount(Some(sub))).map(|i| GetMenuItemID(sub, i)).collect();
                    ids.contains(&id) && ids.iter().any(|&i| self.is_new_folder(i))
                })
        }
    }

    /// The New submenu is recognized by its folder entry, canonical verb "NewFolder": its title is localized.
    fn is_new_folder(&self, id: u32) -> bool {
        (ID_FIRST..=ID_LAST).contains(&id)
            && self.verb_of(id - ID_FIRST).eq_ignore_ascii_case("NewFolder")
    }

    /// What the packaged commands are asked about: a target per item and the file system paths. None for virtual
    /// items, a mix of files and folders, or a selection that is gone.
    fn selection(&self) -> Option<(Vec<Target>, Vec<String>)> {
        match &self.built {
            Built::Background(p) => Some((vec![Target::Background], vec![p.clone()?])),
            // shortcut: a big selection gets no packaged commands (a name per item on the UI thread); raise if wanted.
            Built::Items(items) if items.is_empty() || items.len() > 16 => None,
            Built::Items(items) => {
                let paths: Vec<String> = items.iter().map(|i| i.parsing_name()).collect();
                let mut targets = Vec::new();
                for (item, p) in items.iter().zip(&paths) {
                    if p.starts_with("::") || item_in_recycle_bin(item, p) {
                        return None;
                    }
                    targets.push(if item.is_folder() {
                        Target::Folder
                    } else {
                        Target::File(Path::new(p).extension().map_or(String::new(), |e| {
                            format!(".{}", e.to_string_lossy().to_lowercase())
                        }))
                    });
                }
                let folders = targets.iter().filter(|t| **t == Target::Folder).count();
                (folders == 0 || folders == targets.len()).then_some((targets, paths))
            }
        }
    }

    /// Inserts the packaged commands that fit the selection right after the first separator at or past `at` (else at
    /// the end), with ids from PACKAGED_FIRST. Skipped when the registration scan has not finished: it never waits.
    unsafe fn add_packaged(
        &self,
        menu: HMENU,
        at: u32,
    ) -> ((Vec<Target>, Vec<String>), Vec<packaged::Command>) {
        let none = ((Vec::new(), Vec::new()), Vec::new());
        let Some(regs) = packaged::ready() else {
            packaged::warm();
            return none;
        };
        let Some(selection) = self.selection() else {
            return none;
        };
        let count = unsafe { GetMenuItemCount(Some(menu)) }.max(0) as u32;
        // The verbs of the shell's own top-level items: a handler it already lists is not added twice.
        let verbs: Vec<String> = (at..count)
            .map(|i| unsafe { GetMenuItemID(menu, i as i32) })
            .filter(|id| (ID_FIRST..=ID_LAST).contains(id))
            .map(|id| self.verb_of(id - ID_FIRST))
            .collect();
        let mut cmds = packaged::query(
            &packaged::to_query(regs, &verbs),
            &selection.0,
            &selection.1,
        );
        cmds.truncate((COMPRESS_FIRST - PACKAGED_FIRST) as usize);
        let is_sep = |i: u32| {
            let mut mii = MENUITEMINFOW {
                cbSize: size_of::<MENUITEMINFOW>() as u32,
                fMask: MIIM_FTYPE,
                ..Default::default()
            };
            unsafe { GetMenuItemInfoW(menu, i, true, &mut mii) }.is_ok()
                && mii.fType.0 & MFT_SEPARATOR.0 != 0
        };
        let mut pos = (at..count).find(|&i| is_sep(i)).map_or(count, |i| i + 1);
        for (n, c) in cmds.iter().enumerate() {
            let text = HSTRING::from(c.title.as_str());
            let mii = MENUITEMINFOW {
                cbSize: size_of::<MENUITEMINFOW>() as u32,
                fMask: MIIM_ID | MIIM_STRING | MIIM_FTYPE | MIIM_BITMAP,
                fType: MFT_STRING,
                wID: PACKAGED_FIRST + n as u32,
                dwTypeData: PWSTR(text.as_ptr() as *mut u16),
                hbmpItem: c.icon.unwrap_or_default(),
                ..Default::default()
            };
            if unsafe { InsertMenuItemW(menu, pos, true, &mii) }.is_ok() {
                pos += 1;
            }
        }
        (selection, cmds)
    }

    /// The drive-letter paths a "Compress to" would act on: the selected file system items, however many (the handler
    /// is asked about the first few, `packaged::compress_to`), none in the Recycle Bin. A mix of files and folders is
    /// fine (Windows' own command takes it); a share's path, also by a mapped drive letter, is left out, as parsing it
    /// can block.
    fn compress_paths(&self) -> Option<Vec<String>> {
        let Built::Items(items) = &self.built else {
            return None;
        };
        if items.is_empty() {
            return None;
        }
        let paths: Vec<String> = items.iter().map(|i| i.parsing_name()).collect();
        // A mapped network drive is a share too (GetDriveTypeW reads no drive).
        const DRIVE_REMOTE: u32 = 4;
        let remote = |p: &String| unsafe { windows::Win32::Storage::FileSystem::GetDriveTypeW(&HSTRING::from(&p[..3])) } == DRIVE_REMOTE;
        let fits = |p: &String| {
            p.as_bytes().get(1..3) == Some(b":\\")
                && p.as_bytes()[0].is_ascii_alphabetic()
                && !in_recycle_bin(p)
                && !remote(p)
        };
        paths.iter().all(fits).then_some(paths)
    }

    /// Inserts Windows 11's "Compress to" submenu (ZIP, 7z, TAR, more options) where the packaged commands go. Returns
    /// the paths its subcommands act on (empty: none shown).
    unsafe fn add_compress(&self, menu: HMENU, at: u32) -> Vec<String> {
        // "compressto" is no shell verb: a caller that hides it (the sidebar) asks for no such submenu.
        let Some(paths) = self.compress_paths().filter(|_| !self.hidden.contains(&"compressto"))
        else {
            return Vec::new();
        };
        let Some((title, subs)) = packaged::compress_to(&paths) else {
            return Vec::new();
        };
        let Ok(sub) = (unsafe { CreatePopupMenu() }) else {
            return Vec::new();
        };
        for (n, text) in subs.iter().take(COMPRESS_MAX).enumerate() {
            let t = HSTRING::from(text.as_str());
            let _ = unsafe {
                InsertMenuW(
                    sub,
                    n as u32,
                    MF_BYPOSITION | MF_STRING,
                    (COMPRESS_FIRST as usize) + n,
                    PCWSTR(t.as_ptr()),
                )
            };
        }
        let count = unsafe { GetMenuItemCount(Some(menu)) }.max(0) as u32;
        let is_sep = |i: u32| {
            let mut mii = MENUITEMINFOW {
                cbSize: size_of::<MENUITEMINFOW>() as u32,
                fMask: MIIM_FTYPE,
                ..Default::default()
            };
            unsafe { GetMenuItemInfoW(menu, i, true, &mut mii) }.is_ok()
                && mii.fType.0 & MFT_SEPARATOR.0 != 0
        };
        let pos = (at..count).find(|&i| is_sep(i)).map_or(count, |i| i + 1);
        let t = HSTRING::from(title.as_str());
        // The popup now belongs to `menu`, which destroys it with itself.
        if unsafe {
            InsertMenuW(
                menu,
                pos,
                MF_BYPOSITION | MF_STRING | MF_POPUP,
                sub.0 as usize,
                PCWSTR(t.as_ptr()),
            )
        }
        .is_err()
        {
            let _ = unsafe { DestroyMenu(sub) };
            return Vec::new();
        }
        paths
    }

    /// The selected items as a shell item array, from the PIDLs the menu holds: parsing 1,000 paths again takes 2 s.
    fn item_array(&self) -> Result<windows::Win32::UI::Shell::IShellItemArray> {
        let Built::Items(items) = &self.built else {
            return Err(windows::Win32::Foundation::E_INVALIDARG.into());
        };
        let Some(first) = items.first() else {
            return Err(windows::Win32::Foundation::E_INVALIDARG.into());
        };
        unsafe {
            if self.scattered.is_empty() {
                let pidls: Vec<_> = items.iter().map(|i| i.pidl.as_ptr()).collect();
                windows::Win32::UI::Shell::SHCreateShellItemArray(None, &first.parent, Some(&pidls))
            } else {
                let pidls: Vec<_> = self.scattered.iter().map(Pidl::as_ptr).collect();
                SHCreateShellItemArrayFromIDLists(&pidls)
            }
        }
    }

    /// One Properties sheet for items of several folders; false when this menu is not over such items.
    fn scattered_properties(&self) -> Result<bool> {
        if self.scattered.is_empty() {
            return Ok(false);
        }
        let pidls: Vec<_> = self.scattered.iter().map(Pidl::as_ptr).collect();
        unsafe {
            // A data object straight over absolute PIDLs gets "properties not available"; the item array's own works.
            let data: IDataObject =
                SHCreateShellItemArrayFromIDLists(&pidls)?.BindToHandler(None, &BHID_DataObject)?;
            SHMultiFileProperties(&data, 0)?;
        }
        Ok(true)
    }

    /// Runs the default verb (what a double-click does).
    pub fn invoke_default(&self, hwnd: HWND) -> Result<()> {
        unsafe {
            self.menu
                .QueryContextMenu(self.hmenu, 0, ID_FIRST, ID_LAST, CMF_DEFAULTONLY)
                .ok()?;
            let id = GetMenuDefaultItem(self.hmenu, 0, GMDI_GOINTOPOPUPS);
            let Some(offset) = id.checked_sub(ID_FIRST).filter(|_| id <= ID_LAST) else {
                return Err(windows::core::Error::empty());
            };
            self.invoke_id(hwnd, offset, None, false)
        }
    }

    /// Runs a canonical verb: "copy", "cut", "paste", "delete", "properties"...
    pub fn invoke_verb(&self, hwnd: HWND, verb: &str, shift: bool) -> Result<()> {
        if verb.eq_ignore_ascii_case("properties") && self.scattered_properties()? {
            return Ok(());
        }
        let narrow = std::ffi::CString::new(verb)
            .map_err(|_| windows::core::Error::from(windows::Win32::Foundation::E_INVALIDARG))?;
        let wide = HSTRING::from(verb);
        unsafe {
            // The built-in verbs need no extension handlers; pins and "New" items do.
            let flags = if matches!(verb, "copy" | "cut" | "paste" | "delete" | "properties") {
                CMF_OPTIMIZEFORINVOKE
            } else {
                CMF_NORMAL
            };
            self.menu.QueryContextMenu(self.hmenu, 0, ID_FIRST, ID_LAST, flags).ok()?;
            // The Recycle Bin restores on a thread of its own otherwise, and one cut short (our process closing) leaves
            // the item's $I record behind in the bin. A delete's caller reads which rows are gone right after.
            let sync = verb.eq_ignore_ascii_case("undelete") || verb.eq_ignore_ascii_case("delete");
            self.invoke(
                hwnd,
                PCSTR(narrow.as_ptr() as *const u8),
                PCWSTR(wide.as_ptr()),
                None,
                shift,
                sync,
            )
        }
    }

    /// The entries of a background menu's "New" submenu: (command id, text) in menu order, without separators and
    /// without the folder entry (canonical verb "NewFolder", which is how the submenu is recognized: its title is
    /// localized). Empty when the menu has no such submenu. Run an entry with `invoke_command` on this same menu.
    pub fn new_items(&self) -> Result<Vec<(u32, String)>> {
        unsafe {
            self.menu.QueryContextMenu(self.hmenu, 0, ID_FIRST, ID_LAST, CMF_NORMAL).ok()?;
            for pos in 0..GetMenuItemCount(Some(self.hmenu)) {
                let sub = GetSubMenu(self.hmenu, pos);
                if sub.is_invalid() {
                    continue;
                }
                // The shell fills some submenus, New among them, only when they open.
                self.handle_shell_message(
                    WM_INITMENUPOPUP,
                    WPARAM(sub.0 as usize),
                    LPARAM(pos as isize),
                );
                let mut entries = Vec::new();
                let mut found = false;
                for i in 0..GetMenuItemCount(Some(sub)) {
                    let id = GetMenuItemID(sub, i);
                    if !(ID_FIRST..=ID_LAST).contains(&id) {
                        continue; // separators and nested submenus
                    }
                    if self.is_new_folder(id) {
                        found = true;
                        continue;
                    }
                    let mut buf = [0u16; 128];
                    let n = GetMenuStringW(sub, i as u32, Some(&mut buf), MF_BYPOSITION).max(0)
                        as usize;
                    let text = String::from_utf16_lossy(&buf[..n]);
                    if !text.is_empty() {
                        entries.push((id, text));
                    }
                }
                if found {
                    return Ok(entries);
                }
            }
            Ok(Vec::new())
        }
    }

    /// Runs an entry by the id `new_items` gave it.
    pub fn invoke_command(&self, hwnd: HWND, id: u32) -> Result<()> {
        unsafe { self.invoke_id(hwnd, id - ID_FIRST, None, false) }
    }

    unsafe fn invoke_id(&self, hwnd: HWND, id: u32, at: Option<POINT>, shift: bool) -> Result<()> {
        // MAKEINTRESOURCE: the verb pointer carries the command id in its low word.
        unsafe {
            self.invoke(
                hwnd,
                PCSTR(id as usize as *const u8),
                PCWSTR(id as usize as *const u16),
                at,
                shift,
                false,
            )
        }
    }

    /// `sync` asks the handler to finish before returning (CMIC_MASK_NOASYNC).
    unsafe fn invoke(
        &self,
        hwnd: HWND,
        verb: PCSTR,
        verb_w: PCWSTR,
        at: Option<POINT>,
        shift: bool,
        sync: bool,
    ) -> Result<()> {
        let mut info = CMINVOKECOMMANDINFOEX {
            cbSize: std::mem::size_of::<CMINVOKECOMMANDINFOEX>() as u32,
            // CMIC_MASK_UNICODE is defined as SEE_MASK_UNICODE in the SDK.
            fMask: SEE_MASK_UNICODE,
            hwnd,
            lpVerb: verb,
            lpVerbW: verb_w,
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        };
        if let Some(pt) = at {
            info.fMask |= CMIC_MASK_PTINVOKE;
            info.ptInvoke = pt;
        }
        if shift {
            info.fMask |= CMIC_MASK_SHIFT_DOWN;
        }
        // CMIC_MASK_NOASYNC is defined as SEE_MASK_NOASYNC in the SDK.
        if sync {
            info.fMask |= SEE_MASK_NOASYNC;
        }
        unsafe { self.menu.InvokeCommand(&info as *const _ as *const CMINVOKECOMMANDINFO) }
    }

    fn verb_of(&self, id: u32) -> String {
        let mut buf = [0u16; 64];
        let ok = unsafe {
            self.menu.GetCommandString(
                id as usize,
                GCS_VERBW,
                None,
                PSTR(buf.as_mut_ptr() as *mut u8),
                buf.len() as u32,
            )
        };
        if ok.is_err() {
            return String::new();
        }
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..len])
    }

    /// Lets the shell fill its own submenus and draw its owner-drawn items.
    /// Mixed native menus may also contain Filebox-owned submenus; forwarding
    /// those to an unrelated extension can corrupt or suppress their popup.
    ///
    /// # Safety
    /// Must be called synchronously from the owner window procedure. A non-null
    /// lParam for WM_DRAWITEM/WM_MEASUREITEM must point to the corresponding
    /// live Windows notification structure.
    pub unsafe fn handle_message(
        &self,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> Option<LRESULT> {
        let (forwards, before) = {
            let routing = self.routing.borrow();
            let r = routing.as_ref()?;
            // SAFETY: forwarded directly from the caller's live WndProc notification.
            let forwards = unsafe { r.forwards(msg, wparam, lparam) };
            let before = (forwards && msg == WM_INITMENUPOPUP && wparam.0 == r.root.0 as usize)
                .then(|| (r.root, popup_children(r.root)));
            (forwards, before)
        };
        if !forwards {
            return None;
        }
        // Do not hold a RefCell borrow across a COM call that can pump messages.
        let result = self.handle_shell_message(msg, wparam, lparam);
        if let Some((root, before)) = before
            && let Some(routing) = self.routing.borrow_mut().as_mut()
            && routing.root == root
        {
            // Some providers insert another top-level submenu on root init.
            routing.observe_root_changes(&before);
        }
        result
    }

    fn handle_shell_message(&self, msg: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
        unsafe {
            if let Some(m3) = &self.menu3 {
                let mut result = LRESULT(0);
                match m3.HandleMenuMsg2(msg, wparam, lparam, Some(&mut result)) {
                    Ok(()) => {
                        // A menu owner reporting a successfully processed
                        // WM_DRAWITEM/WM_MEASUREITEM must return TRUE. Some
                        // implementations leave the out-param zero.
                        return Some(handled_menu_result(msg, result));
                    }
                    Err(e) if e.code() == windows::Win32::Foundation::E_NOTIMPL => {}
                    Err(_) => return None,
                }
            }
            // IContextMenu2 has no LRESULT out parameter and cannot service
            // WM_MENUCHAR. Return TRUE for processed owner-draw notifications.
            if msg != WM_MENUCHAR
                && let Some(m2) = &self.menu2
            {
                m2.HandleMenuMsg(msg, wparam, lparam).ok()?;
                return Some(handled_menu_result(msg, LRESULT(0)));
            }
        }
        None
    }
}

/// Whether command `id` of `menu` is Send to's zip entry. Its entries have no verb and localized words: the entry
/// is the one shown by the display name of the zip target in the user's SendTo folder.
unsafe fn is_send_to_zip(menu: HMENU, id: u32) -> bool {
    let mut buf = [0u16; 260];
    let n = unsafe { GetMenuStringW(menu, id, Some(&mut buf), MF_BYCOMMAND) }.max(0) as usize;
    let text = String::from_utf16_lossy(&buf[..n]).replace('&', "");
    !text.is_empty()
        && ShellFolder::parse("shell:sendto")
            .and_then(|f| f.enumerate())
            .is_ok_and(|items| {
                items.iter().any(|i| {
                    i.parsing_name().to_lowercase().ends_with(".zfsendtotarget")
                        && i.display_name() == text
                })
            })
}

impl Drop for ContextMenu {
    fn drop(&mut self) {
        unsafe { DestroyMenu(self.hmenu).ok() };
    }
}

/// A Recycle Bin item: its parsing name is the deleted file's store path (`C:\$Recycle.Bin\<sid>\$R1234.txt`), a file
/// system path no app should open as the user's file. Any segment: `\\?\` paths, a share's bin and a volume mounted
/// in a folder put it deeper than a drive's root.
pub fn in_recycle_bin(path: &str) -> bool {
    path.split(['\\', '/']).any(|dir| dir.eq_ignore_ascii_case("$Recycle.Bin"))
}

/// The Recycle Bin folder's class (CLSID_RecycleBin).
const RECYCLE_BIN: windows::core::GUID =
    windows::core::GUID::from_u128(0x645FF040_5081_101B_9F08_00AA002F954E);

/// Whether `item` (parsing name `path`) is a Recycle Bin item.
fn item_in_recycle_bin(item: &ShellItem, path: &str) -> bool {
    let parent_is_bin = unsafe { item.parent.cast::<IPersist>().and_then(|p| p.GetClassID()) }
        .is_ok_and(|c| c == RECYCLE_BIN);
    in_bin(parent_is_bin, path)
}

/// The bin's own items answer with the bin's class; an item inside a recycled folder opened from the bin has an
/// ordinary file system folder as its parent, so its path tells. A folder of the user's named `$Recycle.Bin` then
/// counts too, which only costs its items the packaged apps' commands.
fn in_bin(parent_is_bin: bool, path: &str) -> bool {
    parent_is_bin || in_recycle_bin(path)
}

#[cfg(test)]
#[path = "menu_tests.rs"]
mod tests;

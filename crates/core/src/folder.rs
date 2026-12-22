use std::collections::HashSet;
use std::ptr;

use windows::Win32::Foundation::{HWND, LPARAM, PROPERTYKEY, RPC_E_WRONG_THREAD};
use windows::Win32::System::Registry::{
    HKEY,
    HKEY_CURRENT_USER,
    HKEY_LOCAL_MACHINE,
    KEY_READ,
    RRF_RT_REG_DWORD,
    RegCloseKey,
    RegEnumKeyExW,
    RegGetValueW,
    RegOpenKeyExW,
};
use windows::Win32::UI::Shell::Common::{
    ITEMIDLIST,
    SHCOLSTATE,
    SHCOLSTATE_HIDDEN,
    SHCOLSTATE_ONBYDEFAULT,
    SHCOLSTATE_SECONDARYUI,
    SHCOLSTATE_TYPE_DATE,
    SHCOLSTATE_TYPE_INT,
    SHCOLSTATE_TYPEMASK,
    SHELLDETAILS,
    STRRET,
};
use windows::Win32::UI::Shell::{
    BHID_SFObject,
    CSIDL_DESKTOP,
    IEnumIDList,
    ILClone,
    ILCombine,
    ILFindLastID,
    ILRemoveLastID,
    IShellFolder,
    IShellFolder2,
    IShellItem,
    SHCONTF_FOLDERS,
    SHCONTF_INCLUDEHIDDEN,
    SHCONTF_INCLUDESUPERHIDDEN,
    SHCONTF_NAVIGATION_ENUM,
    SHCONTF_NONFOLDERS,
    SHCreateItemFromIDList,
    SHCreateItemFromParsingName,
    SHGDN_INFOLDER,
    SHGDN_NORMAL,
    SHGDNF,
    SHGetDesktopFolder,
    SHGetFolderLocation,
    SHGetIDListFromObject,
    SHParseDisplayName,
    SIGDN_DESKTOPABSOLUTEEDITING,
    SIGDN_DESKTOPABSOLUTEPARSING,
    SIGDN_NORMALDISPLAY,
};
use windows::core::{HSTRING, Interface, PCWSTR, PWSTR, Result, w};

const THIS_PC: &str = "::{20D04FE0-3AEA-1069-A2D8-08002B30309D}";

use crate::com::{Pidl, strret_to_string, take_cotaskmem_string};
use crate::item::ShellItem;

/// An opened shell folder (filesystem or virtual).
pub struct ShellFolder {
    pub folder: IShellFolder,
    /// Absolute PIDL from the desktop root.
    pub pidl: Pidl,
    pub name: String,
    /// What `explorer.exe` and `SHCreateItemFromParsingName` accept.
    pub parsing_name: String,
    /// What the address bar shows ("This PC", "C:\Users").
    pub editing_name: String,
}

/// One detail column the folder shows by default.
#[derive(Clone)]
pub struct Column {
    /// The shell's column index; gaps are normal because off-by-default columns are skipped.
    pub index: u32,
    pub title: String,
    pub width_chars: i32,
    pub right_align: bool,
    /// The shell's value type (`SHCOLSTATE_TYPE_*`), masked.
    pub kind: SHCOLSTATE,
}

impl Column {
    /// Sizes and dates start with the biggest/newest on the first sort, as Explorer does.
    pub fn descending_first(&self) -> bool {
        self.kind == SHCOLSTATE_TYPE_INT || self.kind == SHCOLSTATE_TYPE_DATE
    }
}

/// The order a stable sort of `v` by `cmp` gives, as indices into `v`. A merge sort of its own: the standard sorts
/// panic when a comparison is not a total order, and the shell's CompareIDs (Control Panel's, an extension's) is not
/// always one. Whatever `cmp` answers this returns a permutation; with a total order, the order `sort_by` gives.
pub fn sort_order<T>(v: &[T], mut cmp: impl FnMut(&T, &T) -> std::cmp::Ordering) -> Vec<usize> {
    let n = v.len();
    let (mut a, mut b): (Vec<usize>, Vec<usize>) = ((0..n).collect(), vec![0; n]);
    let mut width = 1;
    while width < n {
        let mut i = 0;
        while i < n {
            let (mid, end) = ((i + width).min(n), (i + 2 * width).min(n));
            let (mut l, mut r, mut k) = (i, mid, i);
            // Two runs already in order (a listing the shell gives sorted): one comparison, not a merge.
            if mid < end && cmp(&v[a[mid]], &v[a[mid - 1]]) != std::cmp::Ordering::Less {
                b[i..end].copy_from_slice(&a[i..end]);
                i = end;
                continue;
            }
            while l < mid && r < end {
                // The right one goes first only when strictly less: equal items keep their order.
                if cmp(&v[a[r]], &v[a[l]]) == std::cmp::Ordering::Less {
                    b[k] = a[r];
                    r += 1;
                } else {
                    b[k] = a[l];
                    l += 1;
                }
                k += 1;
            }
            b[k..k + mid - l].copy_from_slice(&a[l..mid]);
            k += mid - l;
            b[k..end].copy_from_slice(&a[r..end]);
            i = end;
        }
        std::mem::swap(&mut a, &mut b);
        width *= 2;
    }
    a
}

/// Sorts `v` stably by `cmp`, never panicking whatever `cmp` answers (`sort_order`). Use it for every sort over an
/// answer of the shell or of an extension.
pub fn stable_sort_by<T>(v: &mut Vec<T>, cmp: impl FnMut(&T, &T) -> std::cmp::Ordering) {
    let order = sort_order(v, cmp);
    let mut slots: Vec<Option<T>> = std::mem::take(v).into_iter().map(Some).collect();
    *v = order.iter().filter_map(|&i| slots[i].take()).collect();
}

/// The schemes that name places in the shell's namespace; the shell decides whether one is a folder (`from_item`).
const PLACE_SCHEMES: [&str; 4] = ["ftp", "ftps", "sftp", "file"];

/// Whether `name` may be handed to the shell (or to Explorer) as a place, judged on its text alone: a path with no
/// colon but its drive's (no stream such as `x.cmd::$DATA`), a `shell:` or `::{CLSID}` name, or an address of one of
/// `PLACE_SCHEMES`. Any other `scheme:` text names a link, which the shell would hand to the program registered for
/// it (`ms-msdt:`, `search-ms:`, `javascript:`): refused.
pub fn is_place_name(name: &str) -> bool {
    if name.chars().any(char::is_control) {
        return false;
    }
    let lower = name.to_ascii_lowercase();
    if lower.starts_with("shell:") || lower.starts_with("::") {
        return true;
    }
    if let Some((scheme, _)) = lower.split_once(':')
        && scheme.len() >= 2
        && scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    {
        return PLACE_SCHEMES.contains(&scheme);
    }
    let path = lower.strip_prefix(r"\\?\").unwrap_or(&lower);
    let b = path.as_bytes();
    let path = if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        &path[2..]
    } else {
        path
    };
    !path.contains(':')
}

/// What the shell says `item` is: only a folder (`SFGAO_FOLDER`) is a place. A link the shell parsed (`http:`, any
/// registered scheme) binds as a folder object too but is only browsable, and browsing it starts its program.
fn is_folder_item(item: &IShellItem) -> bool {
    use windows::Win32::System::SystemServices::SFGAO_FOLDER;
    unsafe { item.GetAttributes(SFGAO_FOLDER) }.is_ok_and(|a| a.0 & SFGAO_FOLDER.0 != 0)
}

/// The error of a name or an item that is not a place.
fn not_a_place() -> windows::core::Error {
    windows::core::Error::new(
        windows::Win32::Foundation::E_INVALIDARG,
        crate::i18n::tr("err.not_place"),
    )
}

impl ShellFolder {
    /// Opens a folder by parsing name: a path, a `shell:` name, or a `::{CLSID}` string. Text that names a link
    /// (`is_place_name`) is refused before the shell sees it.
    pub fn parse(name: &str) -> Result<ShellFolder> {
        if !is_place_name(name) {
            return Err(not_a_place());
        }
        let wide = HSTRING::from(name);
        let item: IShellItem = unsafe { SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None)? };
        Self::from_item(item)
    }

    /// The namespace root: the desktop as Explorer shows it (the user's and the public desktop folders merged).
    pub fn desktop() -> Result<ShellFolder> {
        Self::from_pidl(&unsafe {
            Pidl::from_raw(SHGetFolderLocation(None, CSIDL_DESKTOP as i32, None, 0)?)
        })
    }

    pub fn from_pidl(pidl: &Pidl) -> Result<ShellFolder> {
        let item: IShellItem = unsafe { SHCreateItemFromIDList(pidl.as_ptr())? };
        Self::from_item(item)
    }

    /// Every ShellFolder is made here: whatever the way in (a name, a PIDL from the history, the embedded view or a
    /// drop), an item the shell does not call a folder is refused.
    fn from_item(item: IShellItem) -> Result<ShellFolder> {
        if !is_folder_item(&item) {
            return Err(not_a_place());
        }
        unsafe {
            let folder: IShellFolder = item.BindToHandler(None, &BHID_SFObject)?;
            let pidl = Pidl::from_raw(SHGetIDListFromObject(&item)?);
            let name = take_cotaskmem_string(item.GetDisplayName(SIGDN_NORMALDISPLAY)?);
            let parsing_name =
                take_cotaskmem_string(item.GetDisplayName(SIGDN_DESKTOPABSOLUTEPARSING)?);
            let editing_name =
                take_cotaskmem_string(item.GetDisplayName(SIGDN_DESKTOPABSOLUTEEDITING)?);
            Ok(ShellFolder {
                folder,
                pidl,
                name,
                parsing_name,
                editing_name,
            })
        }
    }

    /// Absolute PIDL of a child; cheap, no binding happens.
    pub fn child_pidl(&self, item: &ShellItem) -> Pidl {
        unsafe {
            Pidl::from_raw(ILCombine(
                Some(self.pidl.as_ptr()),
                Some(item.pidl.as_ptr()),
            ))
        }
    }

    /// Absolute PIDL of the containing folder, or `None` at the desktop root.
    pub fn parent_pidl(&self) -> Option<Pidl> {
        if self.pidl.is_empty() {
            return None;
        }
        let mut p = self.pidl.clone();
        unsafe { ILRemoveLastID(Some(p.as_mut_ptr())) }.as_bool().then_some(p)
    }

    /// An absolute PIDL as its parent folder and the item in it; None at the desktop root or when the parent will not
    /// open.
    pub fn split_pidl(pidl: &Pidl) -> Option<(ShellFolder, ShellItem)> {
        let mut up = pidl.clone();
        if up.is_empty() || !unsafe { ILRemoveLastID(Some(up.as_mut_ptr())) }.as_bool() {
            return None;
        }
        let parent = ShellFolder::from_pidl(&up).ok()?;
        let last = unsafe { ILClone(ILFindLastID(pidl.as_ptr())) };
        if last.is_null() {
            return None;
        }
        let item = ShellItem {
            parent: parent.folder.clone(),
            pidl: unsafe { Pidl::from_raw(last) },
        };
        Some((parent, item))
    }

    /// Opens a child of this folder.
    pub fn child(&self, item: &ShellItem) -> Result<ShellFolder> {
        Self::from_pidl(&self.child_pidl(item))
    }

    /// The containing folder, or `None` at the desktop root.
    pub fn parent(&self) -> Option<ShellFolder> {
        Self::from_pidl(&self.parent_pidl()?).ok()
    }

    /// Lists folders and files, hidden ones included (the UI decides what to show).
    pub fn enumerate(&self) -> Result<Vec<ShellItem>> {
        self.enumerate_with(
            SHCONTF_FOLDERS.0 | SHCONTF_NONFOLDERS.0,
            usize::MAX,
            HWND::default(),
        )
    }

    /// Lists the folder as Explorer's navigation does (`SHCONTF_NAVIGATION_ENUM`: Network then yields its devices as they
    /// answer, the last one up to 30 s on) and hands each item to `each` the moment the shell returns it; `each`
    /// says whether to go on. Blocks until the shell is done, so not for a window thread.
    pub fn enumerate_navigation(&self, mut each: impl FnMut(ShellItem) -> bool) -> Result<()> {
        let flags = (SHCONTF_FOLDERS.0
            | SHCONTF_NONFOLDERS.0
            | SHCONTF_INCLUDEHIDDEN.0
            | SHCONTF_NAVIGATION_ENUM.0) as u32;
        let mut e: Option<IEnumIDList> = None;
        unsafe { self.folder.EnumObjects(HWND::default(), flags, &mut e).ok()? };
        let Some(e) = e else { return Ok(()) };
        loop {
            let (mut one, mut fetched) = ([ptr::null_mut::<ITEMIDLIST>(); 1], 0u32);
            if unsafe { e.Next(&mut one, Some(&mut fetched)) }.is_err() || fetched == 0 {
                return Ok(());
            }
            if !each(ShellItem {
                parent: self.folder.clone(),
                pidl: unsafe { Pidl::from_raw(one[0]) },
            }) {
                return Ok(());
            }
        }
    }

    /// Makes this folder and its `items`, bound on another thread, callable from this one. An apartment-threaded
    /// namespace (Libraries, .zip folders) refuses calls from any thread but the one it was bound on
    /// (RPC_E_WRONG_THREAD: empty names, no open, no copy), so it is bound again here and its items, whose child IDs
    /// stay valid, point at the new binding. Anything else is left as it is.
    pub fn adopt(&mut self, items: &mut [ShellItem]) -> Result<()> {
        // No one call tells: the Libraries root enumerates from any thread but refuses its items' display names, a
        // library answers those and refuses to enumerate (and then gives no in-folder names).
        let refused = |r: Result<()>| r.is_err_and(|e| e.code() == RPC_E_WRONG_THREAD);
        let name = |flags: SHGDNF| {
            items.first().map_or(Ok(()), |i| unsafe {
                let mut ret = STRRET::default();
                let r = i.parent.GetDisplayNameOf(i.pidl.as_ptr(), flags, &mut ret);
                if r.is_ok() {
                    strret_to_string(&mut ret, i.pidl.as_ptr()); // frees it
                }
                r
            })
        };
        let listing = || unsafe {
            let mut e: Option<IEnumIDList> = None;
            self.folder.EnumObjects(HWND::default(), SHCONTF_FOLDERS.0 as u32, &mut e).ok()
        };
        if !refused(name(SHGDN_NORMAL)) && !refused(name(SHGDN_INFOLDER)) && !refused(listing()) {
            return Ok(());
        }
        self.rebind(items)
    }

    /// Binds this folder again on the calling thread and points its `items` at the new binding.
    pub fn rebind(&mut self, items: &mut [ShellItem]) -> Result<()> {
        let fresh = Self::from_pidl(&self.pidl)?;
        for i in items.iter_mut().filter(|i| i.parent.as_raw() == self.folder.as_raw()) {
            i.parent = fresh.folder.clone();
        }
        *self = fresh;
        Ok(())
    }

    /// Releases this folder's COM object, and its `items`' references to it, on the calling thread, leaving the
    /// desktop folder (one object for the process, callable and releasable from any thread) in their place. For a
    /// listing made on a single-threaded apartment that ends with its thread: nothing of that apartment may be
    /// called or released after it. The IDs and names stay, and `rebind` on the receiving thread makes the listing
    /// usable; until then no item may be asked anything.
    pub fn park(&mut self, items: &mut [ShellItem]) -> Result<()> {
        let desktop = unsafe { SHGetDesktopFolder()? };
        for i in items.iter_mut().filter(|i| i.parent.as_raw() == self.folder.as_raw()) {
            i.parent = desktop.clone();
        }
        self.folder = desktop;
        Ok(())
    }

    /// Subfolders only, and no more than `max` of them (UI-thread callers bound their work).
    pub fn subfolders_up_to(&self, max: usize) -> Result<Vec<ShellItem>> {
        self.enumerate_with(SHCONTF_FOLDERS.0, max, HWND::default())
    }

    /// `enumerate` with a window for the questions Windows asks on the way: "You don't currently have permission to
    /// access this folder", Continue (it changes the folder's permissions, through UAC). Only on a single-threaded
    /// apartment: on a multi-threaded one the shell asks nothing (measured 2026-12-16). The question is modal:
    /// `owner` is disabled until it is answered, and Cancel gives ERROR_CANCELLED.
    pub fn enumerate_asking(&self, owner: HWND) -> Result<Vec<ShellItem>> {
        self.enumerate_with(SHCONTF_FOLDERS.0 | SHCONTF_NONFOLDERS.0, usize::MAX, owner)
    }

    fn enumerate_with(&self, what: i32, max: usize, owner: HWND) -> Result<Vec<ShellItem>> {
        let mut e: Option<IEnumIDList> = None;
        // INCLUDEHIDDEN alone leaves out hidden system files (measured: folder tests); `is_shown` decides what the list shows.
        let flags = (what | SHCONTF_INCLUDEHIDDEN.0 | SHCONTF_INCLUDESUPERHIDDEN.0) as u32;
        unsafe { self.folder.EnumObjects(owner, flags, &mut e).ok()? };
        // S_FALSE with no enumerator means an empty folder.
        let Some(e) = e else { return Ok(Vec::new()) };

        let mut out = Vec::new();
        let mut batch: [*mut ITEMIDLIST; 256] = [ptr::null_mut(); 256];
        loop {
            let mut fetched = 0u32;
            let hr = unsafe { e.Next(&mut batch, Some(&mut fetched)) };
            if hr.is_err() || fetched == 0 {
                break;
            }
            for p in &batch[..fetched as usize] {
                out.push(ShellItem {
                    parent: self.folder.clone(),
                    pidl: unsafe { Pidl::from_raw(*p) },
                });
            }
            if out.len() >= max {
                break;
            }
        }
        if self.parsing_name == THIS_PC {
            self.append_known_folders(&mut out);
        }
        Ok(out)
    }

    /// shortcut: EnumObjects on This PC returns drives only; Explorer adds the folders registered under
    /// MyComputer\NameSpace itself, except the ones Windows 11 marks `HiddenByDefault`. Drop this if a Windows build
    /// starts enumerating them.
    fn append_known_folders(&self, out: &mut Vec<ShellItem>) {
        let mut seen: HashSet<String> = out.iter().map(|i| i.parsing_name()).collect();
        let path = w!(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\MyComputer\NameSpace");
        for guid in [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER]
            .into_iter()
            .flat_map(|root| visible_namespace_keys(root, path))
        {
            let full = HSTRING::from(format!("{THIS_PC}\\::{guid}"));
            let mut abs = ptr::null_mut();
            if unsafe { SHParseDisplayName(PCWSTR(full.as_ptr()), None, &mut abs, 0, None) }
                .is_err()
            {
                continue;
            }
            let abs = unsafe { Pidl::from_raw(abs) };
            let child = unsafe { Pidl::from_raw(ILClone(ILFindLastID(abs.as_ptr()))) };
            let item = ShellItem {
                parent: self.folder.clone(),
                pidl: child,
            };
            if !item.display_name().is_empty() && seen.insert(item.parsing_name()) {
                out.push(item);
            }
        }
    }

    /// The columns this folder shows by default (Name, Date modified, Type, Size for filesystem folders).
    pub fn columns(&self) -> Vec<Column> {
        self.columns_where(64, |state, index| {
            index == 0 || state.is_some_and(|s| s.0 & SHCOLSTATE_ONBYDEFAULT.0 != 0)
        })
    }

    /// The columns a header right-click offers: the defaults plus the other ones Explorer lists (not those it keeps
    /// for its "More..." dialog).
    pub fn menu_columns(&self) -> Vec<Column> {
        self.columns_where(64, in_menu)
    }

    /// Every column the folder names that the user could show: no hidden ones and none without a title (what the
    /// "More..." dialog lists). Slower than `menu_columns`: it asks the folder about up to `MAX_COLUMNS` indices.
    pub fn all_columns(&self) -> Vec<Column> {
        let mut cols = self.columns_where(MAX_COLUMNS, |state, index| {
            index == 0 || state.is_none_or(|s| s.0 & SHCOLSTATE_HIDDEN.0 == 0)
        });
        cols.retain(|c| !c.title.is_empty());
        cols
    }

    /// The columns at these shell indices (those the folder has and titles), in the order given, each once. Asks the
    /// folder about those indices only.
    pub fn columns_at(&self, indices: &[u32]) -> Vec<Column> {
        let Ok(f2) = self.folder.cast::<IShellFolder2>() else {
            return Vec::new();
        };
        let mut seen = HashSet::new();
        indices
            .iter()
            .filter(|&&i| seen.insert(i))
            .filter_map(|&i| column_at(&f2, i, |_| true).ok().flatten())
            .filter(|c| !c.title.is_empty())
            .collect()
    }

    fn columns_where(
        &self,
        limit: u32,
        keep: impl Fn(Option<SHCOLSTATE>, u32) -> bool,
    ) -> Vec<Column> {
        let mut cols = Vec::new();
        let Ok(f2) = self.folder.cast::<IShellFolder2>() else {
            return cols;
        };
        for index in 0..limit {
            // Err: the folder has no column at this index, nor past it.
            let Ok(col) = column_at(&f2, index, |state| keep(state, index)) else {
                break;
            };
            cols.extend(col);
        }
        cols
    }

    /// The property behind a shell column (what `ShellItem::property_time` reads for a date column).
    pub fn column_key(&self, column: u32) -> Option<PROPERTYKEY> {
        let mut key = PROPERTYKEY::default();
        unsafe { self.folder.cast::<IShellFolder2>().ok()?.MapColumnToSCID(column, &mut key) }
            .ok()
            .map(|_| key)
    }

    /// Shell-correct ordering by a column (folders first, locale-aware names, real dates and sizes).
    pub fn compare(&self, column: u32, a: &ShellItem, b: &ShellItem) -> std::cmp::Ordering {
        let hr = unsafe {
            self.folder
                .CompareIDs(LPARAM(column as isize), a.pidl.as_ptr(), b.pidl.as_ptr())
        };
        // A failure HRESULT is no ordering; decoding it would make sort_by's comparator inconsistent.
        if hr.is_err() {
            return std::cmp::Ordering::Equal;
        }
        // The low 16 bits of the HRESULT hold the signed comparison result.
        ((hr.0 & 0xFFFF) as i16).cmp(&0)
    }
}

/// How many column indices `all_columns` asks a folder about.
const MAX_COLUMNS: u32 = 1000;

/// The column at `index`: Err when the folder has none there, Ok(None) when `keep` (given its default state) says no.
fn column_at(
    f2: &IShellFolder2,
    index: u32,
    keep: impl Fn(Option<SHCOLSTATE>) -> bool,
) -> std::result::Result<Option<Column>, ()> {
    let mut sd = SHELLDETAILS::default();
    if unsafe { f2.GetDetailsOf(ptr::null(), index, &mut sd) }.is_err() {
        return Err(());
    }
    let state = unsafe { f2.GetDefaultColumnState(index) }.ok();
    if !keep(state) {
        return Ok(None);
    }
    let kind = SHCOLSTATE(state.map_or(0, |s| s.0 & SHCOLSTATE_TYPEMASK.0));
    // SHELLDETAILS is packed: copy the STRRET out before taking a reference.
    let mut ret = { sd.str };
    let title = unsafe { strret_to_string(&mut ret, ptr::null()) };
    // fmt 1 is LVCFMT_RIGHT (sizes, counts).
    Ok(Some(Column {
        index,
        title,
        width_chars: sd.cxChar,
        right_align: sd.fmt == 1,
        kind,
    }))
}

/// The `{GUID}` subkeys of `root\path` with whether each is `HiddenByDefault` (Windows 11 hides Documents, Music and
/// the like in This PC that way).
fn namespace_keys(root: HKEY, path: PCWSTR) -> Vec<(String, bool)> {
    let mut key = HKEY::default();
    if unsafe { RegOpenKeyExW(root, path, None, KEY_READ, &mut key) }.is_err() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for index in 0.. {
        let mut name = [0u16; 128];
        let mut len = name.len() as u32;
        if unsafe {
            RegEnumKeyExW(
                key,
                index,
                Some(PWSTR(name.as_mut_ptr())),
                &mut len,
                None,
                None,
                None,
                None,
            )
        }
        .is_err()
        {
            break;
        }
        let guid = String::from_utf16_lossy(&name[..len as usize]);
        let (mut hidden, mut cb) = (0u32, 4u32);
        let read = unsafe {
            RegGetValueW(
                key,
                &HSTRING::from(guid.as_str()),
                w!("HiddenByDefault"),
                RRF_RT_REG_DWORD,
                None,
                Some((&mut hidden as *mut u32).cast()),
                Some(&mut cb),
            )
        };
        if guid.starts_with('{') {
            out.push((guid, read.is_ok() && hidden == 1));
        }
    }
    let _ = unsafe { RegCloseKey(key) };
    out
}

fn visible_namespace_keys(root: HKEY, path: PCWSTR) -> Vec<String> {
    namespace_keys(root, path).into_iter().filter(|k| !k.1).map(|k| k.0).collect()
}

/// Whether the header menu offers a column: Name, the defaults, and any not hidden or kept for the "More..." dialog.
fn in_menu(state: Option<SHCOLSTATE>, index: u32) -> bool {
    index == 0
        || state.is_some_and(|s| {
            s.0 & SHCOLSTATE_ONBYDEFAULT.0 != 0
                || s.0 & (SHCOLSTATE_HIDDEN.0 | SHCOLSTATE_SECONDARYUI.0) == 0
        })
}

/// The errors after which a place the user asked for is tried once more with a window, so that Windows may ask: access
/// denied, a wrong password, a logon failure, a connection not made. Not a share or server that is not there.
pub fn windows_may_ask(code: windows::core::HRESULT) -> bool {
    // ERROR_ACCESS_DENIED, ERROR_INVALID_PASSWORD, ERROR_LOGON_FAILURE, ERROR_CONNECTION_UNAVAIL, ERROR_NOT_CONNECTED
    [5u32, 86, 1326, 1201, 2250]
        .iter()
        .any(|&e| code == windows::core::WIN32_ERROR(e).to_hresult())
}

/// `\\server\share` of a UNC place name; None for anything else (`\\?\`, `\\.\`, a server alone, a path, text that
/// `is_place_name` refuses).
pub fn share_of(name: &str) -> Option<&str> {
    let rest = name
        .strip_prefix(r"\\")
        .filter(|r| !r.starts_with(['?', '.']) && is_place_name(name))?;
    let mut parts = rest.splitn(3, '\\');
    let (server, share) = (parts.next()?, parts.next()?);
    (!server.is_empty() && !share.is_empty()).then(|| &name[..2 + server.len() + 1 + share.len()])
}

/// Connects to the share `name` is on, with Windows' sign-in box when it needs other credentials
/// (CONNECT_INTERACTIVE; not CONNECT_PROMPT, which asks even for a share that needs nothing: measured 2026-12-16).
/// Whether it is connected now; false for a name that is not on a share. Blocks while the box is up: not for a window's
/// thread. Not run against a share that wants other credentials (none here): built from the documentation.
pub fn connect_share(name: &str, owner: HWND) -> bool {
    use windows::Win32::NetworkManagement::WNet::{
        CONNECT_INTERACTIVE,
        NETRESOURCEW,
        RESOURCETYPE_DISK,
        WNetAddConnection3W,
    };
    let Some(share) = share_of(name) else {
        return false;
    };
    let remote = HSTRING::from(share);
    let res = NETRESOURCEW {
        dwType: RESOURCETYPE_DISK,
        lpRemoteName: PWSTR(remote.as_ptr() as *mut u16),
        ..Default::default()
    };
    unsafe {
        WNetAddConnection3W(
            Some(owner),
            &res,
            PCWSTR::null(),
            PCWSTR::null(),
            CONNECT_INTERACTIVE,
        )
    }
    .is_ok()
}

/// Convenience for the UI: open then list.
pub fn list(name: &str) -> Result<(ShellFolder, Vec<ShellItem>)> {
    let f = ShellFolder::parse(name)?;
    let items = f.enumerate()?;
    Ok((f, items))
}

#[cfg(test)]
mod tests {
    use windows::Win32::UI::Shell::Common::SHCOLSTATE_TYPE_STR;

    use super::*;
    use crate::com::ComInit;

    #[test]
    fn descending_first_by_type() {
        let c = |kind| Column {
            index: 0,
            title: String::new(),
            width_chars: 0,
            right_align: false,
            kind,
        };
        assert!(
            c(SHCOLSTATE_TYPE_INT).descending_first() && c(SHCOLSTATE_TYPE_DATE).descending_first()
        );
        assert!(!c(SHCOLSTATE_TYPE_STR).descending_first());
    }

    #[test]
    fn in_menu_rule() {
        let st = |s: SHCOLSTATE| Some(s);
        assert!(in_menu(st(SHCOLSTATE_ONBYDEFAULT), 3));
        assert!(in_menu(st(SHCOLSTATE(0)), 3));
        assert!(!in_menu(st(SHCOLSTATE_SECONDARYUI), 3));
        assert!(!in_menu(st(SHCOLSTATE_HIDDEN), 3));
        assert!(in_menu(
            st(SHCOLSTATE(
                SHCOLSTATE_ONBYDEFAULT.0 | SHCOLSTATE_SECONDARYUI.0
            )),
            3
        ));
        assert!(in_menu(None, 0));
        assert!(!in_menu(None, 5));
    }

    #[test]
    fn adopt_gives_libraries_their_names_here() {
        let _c = ComInit::sta();
        // The Libraries root and a library; none on a server image, and an empty one has nothing to look at.
        for lib in [
            r"::{031E4825-7B94-4DC3-B131-E946B44C8DD5}",
            r"::{031E4825-7B94-4DC3-B131-E946B44C8DD5}\Documents.library-ms",
        ] {
            if !ShellFolder::parse(lib).and_then(|f| f.enumerate()).is_ok_and(|v| !v.is_empty()) {
                continue;
            }
            let (mut f, mut items) = bound_elsewhere(std::path::Path::new(lib));
            f.adopt(&mut items).unwrap();
            assert!(
                !items[0].display_name().is_empty() && !items[0].in_folder_name().is_empty(),
                "{lib}: rebound here, it answers"
            );
            assert!(f.enumerate().is_ok(), "{lib}");
        }
    }

    /// Binds `name` and lists it on an MTA thread, as the app's loader does.
    fn bound_elsewhere(name: &std::path::Path) -> (ShellFolder, Vec<ShellItem>) {
        let name = name.to_str().unwrap().to_string();
        let addr = std::thread::spawn(move || {
            let _c = ComInit::mta();
            let f = ShellFolder::parse(&name).unwrap();
            let items = f.enumerate().unwrap();
            Box::into_raw(Box::new((f, items))) as usize
        })
        .join()
        .unwrap();
        // The MTA ended with its thread; the shell keeps the objects alive (the app's loader thread ends too).
        *unsafe { Box::from_raw(addr as *mut (ShellFolder, Vec<ShellItem>)) }
    }

    #[test]
    fn adopt_rebinds_only_a_folder_this_thread_cannot_call() {
        let _c = ComInit::sta();
        let dir = std::env::temp_dir().join(format!("rexplorer-test-adopt-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), b"x").unwrap();
        // An empty .zip, as New > Compressed (zipped) Folder makes it: the end-of-central-directory record alone.
        let zip = dir.join("e.zip");
        std::fs::write(&zip, [b"PK\x05\x06".as_slice(), &[0u8; 18]].concat()).unwrap();

        let (mut f, mut items) = bound_elsewhere(&dir);
        let before = f.folder.as_raw();
        f.adopt(&mut items).unwrap();
        assert_eq!(
            f.folder.as_raw(),
            before,
            "a file system folder works from any thread"
        );
        assert!(items.iter().any(|i| i.file_name() == "a.txt"));

        let (mut z, mut none) = bound_elsewhere(&zip);
        assert!(z.enumerate().is_err(), "zipfldr refuses another thread");
        z.adopt(&mut none).unwrap();
        assert!(z.enumerate().is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_parked_listing_keeps_nothing_of_its_thread_and_answers_after_rebind() {
        let _c = ComInit::sta();
        let dir = std::env::temp_dir().join(format!("rexplorer-test-park-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), b"x").unwrap();
        let path = dir.to_str().unwrap().to_string();
        // As the app's FTP loader does: bound and listed on a single-threaded apartment that ends with its thread.
        let addr = std::thread::spawn(move || {
            let _c = ComInit::sta();
            let mut f = ShellFolder::parse(&path).unwrap();
            let mut items = f.enumerate().unwrap();
            let bound = f.folder.as_raw();
            f.park(&mut items).unwrap();
            assert!(
                f.folder.as_raw() != bound
                    && items.iter().all(|i| i.parent.as_raw() == f.folder.as_raw()),
                "no reference to the worker's object is left"
            );
            Box::into_raw(Box::new((f, items))) as usize
        })
        .join()
        .unwrap();
        let (mut f, mut items) =
            *unsafe { Box::from_raw(addr as *mut (ShellFolder, Vec<ShellItem>)) };
        let parked = f.folder.as_raw();
        f.rebind(&mut items).unwrap();
        assert!(
            f.folder.as_raw() != parked
                && items.iter().all(|i| i.parent.as_raw() == f.folder.as_raw()),
            "bound again here"
        );
        assert!(items.iter().any(|i| i.file_name() == "a.txt"));
        assert!(f.enumerate().is_ok_and(|v| v.len() == items.len()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn menu_columns_extend_the_defaults() {
        let _c = ComInit::sta();
        let dir =
            std::env::temp_dir().join(format!("rexplorer-test-menucols-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = ShellFolder::parse(dir.to_str().unwrap()).unwrap();
        let (defaults, menu) = (f.columns(), f.menu_columns());
        let _ = std::fs::remove_dir_all(&dir);
        assert!(defaults.iter().all(|d| menu.iter().any(|m| m.index == d.index)));
        assert!(menu.len() > defaults.len());
        assert_eq!(menu[0].index, 0);
    }

    #[test]
    fn every_column_includes_ones_the_menu_leaves_out_and_asks_by_index() {
        let _c = ComInit::sta();
        let dir =
            std::env::temp_dir().join(format!("rexplorer-test-allcols-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = ShellFolder::parse(dir.to_str().unwrap()).unwrap();
        let (menu, all) = (f.menu_columns(), f.all_columns());
        let extra = all
            .iter()
            .find(|c| !menu.iter().any(|m| m.index == c.index))
            .expect("a column the menu leaves out")
            .clone();
        let by_index = f.columns_at(&[extra.index, 0, extra.index]);
        let none = f.columns_at(&[100_000]);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(
            all.len() > menu.len() && all.iter().all(|c| !c.title.is_empty()),
            "{} of {}",
            all.len(),
            menu.len()
        );
        assert!(all.windows(2).all(|w| w[0].index < w[1].index) && all[0].index == 0);
        let got: Vec<(u32, &str)> = by_index.iter().map(|c| (c.index, c.title.as_str())).collect();
        assert_eq!(
            got,
            [(extra.index, extra.title.as_str()), (0, all[0].title.as_str())],
            "in the order asked, each once"
        );
        assert!(none.is_empty(), "no such column");
    }

    #[test]
    fn the_shared_sort_never_panics_and_matches_sort_by_on_a_total_order() {
        use std::cmp::Ordering;
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut rnd = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for n in [0usize, 1, 2, 3, 7, 31, 32, 33, 100, 1000] {
            let v: Vec<u64> = (0..n).map(|_| rnd() % 50).collect();
            let is_perm = |o: &[usize]| {
                let mut s = o.to_vec();
                s.sort_unstable();
                s == (0..n).collect::<Vec<_>>()
            };
            // Random, always Less, cyclic: each gives a permutation, no panic.
            let mut r2 = rnd();
            assert!(
                is_perm(&sort_order(&v, |_, _| {
                    r2 = r2.wrapping_mul(6364136223846793005).wrapping_add(1);
                    [Ordering::Less, Ordering::Equal, Ordering::Greater][(r2 >> 33) as usize % 3]
                })),
                "random {n}"
            );
            assert!(
                is_perm(&sort_order(&v, |_, _| Ordering::Less)),
                "always Less {n}"
            );
            assert!(
                is_perm(&sort_order(&v, |a, b| ((a % 3 + 3 - b % 3) % 3).cmp(&1))),
                "cyclic {n}"
            );
            // A total order, with ties: the same as the standard stable sort.
            let mut want: Vec<(u64, usize)> = v.iter().copied().zip(0..).collect();
            want.sort_by_key(|x| x.0);
            let mut got = want.clone();
            got.reverse();
            got.sort_by_key(|x| x.1);
            stable_sort_by(&mut got, |a, b| a.0.cmp(&b.0));
            assert_eq!(got, want, "{n}");
        }
        // 100,000 rows against the standard sort, same comparison (the speed limit is 1.2 times).
        let v: Vec<u64> = (0..100_000).map(|_| rnd()).collect();
        let t = std::time::Instant::now();
        let mut a = v.clone();
        a.sort();
        let std_time = t.elapsed();
        let t = std::time::Instant::now();
        let mut b = v.clone();
        stable_sort_by(&mut b, |x, y| x.cmp(y));
        let ours = t.elapsed();
        assert_eq!(a, b);
        // Counted in comparisons, which is what a shell listing pays for: random, and already in order.
        let count = |v: &[u64], ours: bool| {
            let mut n = 0usize;
            let mut c = v.to_vec();
            if ours {
                stable_sort_by(&mut c, |x, y| {
                    n += 1;
                    x.cmp(y)
                })
            } else {
                c.sort_by(|x, y| {
                    n += 1;
                    x.cmp(y)
                })
            }
            n
        };
        let (rs, ro, ss, so) = (
            count(&v, false),
            count(&v, true),
            count(&a, false),
            count(&a, true),
        );
        println!(
            "100000 rows: sort_by {std_time:?}, stable_sort_by {ours:?}; comparisons random {rs} vs {ro}, in order {ss} vs {so}"
        );
        assert!(
            ro as f64 <= rs as f64 * 1.2 && so <= ss * 2,
            "{rs} {ro} {ss} {so}"
        );
    }

    #[test]
    fn only_a_share_is_connected_and_only_some_errors_ask() {
        assert_eq!(share_of(r"\\srv\share"), Some(r"\\srv\share"));
        assert_eq!(share_of(r"\\srv\share\a\b"), Some(r"\\srv\share"));
        for none in [
            r"\\srv",
            r"\\srv\",
            r"\\?\C:\x",
            r"\\.\pipe\x",
            r"C:\x",
            "shell:Downloads",
            r"\\srv\s:x",
            r"\\\x",
        ] {
            assert_eq!(share_of(none), None, "{none}");
        }
        assert!(
            !connect_share(r"C:\Windows", HWND::default()),
            "not a share: nothing is asked"
        );
        let code = |e: u32| windows::core::WIN32_ERROR(e).to_hresult();
        assert!([5, 86, 1326, 1201, 2250].into_iter().all(|e| windows_may_ask(code(e))));
        // ERROR_BAD_NETPATH, ERROR_BAD_NET_NAME, not found, ERROR_CANCELLED: nothing to sign in to, or answered already.
        assert!([53, 67, 2, 3, 1223].into_iter().all(|e| !windows_may_ask(code(e))));
    }

    #[test]
    fn text_that_names_a_link_is_not_a_place() {
        // Judged on the text only: nothing here is parsed or started.
        for bad in [
            "ms-msdt:/id PCWDiagnostic",
            "MS-MSDT:x",
            "search-ms:query=x&crumb=location:\\\\h\\s",
            "javascript:alert(1)",
            "vbscript:x",
            "http://example.com",
            "ms-settings:display",
            "calculator:",
            " ms-msdt:x",
            "\"ms-msdt:x\"",
            "x.cmd::$DATA",
            "C:\\w\\x.cmd::$DATA",
            "C:\\w\\a.txt:y.cmd",
            "\\\\srv\\share\\a:b",
            "\\\\?\\C:\\a:b",
            "sub\\..\\ms-msdt:x",
            "C:\\w\\x\nshell:x",
        ] {
            assert!(!is_place_name(bad), "{bad:?}");
        }
        for good in [
            "C:\\",
            "C:",
            "C:\\Users\\a b\\x.zip",
            "C:\\w\\a.rar\\dir",
            "\\\\srv\\share",
            "\\\\?\\C:\\Windows",
            "shell:MyComputerFolder",
            "SHELL:Downloads",
            "::{20D04FE0-3AEA-1069-A2D8-08002B30309D}\\\\\\?\\usb#vid_1&pid_2#3#{6ac27878-a6fa-4155-ba85-f98f491d4f33}",
            "ftp://u@127.0.0.1:2121/a",
            "FTPS://h/",
            "sftp://h:22/x",
            "file:///C:/Windows",
            "Documents",
        ] {
            assert!(is_place_name(good), "{good:?}");
        }
    }

    #[test]
    fn only_what_the_shell_calls_a_folder_opens() {
        let _c = ComInit::sta();
        // An unregistered scheme (`rexprobe-none:` exists nowhere): the shell parses it to a link item that binds as a
        // folder object but is only browsable. Built from its PIDL, past the text check.
        let wide = HSTRING::from("rexprobe-none:x");
        let mut abs = ptr::null_mut();
        unsafe { SHParseDisplayName(PCWSTR(wide.as_ptr()), None, &mut abs, 0, None) }.unwrap();
        let link = unsafe { Pidl::from_raw(abs) };
        assert!(
            ShellFolder::from_pidl(&link).is_err(),
            "a link item is not a place"
        );
        assert!(ShellFolder::parse("rexprobe-none:x").is_err());
        // A file is not a place either; its folder is.
        let exe = std::env::current_exe().unwrap();
        assert!(ShellFolder::parse(exe.to_str().unwrap()).is_err());
        // What must keep opening.
        let dir = std::env::temp_dir().join(format!("rexplorer-gate-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file_url = format!("file:///{}", dir.display().to_string().replace('\\', "/"));
        for name in [
            "shell:MyComputerFolder",
            "shell:RecycleBinFolder",
            "shell:ControlPanelFolder",
            "::{20D04FE0-3AEA-1069-A2D8-08002B30309D}",
            "shell:Downloads",
            "C:\\",
            dir.to_str().unwrap(),
            &file_url,
        ] {
            assert!(ShellFolder::parse(name).is_ok(), "{name}");
        }
        // env: places a Windows install may not have — Home and Gallery namespaces
        // (Gallery is Windows 11), Libraries, Control Panel subpages, Network places,
        // and \\localhost when the SMB server service is off. Where they resolve they
        // must open; the sidebar already treats the namespace rows as optional.
        for optional in [
            "shell:::{F874310E-B6B7-47DC-BC84-B9E6B38F5903}",
            "shell:::{E88865EA-0E1C-4E20-9AA6-EDCD0212C87C}",
            "shell:NetworkPlacesFolder",
            "::{26EE0668-A00A-44D7-9371-BEB064C98683}\\0\\::{BB06C0E4-D293-4F75-8A90-CB05B6477EEE}",
            "::{21EC2020-3AEA-1069-A2DD-08002B30309D}",
            "shell:Libraries",
            "shell:Libraries\\Documents.library-ms",
            "\\\\localhost",
        ] {
            if let Ok(f) = ShellFolder::parse(optional) {
                assert!(!f.parsing_name.is_empty(), "{optional}");
            }
        }
        assert!(ShellFolder::desktop().is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn every_call_that_starts_something_is_a_known_one() {
        // Navigation reaches the shell only through ShellFolder (the gate above); what starts a program or hands a name
        // to Explorer is listed here, each with what it is given. A new one fails this test until it is judged.
        let known: &[(&str, &str, usize)] = &[
            ("app/src/address_run.rs", "shell_open(", 1), // what the user typed, by classify's rules; one caller
            ("app/src/instance.rs", "ShellExecute", 2), // the terminal by its full path; a file extracted from an archive
            ("app/src/main.rs", "ShellExecute", 1),     // the fixed release page
            ("app/src/main.rs", "open_in_explorer(", 2), // the tab shown (Ctrl+Shift+E); --recover after ShellFolder::parse
            ("app/src/main.rs", "run_explorer(", 1), // --recover with no place: Explorer's own start
            ("app/src/source.rs", "open_in_explorer(", 1), // a loaded place the embedded view could not show
            ("core/src/browser.rs", "BrowseToIDList(", 1), // a loaded place (Source::Browser)
            ("core/src/fallback.rs", "ShellExecute", 2), // open_in_explorer and shell_open themselves
            ("core/src/fallback.rs", "run_explorer(", 1), // an `/idlist` command line, rebuilt by cli::forward_of
            ("core/src/fallback.rs", "shell_open(", 1), // a command line that is one link alone (cli::forward_of)
        ];
        let crates =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().to_path_buf();
        let mut found = Vec::new();
        for dir in ["app/src", "core/src"] {
            for entry in std::fs::read_dir(crates.join(dir))
                .unwrap()
                .flatten()
                .filter(|e| e.path().extension().is_some_and(|x| x == "rs"))
            {
                let text = std::fs::read_to_string(entry.path()).unwrap();
                let code = text.split("mod tests {").next().unwrap_or("");
                let name = format!("{dir}/{}", entry.file_name().to_string_lossy());
                for word in [
                    "ShellExecute",
                    "open_in_explorer(",
                    "run_explorer(",
                    "BrowseToIDList(",
                    "shell_open(",
                ] {
                    let calls = code
                        .lines()
                        .map(str::trim_start)
                        .filter(|l| {
                            !l.starts_with("//")
                                && !l.starts_with("use ")
                                && !l.starts_with("pub fn")
                                && !l.starts_with("fn ")
                        })
                        .map(|l| {
                            l.matches(word)
                                .filter(|_| {
                                    word.ends_with('(')
                                        || l.contains(&format!("{word}W("))
                                        || l.contains(&format!("{word}ExW("))
                                })
                                .count()
                        })
                        .sum::<usize>();
                    if calls > 0 {
                        found.push((name.clone(), word, calls));
                    }
                }
            }
        }
        found.sort();
        let mut want: Vec<(String, &str, usize)> =
            known.iter().map(|(f, w, n)| (f.to_string(), *w, *n)).collect();
        want.sort();
        assert_eq!(found, want);
    }

    #[test]
    fn parses_windows_dir() {
        let _c = ComInit::sta();
        let f = ShellFolder::parse(r"C:\Windows").unwrap();
        assert_eq!(f.name, "Windows");
        assert_eq!(f.parsing_name, r"C:\Windows");
        assert_eq!(f.editing_name, r"C:\Windows");
        assert_eq!(f.parent().unwrap().parsing_name, r"C:\");
    }

    #[test]
    fn enumerates_temp_dir_contents() {
        let _c = ComInit::sta();
        let dir = std::env::temp_dir().join(format!("rexplorer-test-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        for n in ["a.txt", "b.txt", "c.txt"] {
            std::fs::write(dir.join(n), b"x").unwrap();
        }
        let (f, mut items) = list(dir.to_str().unwrap()).unwrap();
        // Display names follow the user's "hide extensions for known file types" setting.
        let bare = |s: String| s.trim_end_matches(".txt").to_string();
        items.sort_by(|a, b| f.compare(0, a, b));
        let names: Vec<(String, bool)> =
            items.iter().map(|i| (bare(i.display_name()), i.is_folder())).collect();
        // Column titles are localized; filesystem folders always expose Name, Size, Type, Date modified.
        let cols = f.columns();
        assert!(cols.len() >= 4, "{} columns", cols.len());
        let a = items.iter().find(|i| bare(i.display_name()) == "a").unwrap();
        let size_of_a = a.detail(cols[1].index);
        let sizes = (
            a.size(),
            items.iter().find(|i| i.is_folder()).unwrap().size(),
        );
        std::fs::remove_dir_all(&dir).unwrap();
        // Folders sort first.
        assert_eq!(
            names,
            vec![
                ("sub".into(), true),
                ("a".into(), false),
                ("b".into(), false),
                ("c".into(), false)
            ]
        );
        assert_eq!(cols[0].kind, SHCOLSTATE_TYPE_STR, "Name");
        assert!(
            cols.iter().any(|c| c.kind == SHCOLSTATE_TYPE_DATE),
            "a date column"
        );
        assert!(size_of_a.starts_with("1 "), "size text: {size_of_a:?}");
        assert_eq!(sizes, (Some(1), Some(0)), "the shell reports 0 for folders");
    }

    #[test]
    fn enumerate_returns_hidden_and_protected_files_and_is_shown_filters_them() {
        use windows::Win32::Storage::FileSystem::{
            FILE_ATTRIBUTE_HIDDEN,
            FILE_ATTRIBUTE_SYSTEM,
            SetFileAttributesW,
        };
        let _c = ComInit::sta();
        let dir =
            std::env::temp_dir().join(format!("rexplorer-test-protected-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (n, attrs) in [
            ("plain.txt", 0),
            ("hid.txt", FILE_ATTRIBUTE_HIDDEN.0),
            (
                "prot.txt",
                FILE_ATTRIBUTE_HIDDEN.0 | FILE_ATTRIBUTE_SYSTEM.0,
            ),
        ] {
            std::fs::write(dir.join(n), b"x").unwrap();
            if attrs != 0 {
                unsafe {
                    SetFileAttributesW(
                        &HSTRING::from(dir.join(n).as_os_str()),
                        windows::Win32::Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES(attrs),
                    )
                }
                .unwrap();
            }
        }
        let (_, items) = list(dir.to_str().unwrap()).unwrap();
        let shown = |sh, sp| {
            let mut v: Vec<String> =
                items.iter().filter(|i| i.is_shown(sh, sp)).map(|i| i.file_name()).collect();
            v.sort();
            v
        };
        let (all, hidden_only, none) = (shown(true, true), shown(true, false), shown(false, false));
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(
            all,
            ["hid.txt", "plain.txt", "prot.txt"],
            "enumerate returns protected files"
        );
        assert_eq!(hidden_only, ["hid.txt", "plain.txt"]);
        assert_eq!(none, ["plain.txt"]);
    }

    #[test]
    fn file_time_matches_fs() {
        let _c = ComInit::sta();
        let dir = std::env::temp_dir().join(format!("rexplorer-time-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.txt");
        std::fs::write(&file, b"x").unwrap();
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(40 * 86_400);
        std::fs::File::options()
            .write(true)
            .open(&file)
            .unwrap()
            .set_modified(old)
            .unwrap();
        let (f, items) = list(dir.to_str().unwrap()).unwrap();
        let date = f
            .columns()
            .into_iter()
            .find(|c| c.kind == SHCOLSTATE_TYPE_DATE)
            .expect("a date column");
        let key = f.column_key(date.index).expect("its property");
        let ft = items[0].property_time(&key).expect("a date");
        let unix = ((ft.dwHighDateTime as u64) << 32 | ft.dwLowDateTime as u64) / 10_000_000
            - 11_644_473_600;
        let fs = std::fs::metadata(&file)
            .unwrap()
            .modified()
            .unwrap()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(unix.abs_diff(fs) <= 2, "shell {unix} vs fs {fs}");
    }

    #[test]
    fn virtual_folders_open_and_enumerate() {
        let _c = ComInit::sta();
        for name in ["shell:MyComputerFolder", "shell:RecycleBinFolder"] {
            let (f, items) = list(name).unwrap();
            assert!(!f.columns().is_empty(), "{name} has columns");
            let _ = items.len();
        }
    }

    #[test]
    fn this_pc_lists_drives_and_no_hidden_by_default_folders() {
        let _c = ComInit::sta();
        let (_, items) = list("shell:MyComputerFolder").unwrap();
        let names: Vec<String> = items.iter().map(|i| i.display_name()).collect();
        assert!(
            items.iter().any(|i| i.parsing_name() == r"C:\"),
            "{names:?}"
        );
        // The folders Windows 11 marks HiddenByDefault stay out; where the keys are absent there is nothing to check.
        let all = namespace_keys(
            HKEY_LOCAL_MACHINE,
            w!(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\MyComputer\NameSpace"),
        );
        for (guid, _) in all.iter().filter(|k| k.1) {
            assert!(
                items
                    .iter()
                    .all(|i| !i.parsing_name().eq_ignore_ascii_case(&format!("::{guid}"))),
                "{guid} is hidden by default: {names:?}"
            );
        }
        assert!(items.iter().all(|i| i.is_folder()), "{names:?}");
    }

    #[test]
    fn hidden_by_default_keys_are_skipped() {
        use windows::Win32::System::Registry::{
            REG_DWORD,
            REG_OPTION_VOLATILE,
            RegCreateKeyExW,
            RegDeleteKeyW,
            RegSetValueExW,
        };
        // Not below Software\rexplorer-test: a volatile key there would refuse the keys the install checks make.
        let base = format!(r"Software\rexplorer-hidden-keys-{}", std::process::id());
        let make = |name: &str, hidden: Option<u32>| unsafe {
            let mut k = HKEY::default();
            let sub = HSTRING::from(format!(r"{base}\{name}"));
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                &sub,
                None,
                PCWSTR::null(),
                REG_OPTION_VOLATILE,
                KEY_READ | windows::Win32::System::Registry::KEY_WRITE,
                None,
                &mut k,
                None,
            )
            .ok()
            .unwrap();
            if let Some(v) = hidden {
                RegSetValueExW(
                    k,
                    w!("HiddenByDefault"),
                    None,
                    REG_DWORD,
                    Some(&v.to_le_bytes()),
                )
                .ok()
                .unwrap();
            }
            let _ = RegCloseKey(k);
        };
        make("{A}", Some(1));
        make("{B}", Some(0));
        make("{C}", None);
        make("NotAGuid", None);
        let wbase = HSTRING::from(base.as_str());
        let mut seen = visible_namespace_keys(HKEY_CURRENT_USER, PCWSTR(wbase.as_ptr()));
        seen.sort();
        for sub in ["{A}", "{B}", "{C}", "NotAGuid", ""] {
            let _ = unsafe {
                RegDeleteKeyW(
                    HKEY_CURRENT_USER,
                    &HSTRING::from(format!(r"{base}\{sub}").trim_end_matches('\\')),
                )
            };
        }
        assert_eq!(seen, ["{B}", "{C}"]);
    }

    #[test]
    fn this_pc_details_show_total_and_free_space_of_c_by_default() {
        use windows::Win32::Foundation::PROPERTYKEY;
        use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
        use windows::core::GUID;
        let _c = ComInit::sta();
        let (pc, items) = list("shell:MyComputerFolder").unwrap();
        let c = items.iter().find(|i| i.parsing_name() == r"C:\").expect("C: listed");
        let fmtid = GUID::from_u128(0x9B174B35_40FF_11D2_A27E_00C04FC30871);
        let shown = pc.columns();
        // System.Capacity is pid 3, System.FreeSpace pid 2.
        let of = |pid| {
            shown
                .iter()
                .find(|col| {
                    pc.column_key(col.index)
                        .is_some_and(|k: PROPERTYKEY| k.fmtid == fmtid && k.pid == pid)
                })
                .expect("on by default")
        };
        let gb = |text: String| {
            let digits: String = text
                .chars()
                .take_while(|ch| ch.is_ascii_digit() || *ch == '.' || *ch == ',')
                .collect();
            let n: f64 = digits.replace(',', ".").parse().expect(&text);
            n * match text
                .trim_start_matches(|ch: char| ch.is_ascii_digit() || ch == '.' || ch == ',')
                .trim()
            {
                "TB" => 1024.0,
                "GB" => 1.0,
                "MB" => 1.0 / 1024.0,
                u => panic!("{u}"),
            }
        };
        let (total, free) = (gb(c.detail(of(3).index)), gb(c.detail(of(2).index)));
        let (mut t, mut f) = (0u64, 0u64);
        unsafe { GetDiskFreeSpaceExW(w!(r"C:\"), None, Some(&mut t), Some(&mut f)).unwrap() };
        let g = |b: u64| b as f64 / (1u64 << 30) as f64;
        assert!(
            (total - g(t)).abs() < 1.0 && (free - g(f)).abs() < 1.0,
            "shell {total}/{free} GB, system {}/{}",
            g(t),
            g(f)
        );
    }

    #[test]
    fn child_folder_opens_and_parent_returns() {
        let _c = ComInit::sta();
        let (pc, items) = list("shell:MyComputerFolder").unwrap();
        let c = items.iter().find(|i| i.parsing_name() == r"C:\").expect("C: drive listed");
        assert!(c.is_folder());
        let drive = pc.child(c).unwrap();
        assert_eq!(drive.parsing_name, r"C:\");
        assert!(!drive.enumerate().unwrap().is_empty());
        assert_eq!(drive.parent().unwrap().parsing_name, pc.parsing_name);
        // Root of the namespace: This PC's parent is the desktop, whose parent is None.
        assert!(pc.parent().unwrap().parent().is_none());
    }

    /// Read only: the shell's desktop root shows what is in the user's and in the public Desktop folder.
    #[test]
    fn desktop_root_merges_user_and_public_desktops() {
        use windows::Win32::UI::Shell::{FOLDERID_Desktop, FOLDERID_PublicDesktop};
        let _c = ComInit::sta();
        let shown: Vec<String> = ShellFolder::desktop()
            .unwrap()
            .enumerate()
            .unwrap()
            .iter()
            .map(|i| i.parsing_name().to_lowercase())
            .collect();
        for id in [&FOLDERID_Desktop, &FOLDERID_PublicDesktop] {
            let dir = crate::install::known_folder(id).unwrap();
            for e in std::fs::read_dir(&dir).unwrap().flatten() {
                let attrs =
                    std::os::windows::fs::MetadataExt::file_attributes(&e.metadata().unwrap());
                if attrs & (2 | 4) == 0 {
                    let p = e.path().display().to_string().to_lowercase();
                    assert!(
                        shown.contains(&p),
                        "{p} missing from the desktop root: {shown:?}"
                    );
                }
            }
        }
    }
}

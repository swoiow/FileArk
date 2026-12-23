use std::collections::HashSet;
use std::ptr;

use windows::Win32::Foundation::{
    E_ABORT,
    E_UNEXPECTED,
    HWND,
    LPARAM,
    PROPERTYKEY,
    RPC_E_WRONG_THREAD,
};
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

    /// Bind an already-enumerated parent on the current COM apartment,
    /// without reading display names a second time. No COM pointer crosses
    /// the transport: the PIDL is the stable namespace identity.
    pub fn bind_pidl(pidl: &Pidl) -> Result<IShellFolder> {
        let item: IShellItem = unsafe { SHCreateItemFromIDList(pidl.as_ptr())? };
        if !is_folder_item(&item) {
            return Err(not_a_place());
        }
        unsafe { item.BindToHandler(None, &BHID_SFObject) }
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
        self.enumerate_cancellable(&|| false)
    }

    /// Collect a full listing while checking cancellation between shell batches.
    pub fn enumerate_cancellable(&self, cancelled: &dyn Fn() -> bool) -> Result<Vec<ShellItem>> {
        self.enumerate_with(
            SHCONTF_FOLDERS.0 | SHCONTF_NONFOLDERS.0,
            usize::MAX,
            HWND::default(),
            cancelled,
        )
    }

    /// List Network items as they arrive, including hidden items.
    pub fn enumerate_navigation(&self, each: impl FnMut(ShellItem) -> bool) -> Result<()> {
        let flags = (SHCONTF_FOLDERS.0
            | SHCONTF_NONFOLDERS.0
            | SHCONTF_INCLUDEHIDDEN.0
            | SHCONTF_NAVIGATION_ENUM.0) as u32;
        self.enumerate_raw(flags, HWND::default(), usize::MAX, 1, each).map(|_| ())
    }

    /// Streams a bounded passive listing without an owner window (no permission prompts).
    /// Returns true when the raw item budget was reached or the callback stopped enumeration.
    /// A provider failure is an error, not an empty folder.
    pub fn enumerate_preview(
        &self,
        max: usize,
        each: impl FnMut(ShellItem) -> bool,
    ) -> Result<bool> {
        self.enumerate_raw(Self::listing_flags(), HWND::default(), max, 1, each)
    }

    fn listing_flags() -> u32 {
        (SHCONTF_FOLDERS.0
            | SHCONTF_NONFOLDERS.0
            | SHCONTF_INCLUDEHIDDEN.0
            | SHCONTF_INCLUDESUPERHIDDEN.0) as u32
    }

    /// Stream ordinary listings in bounded batches; This PC retains its
    /// special synthetic registered-folder entries and deduplication.
    pub fn enumerate_stream(&self, mut each: impl FnMut(ShellItem) -> bool) -> Result<()> {
        if self.parsing_name == THIS_PC {
            for item in self.enumerate()? {
                if !each(item) {
                    break;
                }
            }
            return Ok(());
        }
        self.enumerate_raw(
            Self::listing_flags(),
            HWND::default(),
            usize::MAX,
            256,
            each,
        )
        .map(|_| ())
    }

    fn enumerate_raw(
        &self,
        flags: u32,
        owner: HWND,
        max: usize,
        batch_size: usize,
        mut each: impl FnMut(ShellItem) -> bool,
    ) -> Result<bool> {
        if max == 0 {
            return Ok(true);
        }
        let mut e: Option<IEnumIDList> = None;
        // SAFETY: the shell owns the enumerator; out receives the transferred reference.
        unsafe { self.folder.EnumObjects(owner, flags, &mut e).ok()? };
        let Some(e) = e else { return Ok(false) };
        let mut remaining = max;
        while remaining != 0 {
            let mut batch: [*mut ITEMIDLIST; 256] = [ptr::null_mut(); 256];
            let request = remaining.min(batch_size).min(batch.len());
            let mut fetched = 0u32;
            // SAFETY: the initialized output slice holds exactly request pointer slots.
            let hr = unsafe { e.Next(&mut batch[..request], Some(&mut fetched)) };
            // Take ownership before examining the HRESULT or invoking callbacks;
            // early returns (including cancellation) release every returned PIDL.
            let owned = batch[..request]
                .iter()
                .filter(|p| !p.is_null())
                // SAFETY: non-null slots returned by Next transfer their allocated PIDL to us.
                .map(|p| unsafe { Pidl::from_raw(*p) })
                .collect::<Vec<_>>();
            hr.ok()?;
            if fetched as usize != owned.len() || owned.len() > request {
                return Err(E_UNEXPECTED.into());
            }
            if owned.is_empty() {
                return Ok(false);
            }
            remaining -= owned.len();
            for pidl in owned {
                if !each(ShellItem {
                    parent: self.folder.clone(),
                    pidl,
                }) {
                    return Ok(true);
                }
            }
            // Shell namespace providers can return a short, nonempty batch
            // before the enumeration is exhausted. Continue until Next returns
            // zero items, the exact budget is reached, or the callback stops.
        }
        Ok(true)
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
        self.enumerate_with(SHCONTF_FOLDERS.0, max, HWND::default(), &|| false)
    }

    /// `enumerate` with a window for the questions Windows asks on the way: "You don't currently have permission to
    /// access this folder", Continue (it changes the folder's permissions, through UAC). Only on a single-threaded
    /// apartment: on a multi-threaded one the shell asks nothing (measured 2026-12-16). The question is modal:
    /// `owner` is disabled until it is answered, and Cancel gives ERROR_CANCELLED.
    pub fn enumerate_asking(&self, owner: HWND) -> Result<Vec<ShellItem>> {
        self.enumerate_with(
            SHCONTF_FOLDERS.0 | SHCONTF_NONFOLDERS.0,
            usize::MAX,
            owner,
            &|| false,
        )
    }

    fn enumerate_with(
        &self,
        what: i32,
        max: usize,
        owner: HWND,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Vec<ShellItem>> {
        if cancelled() {
            return Err(E_ABORT.into());
        }
        let flags = (what | SHCONTF_INCLUDEHIDDEN.0 | SHCONTF_INCLUDESUPERHIDDEN.0) as u32;
        let mut out = Vec::new();
        self.enumerate_raw(flags, owner, max, 256, |item| {
            if cancelled() {
                return false;
            }
            out.push(item);
            true
        })?;
        if cancelled() {
            return Err(E_ABORT.into());
        }
        if self.parsing_name == THIS_PC && out.len() < max {
            self.append_known_folders(&mut out, max, cancelled);
        }
        if cancelled() {
            return Err(E_ABORT.into());
        }
        Ok(out)
    }

    /// shortcut: EnumObjects on This PC returns drives only; Explorer adds the folders registered under
    /// MyComputer\NameSpace itself, except the ones Windows 11 marks `HiddenByDefault`. Drop this if a Windows build
    /// starts enumerating them.
    fn append_known_folders(
        &self,
        out: &mut Vec<ShellItem>,
        max: usize,
        cancelled: &dyn Fn() -> bool,
    ) {
        let mut seen: HashSet<String> = out.iter().map(|i| i.parsing_name()).collect();
        let path = w!(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\MyComputer\NameSpace");
        for guid in [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER]
            .into_iter()
            .flat_map(|root| visible_namespace_keys(root, path))
        {
            if out.len() >= max || cancelled() {
                break;
            }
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
#[path = "folder_tests.rs"]
mod tests;

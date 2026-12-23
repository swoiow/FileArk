//! The shell's own folder tree (NamespaceTreeControl) hosted as a child window.
use std::sync::{Arc, Mutex};

use windows::Win32::Foundation::{E_NOTIMPL, HWND, LPARAM, POINTL, RECT, S_FALSE, WPARAM};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, IDataObject};
use windows::Win32::System::Ole::{
    DROPEFFECT,
    IDropTarget,
    IDropTarget_Impl,
    IOleWindow,
    RegisterDragDrop,
    RevokeDragDrop,
};
use windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS;
use windows::Win32::UI::Controls::{TVGN_CARET, TVM_SELECTITEM};
use windows::Win32::UI::Shell::{
    IContextMenu,
    INameSpaceTreeControl2,
    INameSpaceTreeControlDropHandler,
    INameSpaceTreeControlDropHandler_Impl,
    INameSpaceTreeControlEvents,
    INameSpaceTreeControlEvents_Impl,
    IShellItem,
    IShellItemArray,
    NSTCGNI_PARENT,
    NSTCIS_EXPANDED,
    NSTCIS_SELECTED,
    NSTCRS_EXPANDED,
    NSTCRS_VISIBLE,
    NSTCS_AUTOHSCROLL,
    NSTCS_FADEINOUTEXPANDOS,
    NSTCS_FULLROWSELECT,
    NSTCS_HASEXPANDOS,
    NSTCS_NOINFOTIP,
    NSTCS_ROOTHASEXPANDO,
    NSTCS_SHOWSELECTIONALWAYS,
    NamespaceTreeControl,
    SHCONTF_FOLDERS,
    SHCONTF_INCLUDEHIDDEN,
    SHCONTF_INCLUDESUPERHIDDEN,
    SHCreateItemFromIDList,
    SHCreateItemFromParsingName,
    SHGetIDListFromObject,
    SIGDN_FILESYSPATH,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DestroyWindow,
    FindWindowExW,
    SWP_NOACTIVATE,
    SWP_NOZORDER,
    SendMessageW,
    SetWindowPos,
};
use windows::core::{
    AgileReference,
    BOOL,
    GUID,
    HSTRING,
    Interface,
    PCWSTR,
    PWSTR,
    Ref,
    Result,
    implement,
    w,
};

use crate::com::{Pidl, lock, take_cotaskmem_string};
use crate::dragdrop::{AfterDrop, dropped_effect};

/// The hosted folder tree; selection changes are reported through the callback given to `create`.
pub struct TreePane {
    tree: INameSpaceTreeControl2,
    cookie: u32,
}

#[implement(INameSpaceTreeControlEvents, INameSpaceTreeControlDropHandler)]
struct Events {
    // Send + Sync: 0.101's #[implement] requires both of every object, callbacks included.
    on_select: Box<dyn Fn(Pidl) + Send + Sync>,
    drop: Arc<DropState>,
}

#[allow(non_snake_case)]
impl INameSpaceTreeControlEvents_Impl for Events_Impl {
    fn OnItemClick(&self, _: Ref<IShellItem>, _: u32, _: u32) -> Result<()> {
        Ok(())
    }
    fn OnPropertyItemCommit(&self, _: Ref<IShellItem>) -> Result<()> {
        Ok(())
    }
    fn OnItemStateChanging(&self, _: Ref<IShellItem>, _: u32, _: u32) -> Result<()> {
        Ok(())
    }
    fn OnItemStateChanged(&self, _: Ref<IShellItem>, _: u32, _: u32) -> Result<()> {
        Ok(())
    }
    fn OnSelectionChanged(&self, sel: Ref<IShellItemArray>) -> Result<()> {
        if let Some(sel) = sel.as_ref() {
            unsafe {
                if sel.GetCount()? > 0 {
                    let item = sel.GetItemAt(0)?;
                    (self.on_select)(Pidl::from_raw(SHGetIDListFromObject(&item)?));
                }
            }
        }
        Ok(())
    }
    fn OnKeyboardInput(&self, _: u32, _: WPARAM, _: LPARAM) -> Result<()> {
        Err(S_FALSE.into())
    }
    fn OnBeforeExpand(&self, _: Ref<IShellItem>) -> Result<()> {
        Ok(())
    }
    fn OnAfterExpand(&self, _: Ref<IShellItem>) -> Result<()> {
        Ok(())
    }
    fn OnBeginLabelEdit(&self, _: Ref<IShellItem>) -> Result<()> {
        Ok(())
    }
    fn OnEndLabelEdit(&self, _: Ref<IShellItem>) -> Result<()> {
        Ok(())
    }
    fn OnGetToolTip(&self, _: Ref<IShellItem>, _: PWSTR, _: i32) -> Result<()> {
        Ok(())
    }
    fn OnBeforeItemDelete(&self, _: Ref<IShellItem>) -> Result<()> {
        Ok(())
    }
    fn OnItemAdded(&self, _: Ref<IShellItem>, _: BOOL) -> Result<()> {
        Ok(())
    }
    fn OnItemDeleted(&self, _: Ref<IShellItem>, _: BOOL) -> Result<()> {
        Ok(())
    }
    fn OnBeforeContextMenu(
        &self,
        _: Ref<IShellItem>,
        _: *const GUID,
        _: *mut *mut core::ffi::c_void,
    ) -> Result<()> {
        Ok(())
    }
    fn OnAfterContextMenu(
        &self,
        _: Ref<IShellItem>,
        _: Ref<IContextMenu>,
        _: *const GUID,
        _: *mut *mut core::ffi::c_void,
    ) -> Result<()> {
        Ok(())
    }
    fn OnBeforeStateImageChange(&self, _: Ref<IShellItem>) -> Result<()> {
        Ok(())
    }
    fn OnGetDefaultIconIndex(&self, _: Ref<IShellItem>, _: *mut i32, _: *mut i32) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
}

/// The control asks its events object for this (QueryInterface); every method succeeds, so the control still runs
/// each drop itself. OnDrop comes inside the control's own Drop, before it moves anything: the folder it drops on is
/// planned there, with the data `TreeDrop` kept for it (the control passes no item array for a drag from a file view).
impl INameSpaceTreeControlDropHandler_Impl for Events_Impl {
    fn OnDragEnter(
        &self,
        _: Ref<IShellItem>,
        _: Ref<IShellItemArray>,
        _: BOOL,
        _: u32,
        _: *mut u32,
    ) -> Result<()> {
        Ok(())
    }
    fn OnDragOver(
        &self,
        _: Ref<IShellItem>,
        _: Ref<IShellItemArray>,
        _: u32,
        _: *mut u32,
    ) -> Result<()> {
        Ok(())
    }
    fn OnDragPosition(
        &self,
        _: Ref<IShellItem>,
        _: Ref<IShellItemArray>,
        _: i32,
        _: i32,
    ) -> Result<()> {
        Ok(())
    }
    fn OnDrop(
        &self,
        over: Ref<IShellItem>,
        _: Ref<IShellItemArray>,
        _: i32,
        _: u32,
        _: *mut u32,
    ) -> Result<()> {
        let dest = over
            .as_ref()
            .and_then(|i| unsafe { i.GetDisplayName(SIGDN_FILESYSPATH) }.ok())
            .map(|p| unsafe { take_cotaskmem_string(p) });
        let data = lock(&self.drop.data).clone().and_then(|d| d.resolve().ok());
        if let (Some(plan), Some(dest), Some(data)) = (&self.drop.plan, dest, data) {
            let after = plan(&data, dest);
            *lock(&self.drop.after) = after;
        }
        Ok(())
    }
    fn OnDropPosition(
        &self,
        _: Ref<IShellItem>,
        _: Ref<IShellItemArray>,
        _: i32,
        _: i32,
    ) -> Result<()> {
        Ok(())
    }
    fn OnDragLeave(&self, _: Ref<IShellItem>) -> Result<()> {
        Ok(())
    }
}

/// Reads a drop on the tree before the control runs it: the data and the folder, and what to do with the effect.
pub type PlanDrop = Box<dyn Fn(&IDataObject, String) -> Option<AfterDrop> + Send + Sync>;

/// What the drop target and the drop handler share during one drop.
#[derive(Default)]
struct DropState {
    plan: Option<PlanDrop>,
    // The data as an agile reference: a plain interface is neither Send nor Sync in 0.101, and the
    // objects sharing this state must be both. Resolved where it is read, in that apartment.
    data: Mutex<Option<AgileReference<IDataObject>>>,
    after: Mutex<Option<AfterDrop>>,
}

/// Registered on the tree's window in place of the control's own target, which it calls for everything; after the
/// control's Drop it hands the plan the effect the drop had.
#[implement(IDropTarget)]
struct TreeDrop {
    inner: AgileReference<IDropTarget>,
    state: Arc<DropState>,
}

#[allow(clippy::not_unsafe_ptr_arg_deref)] // COM vtable methods: signatures fixed by IDropTarget_Impl
impl IDropTarget_Impl for TreeDrop_Impl {
    fn DragEnter(
        &self,
        data: Ref<IDataObject>,
        keys: MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> Result<()> {
        unsafe { self.inner.resolve()?.DragEnter(data.as_ref(), keys, *pt, effect) }
    }
    fn DragOver(
        &self,
        keys: MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> Result<()> {
        unsafe { self.inner.resolve()?.DragOver(keys, *pt, effect) }
    }
    fn DragLeave(&self) -> Result<()> {
        unsafe { self.inner.resolve()?.DragLeave() }
    }
    fn Drop(
        &self,
        data: Ref<IDataObject>,
        keys: MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> Result<()> {
        *lock(&self.state.data) = data.as_ref().and_then(|d| AgileReference::new(d).ok());
        *lock(&self.state.after) = None;
        // No lock is held across the call: a right-drag menu pumps messages inside it.
        let r = self
            .inner
            .resolve()
            .and_then(|inner| unsafe { inner.Drop(data.as_ref(), keys, *pt, effect) });
        *lock(&self.state.data) = None;
        let after = lock(&self.state.after).take();
        if let Some(a) = after {
            a(dropped_effect(r.is_ok(), unsafe { *effect }, data.as_ref()));
        }
        r
    }
}

/// Puts `TreeDrop` on the control's tree view in place of the control's target; on any failure the control keeps its
/// own (drops still work, only without undo).
fn wrap_drop_target(
    tree: &INameSpaceTreeControl2,
    outer: HWND,
    state: Arc<DropState>,
) -> Result<()> {
    unsafe {
        let inner: IDropTarget = tree.cast()?;
        let view = FindWindowExW(Some(outer), None, w!("SysTreeView32"), None)?;
        // Built before the control's target is revoked: a failure here leaves the control's own in place.
        let ours: IDropTarget = TreeDrop {
            inner: AgileReference::new(&inner)?,
            state,
        }
        .into();
        RevokeDragDrop(view)?;
        RegisterDragDrop(view, &ours).inspect_err(|_| {
            let _ = RegisterDragDrop(view, &inner);
        })
    }
}

fn item_from_name(name: &str) -> Result<IShellItem> {
    let wide = HSTRING::from(name);
    unsafe { SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None) }
}

/// The virtual folders whose way the tree may open, by parsing name: the desktop (its root has none), This PC, Home,
/// Quick access and the user's files. Their ancestors are the desktop and This PC, quick to list; a folder below one
/// of them (a phone under This PC, a library) is not.
const QUICK_ROOTS: [&str; 5] = [
    "",
    "::{20D04FE0-3AEA-1069-A2D8-08002B30309D}",
    "::{F874310E-B6B7-47DC-BC84-B9E6B38F5903}",
    "::{679F85CB-0220-4080-B29B-5540CC05AAB6}",
    "::{59031a47-3f72-44a7-89c5-5595fe6b30ee}",
];

/// Whether the tree may open the ancestors of the folder `name` (a parsing name): only with Explorer's "Expand to
/// open folder" on (`option`), and only where the control's synchronous listing of each ancestor is quick: one of
/// the `QUICK_ROOTS`, or a folder on a fixed or RAM disk (`drive`: GetDriveTypeW of its root) none of whose
/// ancestors, itself included, is a junction, symbolic link or mount point (`reparse`, asked root first and never
/// past the first one: a link to a share or a mounted volume would list them). Otherwise the tree selects the
/// folder only when it is already shown.
pub fn may_expand(
    option: bool,
    name: &str,
    drive: impl FnOnce(&str) -> u32,
    reparse: impl Fn(&str) -> bool,
) -> bool {
    const DRIVE_FIXED: u32 = 3;
    const DRIVE_RAMDISK: u32 = 6;
    let path = std::path::Path::new(name);
    if !option || name.starts_with(r"\\") {
        return false;
    }
    if !path.is_absolute() {
        return QUICK_ROOTS.iter().any(|r| r.eq_ignore_ascii_case(name));
    }
    let local = name
        .get(..3)
        .is_some_and(|root| matches!(drive(root), DRIVE_FIXED | DRIVE_RAMDISK));
    let mut down: Vec<&std::path::Path> = path.ancestors().collect();
    down.reverse();
    local && !down.iter().skip(1).any(|a| reparse(&a.to_string_lossy()))
}

/// GetDriveTypeW of a drive root such as `C:\`.
pub fn drive_type(root: &str) -> u32 {
    unsafe { windows::Win32::Storage::FileSystem::GetDriveTypeW(&HSTRING::from(root)) }
}

/// Whether `path` is a reparse point (or unreadable). GetFileAttributesW answers for a link itself, not its target,
/// so asked of a path with no link above it this is a metadata read on the path's own volume.
pub fn is_reparse_point(path: &str) -> bool {
    use windows::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_REPARSE_POINT,
        GetFileAttributesW,
        INVALID_FILE_ATTRIBUTES,
    };
    let a = unsafe { GetFileAttributesW(&HSTRING::from(path)) };
    a == INVALID_FILE_ATTRIBUTES || a & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0
}

/// Whether `path` itself is a plain directory on its own volume: readable, a
/// directory, and not a reparse point. An archive file the shell opens as a
/// folder, a junction, a mount point and a cloud placeholder all fail, as
/// does anything unreadable. Like `is_reparse_point`, asked of a path with no
/// link above it this never follows a link, so it cannot reach a share.
pub fn is_plain_directory(path: &str) -> bool {
    use windows::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_DIRECTORY,
        FILE_ATTRIBUTE_REPARSE_POINT,
        GetFileAttributesW,
        INVALID_FILE_ATTRIBUTES,
    };
    let a = unsafe { GetFileAttributesW(&HSTRING::from(path)) };
    a != INVALID_FILE_ATTRIBUTES
        && a & FILE_ATTRIBUTE_DIRECTORY.0 != 0
        && a & FILE_ATTRIBUTE_REPARSE_POINT.0 == 0
}

/// Creates the tree under `parent`, with Quick Access (if available) and This PC as roots; `hidden` lists hidden
/// folders too and `protected` hidden system ones. `plan` reads each drop on a folder before the control runs it (for undo).
/// shortcut: `hidden` is read once, when the tree is made; a later change of the setting shows after a restart.
pub fn create(
    parent: HWND,
    rect: RECT,
    hidden: bool,
    protected: bool,
    on_select: Box<dyn Fn(Pidl) + Send + Sync>,
    plan: Option<PlanDrop>,
) -> Result<TreePane> {
    unsafe {
        let tree: INameSpaceTreeControl2 =
            CoCreateInstance(&NamespaceTreeControl, None, CLSCTX_INPROC_SERVER)?;
        let style = NSTCS_HASEXPANDOS.0
            | NSTCS_ROOTHASEXPANDO.0
            | NSTCS_AUTOHSCROLL.0
            | NSTCS_FULLROWSELECT.0
            | NSTCS_NOINFOTIP.0
            | NSTCS_FADEINOUTEXPANDOS.0
            // The current folder stays marked while the list has the focus.
            | NSTCS_SHOWSELECTIONALWAYS.0;
        tree.Initialize(parent, &rect, style as u32)?;
        let drop = Arc::new(DropState {
            plan,
            ..Default::default()
        });
        let events: INameSpaceTreeControlEvents = Events {
            on_select,
            drop: drop.clone(),
        }
        .into();
        let cookie = tree.TreeAdvise(&events)?;
        let pane = TreePane { tree, cookie }; // from here Drop unadvises and destroys on error
        if drop.plan.is_some() {
            let _ = wrap_drop_target(&pane.tree, pane.hwnd(), drop);
        }
        let folders = (SHCONTF_FOLDERS.0
            | if hidden { SHCONTF_INCLUDEHIDDEN.0 } else { 0 }
            | if hidden && protected {
                SHCONTF_INCLUDESUPERHIDDEN.0
            } else {
                0
            }) as u32;
        // Quick Access is absent on older Windows; its failure must not fail the pane.
        if let Ok(qa) = item_from_name("shell:::{679f85cb-0220-4080-b29b-5540cc05aab6}") {
            let _ = pane.tree.AppendRoot(&qa, folders, NSTCRS_VISIBLE.0 as u32, None);
        }
        let pc = item_from_name("shell:MyComputerFolder")?;
        pane.tree.AppendRoot(
            &pc,
            folders,
            (NSTCRS_EXPANDED.0 | NSTCRS_VISIBLE.0) as u32,
            None,
        )?;
        Ok(pane)
    }
}

impl TreePane {
    /// A strong reference for native projection outside a borrow of app state.
    pub fn layout_target(&self) -> INameSpaceTreeControl2 {
        self.tree.clone()
    }

    /// The tree control's window.
    pub fn hwnd(&self) -> HWND {
        self.tree
            .cast::<IOleWindow>()
            .and_then(|w| unsafe { w.GetWindow() })
            .unwrap_or_default()
    }

    /// Moves and resizes the control (parent client coordinates).
    pub fn set_rect(&self, rect: RECT) {
        let _ = unsafe {
            SetWindowPos(
                self.hwnd(),
                None,
                rect.left,
                rect.top,
                rect.right - rect.left,
                rect.bottom - rect.top,
                SWP_NOZORDER | SWP_NOACTIVATE,
            )
        };
    }

    /// Selects the item for an absolute PIDL and scrolls it into view. With `expand` its ancestors are opened first
    /// (the control lists each one on this thread); without, for a folder the tree does not show now the tree selects
    /// nothing: a highlight left on the folder before would take Down and Enter relative to a place the window has
    /// left, and selecting an ancestor instead would navigate there when the tree has the focus (`on_select`).
    pub fn select(&self, pidl: &Pidl, expand: bool) -> Result<()> {
        unsafe {
            let item: IShellItem = SHCreateItemFromIDList(pidl.as_ptr())?;
            // A folder under the user's profile is reached from the desktop's user folder, which is no root here: the
            // tree shows it under This PC, so a file system folder is looked up by that route.
            let item = item
                .GetDisplayName(SIGDN_FILESYSPATH)
                .map(|p| take_cotaskmem_string(p))
                .and_then(|p| {
                    item_from_name(&format!("::{{20D04FE0-3AEA-1069-A2D8-08002B30309D}}\\{p}"))
                })
                .unwrap_or(item);
            // The tree holds a folder only once its parent was expanded: open the ancestors, outermost first. Those
            // above the roots (the desktop) are not in the tree and fail harmlessly.
            let sel = NSTCIS_SELECTED.0 as u32;
            if expand {
                let mut up = Vec::new();
                let mut at = item.clone();
                while let Ok(p) = at.GetParent() {
                    up.push(p.clone());
                    at = p;
                }
                let open = NSTCIS_EXPANDED.0 as u32;
                for a in up.iter().rev() {
                    let _ = self.tree.SetItemState(a, open, open);
                }
            } else if !self.shows(&item) {
                // The control keeps a selection SetItemState cannot drop; its tree view's own message can.
                if let Ok(view) = FindWindowExW(Some(self.hwnd()), None, w!("SysTreeView32"), None)
                {
                    SendMessageW(
                        view,
                        TVM_SELECTITEM,
                        Some(WPARAM(TVGN_CARET as usize)),
                        Some(LPARAM(0)),
                    );
                }
                return Ok(());
            }
            self.tree.SetItemState(&item, sel, sel)?;
            self.tree.EnsureItemVisible(&item)
        }
    }

    /// The item is in the tree and every folder above it is expanded. GetItemRect cannot tell: it answers for an
    /// item under a collapsed folder too; GetItemState fails for one the tree does not hold.
    fn shows(&self, item: &IShellItem) -> bool {
        let open = NSTCIS_EXPANDED.0 as u32;
        unsafe {
            if self.tree.GetItemState(item, open).is_err() {
                return false;
            }
            let mut at = item.clone();
            while let Ok(p) = self.tree.GetNextItem(&at, NSTCGNI_PARENT) {
                if !self.tree.GetItemState(&p, open).is_ok_and(|s| s & open != 0) {
                    return false;
                }
                at = p;
            }
            true
        }
    }
}

impl Drop for TreePane {
    fn drop(&mut self) {
        unsafe {
            let _ = self.tree.TreeUnadvise(self.cookie);
            // Our target holds the control: let it go with the window.
            if let Ok(view) = FindWindowExW(Some(self.hwnd()), None, w!("SysTreeView32"), None) {
                let _ = RevokeDragDrop(view);
            }
            let _ = DestroyWindow(self.hwnd()); // the control has no Destroy method
        }
    }
}

#[cfg(test)]
#[path = "tree_tests.rs"]
mod tests;

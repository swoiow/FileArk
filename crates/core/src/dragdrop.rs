//! OLE drag and drop through the shell's own data objects and drop targets.
use std::sync::Mutex;

use windows::Win32::Foundation::{GlobalFree, HANDLE, HWND, POINT, POINTL};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER,
    CoCreateInstance,
    DVASPECT_CONTENT,
    FORMATETC,
    IDataObject,
    STGMEDIUM,
    STGMEDIUM_0,
    TYMED_HGLOBAL,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard,
    EmptyClipboard,
    OpenClipboard,
    RegisterClipboardFormatW,
    SetClipboardData,
};
use windows::Win32::System::Memory::{
    GMEM_MOVEABLE,
    GlobalAlloc,
    GlobalLock,
    GlobalSize,
    GlobalUnlock,
};
use windows::Win32::System::Ole::{
    CF_HDROP,
    CF_UNICODETEXT,
    DROPEFFECT,
    DROPEFFECT_COPY,
    DROPEFFECT_LINK,
    DROPEFFECT_MOVE,
    DROPEFFECT_NONE,
    IDropSource,
    IDropTarget,
    IDropTarget_Impl,
    OleGetClipboard,
    RegisterDragDrop,
    ReleaseStgMedium,
    RevokeDragDrop,
};
use windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS;
use windows::Win32::System::Threading::Sleep;
use windows::Win32::UI::Shell::{
    BHID_DataObject,
    CLSID_DragDropHelper,
    DROPFILES,
    IDropTargetHelper,
    IShellFolder,
    SHBindToParent,
    SHDoDragDrop,
};
use windows::core::{AgileReference, Interface, Ref, Result, implement, w};

use crate::com::{Hwnd, Pidl, lock};
use crate::folder::ShellFolder;
use crate::item::ShellItem;

/// The shell's IDataObject (CF_HDROP, shell ID list...) for items of `folder`. `owner` parents any UI the object
/// shows while a target reads it (a zip folder's extraction progress or prompts).
pub fn data_object(folder: &ShellFolder, items: &[&ShellItem], owner: HWND) -> Result<IDataObject> {
    let pidls: Vec<_> = items.iter().map(|i| i.pidl.as_ptr()).collect();
    unsafe { folder.folder.GetUIObjectOf(owner, &pidls, None) }
}

/// Drop target for the folder background (dropping into the folder itself).
pub fn folder_drop_target(folder: &ShellFolder, hwnd: HWND) -> Result<IDropTarget> {
    unsafe { folder.folder.CreateViewObject(hwnd) }
}

/// The shell's data object for files of different folders (search results), by parsing name.
pub fn data_object_of_paths(paths: &[String]) -> Result<IDataObject> {
    unsafe { crate::packaged::array_of(paths)?.BindToHandler(None, &BHID_DataObject) }
}

/// Drop target of the item at absolute `pidl` (a folder, a drive, the Recycle Bin), as its parent folder gives it;
/// the same object a drop on that item in its folder's list gets.
pub fn pidl_drop_target(pidl: &Pidl, hwnd: HWND) -> Result<IDropTarget> {
    let mut last = std::ptr::null_mut();
    unsafe {
        let parent: IShellFolder = SHBindToParent(pidl.as_ptr(), Some(&mut last))?;
        parent.GetUIObjectOf(hwnd, &[last as *const _], None)
    }
}

/// Drop target for one item (a subfolder, an executable...).
pub fn item_drop_target(folder: &ShellFolder, item: &ShellItem, hwnd: HWND) -> Result<IDropTarget> {
    unsafe { folder.folder.GetUIObjectOf(hwnd, &[item.pidl.as_ptr()], None) }
}

/// Explorer writes DROPEFFECT 2 (move) for a cut and 5 (copy | link) for a copy.
fn is_move(effect: u32) -> bool {
    effect & DROPEFFECT_MOVE.0 != 0 && effect & DROPEFFECT_COPY.0 == 0
}

/// The DWORD `data` carries in the registered format `name`; None when absent or not a memory block of 4 bytes.
fn dword_format(data: &IDataObject, name: windows::core::PCWSTR) -> Option<u32> {
    unsafe {
        let fmt = FORMATETC {
            cfFormat: RegisterClipboardFormatW(name) as u16,
            ptd: std::ptr::null_mut(),
            dwAspect: DVASPECT_CONTENT.0,
            lindex: -1,
            tymed: TYMED_HGLOBAL.0 as u32,
        };
        let mut m = data.GetData(&fmt).ok()?;
        // The data comes from any program: only a memory block of at least the 4 bytes is read.
        let mut v = None;
        if m.tymed == TYMED_HGLOBAL.0 as u32 && GlobalSize(m.u.hGlobal) >= 4 {
            let p = GlobalLock(m.u.hGlobal) as *const u32;
            v = (!p.is_null()).then(|| p.read_unaligned());
            let _ = GlobalUnlock(m.u.hGlobal);
        }
        ReleaseStgMedium(&mut m);
        v
    }
}

/// Stores `value` in `data` as the registered format `name` (a 4-byte memory block).
fn set_dword_format(data: &IDataObject, name: windows::core::PCWSTR, value: u32) -> Result<()> {
    unsafe {
        let fmt = FORMATETC {
            cfFormat: RegisterClipboardFormatW(name) as u16,
            ptd: std::ptr::null_mut(),
            dwAspect: DVASPECT_CONTENT.0,
            lindex: -1,
            tymed: TYMED_HGLOBAL.0 as u32,
        };
        let h = GlobalAlloc(GMEM_MOVEABLE, 4)?;
        let p = GlobalLock(h) as *mut u32;
        if p.is_null() {
            let _ = GlobalFree(Some(h));
            return Err(windows::core::Error::from_thread());
        }
        p.write_unaligned(value);
        let _ = GlobalUnlock(h);
        let medium = STGMEDIUM {
            tymed: TYMED_HGLOBAL.0 as u32,
            u: STGMEDIUM_0 { hGlobal: h },
            pUnkForRelease: std::mem::ManuallyDrop::new(None),
        };
        // fRelease: the data object owns the block once SetData succeeds; after a failure it is still ours to free.
        data.SetData(&fmt, &medium, true).inspect_err(|_| {
            let _ = GlobalFree(Some(h));
        })
    }
}

/// Ctrl+C / Ctrl+X: the items' data object on the clipboard, its "Preferred DropEffect" 5 (copy | link) or 2 (move),
/// as Explorer puts them. The shell's copy verb would do the same but loads context-menu handlers on the way, and the
/// Work Folders one (Windows 11) leaves a thread behind each time.
pub fn to_clipboard(
    folder: &ShellFolder,
    items: &[&ShellItem],
    owner: HWND,
    cut: bool,
) -> Result<()> {
    let data = data_object(folder, items, owner)?;
    let effect = if cut {
        DROPEFFECT_MOVE.0
    } else {
        DROPEFFECT_COPY.0 | DROPEFFECT_LINK.0
    };
    set_dword_format(&data, w!("Preferred DropEffect"), effect)?;
    unsafe { windows::Win32::System::Ole::OleSetClipboard(&data) }
}

/// Paths a cut put on data: its CF_HDROP files when "Preferred DropEffect" says move.
pub fn cut_paths(data: &IDataObject) -> Vec<String> {
    if !dword_format(data, w!("Preferred DropEffect")).is_some_and(is_move) {
        return Vec::new();
    }
    hdrop_paths(data)
}

/// What a drop target says it did with our data ("Performed DropEffect"): a shell folder that moves the files
/// itself (an optimized move) ends the drag with DROPEFFECT_NONE and reports the move only here. 0 when unset.
pub fn performed_effect(data: &IDataObject) -> u32 {
    dword_format(data, w!("Performed DropEffect")).unwrap_or(0)
}

/// The CF_HDROP paths `data` carries; none when it has no file list.
pub fn hdrop_paths(data: &IDataObject) -> Vec<String> {
    let fmt = FORMATETC {
        cfFormat: CF_HDROP.0,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    };
    unsafe {
        let Ok(mut m) = data.GetData(&fmt) else {
            return Vec::new();
        };
        let mut paths = Vec::new();
        if m.tymed == TYMED_HGLOBAL.0 as u32 {
            let h = m.u.hGlobal;
            let p = GlobalLock(h) as *const u8;
            if !p.is_null() {
                paths = parse_dropfiles(std::slice::from_raw_parts(p, GlobalSize(h)));
                let _ = GlobalUnlock(h);
            }
        }
        ReleaseStgMedium(&mut m);
        paths
    }
}

/// Most paths one file list yields.
const MAX_DROP_FILES: usize = 65_536;

/// The paths of a DROPFILES block from any program, in one pass that never reads outside `block`: the header's
/// offset must point past the header and inside the block, a string the block ends before its terminator is
/// dropped, and at most MAX_DROP_FILES come back.
pub fn parse_dropfiles(block: &[u8]) -> Vec<String> {
    let field =
        |at: usize| block.get(at..at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    let (Some(start), Some(wide)) = (field(0), field(16)) else {
        return Vec::new();
    };
    let start = start as usize;
    if start < std::mem::size_of::<DROPFILES>() || start >= block.len() {
        return Vec::new();
    }
    let list = &block[start..];
    if wide != 0 {
        let units: Vec<u16> =
            list.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
        terminated(&units, 0).map(String::from_utf16_lossy).collect()
    } else {
        terminated(list, 0).map(ansi_to_string).collect()
    }
}

/// The strings of `units` up to the empty one that ends the list, each closed by `nul`.
fn terminated<T: Copy + PartialEq>(units: &[T], nul: T) -> impl Iterator<Item = &[T]> {
    let end = units.iter().rposition(|u| *u == nul).unwrap_or(0);
    units[..end]
        .split(move |u| *u == nul)
        .take_while(|s| !s.is_empty())
        .take(MAX_DROP_FILES)
}

/// Text in the system ANSI code page (an ANSI path as DragQueryFileW converts it, a text file that is not UTF-8).
pub(crate) fn ansi_to_string(bytes: &[u8]) -> String {
    use windows::Win32::Globalization::{
        CP_ACP,
        MULTI_BYTE_TO_WIDE_CHAR_FLAGS,
        MultiByteToWideChar,
    };
    let mut buf = vec![0u16; bytes.len()];
    let n = unsafe {
        MultiByteToWideChar(
            CP_ACP,
            MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0),
            bytes,
            Some(&mut buf),
        )
    };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

/// The clipboard's cut files, from any program; none on a copy or when it cannot be read.
pub fn clipboard_cut_paths() -> Vec<String> {
    unsafe { OleGetClipboard() }.map(|d| cut_paths(&d)).unwrap_or_default()
}

/// Paste shortcut as Explorer does it: the clipboard's data dropped on `folder` with only the link effect, so the
/// shell makes and names the shortcuts. Err when the clipboard holds nothing the folder can link to.
pub fn paste_link(folder: &ShellFolder, hwnd: HWND) -> Result<()> {
    let data = unsafe { OleGetClipboard()? };
    let target = folder_drop_target(folder, hwnd)?;
    if drop_link(&target, &data)? {
        return Ok(());
    }
    // A bare file list (another program's copy) has no shell ID list for the shell to link: build one from its paths.
    let paths = hdrop_paths(&data);
    if !paths.is_empty() && drop_link(&target, &data_object_of_paths(&paths)?)? {
        return Ok(());
    }
    Err(windows::Win32::Foundation::E_FAIL.into())
}

/// What SHSimulateDrop does (the crate does not export it): enter, then drop if the target takes a link.
fn drop_link(target: &IDropTarget, data: &IDataObject) -> Result<bool> {
    let (keys, pt) = (MODIFIERKEYS_FLAGS(0), POINTL::default());
    let mut effect = DROPEFFECT_LINK;
    unsafe {
        target.DragEnter(data, keys, pt, &mut effect)?;
        if effect & DROPEFFECT_LINK == DROPEFFECT_NONE {
            let _ = target.DragLeave();
            return Ok(false);
        }
        effect = DROPEFFECT_LINK;
        target.Drop(data, keys, pt, &mut effect)?;
    }
    Ok(true)
}

/// The clipboard's file list (CF_HDROP), copy or cut; empty when it has none or cannot be read.
pub fn clipboard_paths() -> Vec<String> {
    unsafe { OleGetClipboard() }.map(|d| hdrop_paths(&d)).unwrap_or_default()
}

/// The clipboard's file list for a Paste. Another program can hold the clipboard open for a moment (a clipboard
/// history, a manager), and the read then finds nothing: while CF_HDROP is offered it is read again, and None says it
/// never worked, so a paste is never dropped in silence. Items with no file (only a "Shell IDList Array": a phone, an
/// FTP listing) give an empty list: the shell's Paste handles those.
pub fn clipboard_paths_for_paste() -> Option<Vec<String>> {
    use windows::Win32::System::DataExchange::IsClipboardFormatAvailable;
    read_again(clipboard_paths, || {
        unsafe { IsClipboardFormatAvailable(CF_HDROP.0 as u32) }.is_ok()
    })
}

/// `read` up to 10 times 30 ms apart while it finds nothing and `offered` says there is something.
pub fn read_again(
    read: impl Fn() -> Vec<String>,
    offered: impl Fn() -> bool,
) -> Option<Vec<String>> {
    for _ in 0..10 {
        let paths = read();
        if !paths.is_empty() || !offered() {
            return Some(paths);
        }
        std::thread::sleep(std::time::Duration::from_millis(30));
    }
    None
}

/// Opens the clipboard for `owner`, retrying once: a clipboard manager may hold it for a moment.
fn open_clipboard(owner: HWND) -> bool {
    unsafe {
        OpenClipboard(Some(owner)).is_ok() || {
            Sleep(50);
            OpenClipboard(Some(owner)).is_ok()
        }
    }
}

/// Replaces the clipboard's content with `text` (CF_UNICODETEXT).
pub fn set_clipboard_text(owner: HWND, text: &str) -> Result<()> {
    unsafe {
        let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        let block = GlobalAlloc(GMEM_MOVEABLE, wide.len() * 2)?;
        let p = GlobalLock(block) as *mut u16;
        if p.is_null() {
            let _ = GlobalFree(Some(block));
            return Err(windows::core::Error::from_thread());
        }
        std::ptr::copy_nonoverlapping(wide.as_ptr(), p, wide.len());
        let _ = GlobalUnlock(block);
        if !open_clipboard(owner) {
            let _ = GlobalFree(Some(block));
            return Err(windows::core::Error::from_thread());
        }
        let set = EmptyClipboard().and_then(|()| {
            SetClipboardData(CF_UNICODETEXT.0 as u32, Some(HANDLE(block.0))).map(|_| ())
        });
        // The clipboard owns the block once SetClipboardData took it.
        if set.is_err() {
            let _ = GlobalFree(Some(block));
        }
        let _ = CloseClipboard();
        set
    }
}

/// Empties the clipboard (Esc after a cut); does nothing when it cannot be opened.
pub fn clear_clipboard(owner: HWND) {
    unsafe {
        if open_clipboard(owner) {
            let _ = EmptyClipboard();
            let _ = CloseClipboard();
        }
    }
}

/// Runs the shell's modal drag loop for `data`, with its drag image (taken from `hwnd`, a ListView answers
/// DI_GETDRAGIMAGE) and its drop source; returns the effect the target applied (NONE if cancelled).
pub fn drag(data: &IDataObject, hwnd: HWND) -> Result<DROPEFFECT> {
    drag_with(
        data,
        hwnd,
        DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK,
    )
}

/// `drag` offering only `effects` (copies of archive members: a move or a link would point at a temporary file).
pub fn drag_with(data: &IDataObject, hwnd: HWND, effects: DROPEFFECT) -> Result<DROPEFFECT> {
    unsafe { SHDoDragDrop(Some(hwnd), data, None::<&IDropSource>, effects) }
}

/// The log line for a drag that changed nothing, so a later run can tell why: `Ok(NONE)` is a drop nowhere, a
/// refusal or a cancel (the loop's DRAGDROP_S_* success codes); `Err` is a failure of the loop itself. None when a
/// target applied an effect, by the result or by `performed` (`performed_effect`). `button_down`: whether a mouse
/// button was still down when the loop started.
pub fn drag_note(
    r: &Result<DROPEFFECT>,
    performed: u32,
    button_down: bool,
    ms: u128,
) -> Option<String> {
    let what = match r {
        Ok(e) if *e != DROPEFFECT_NONE || performed != 0 => return None,
        Ok(_) => "no effect".to_string(),
        Err(e) => format!("failed: {e}"),
    };
    Some(format!(
        "drag {what}; button down at start: {button_down}; {ms} ms"
    ))
}

// The callbacks are Send + Sync because 0.101's #[implement] requires both of the object holding them;
// they still only ever run on the window's thread, where OLE calls the target.
type Pick = Box<dyn Fn(POINTL) -> Option<IDropTarget> + Send + Sync>;
/// Called with the dropped data just before the target runs the drop; what it returns runs after the drop with the
/// effect the target reported (a right-drag menu's choice is known only then).
pub type OnDrop = Box<dyn Fn(POINTL, &IDataObject) -> Option<AfterDrop> + Send + Sync>;
pub type AfterDrop = Box<dyn FnOnce(DROPEFFECT) + Send + Sync>;
/// Asked on every DragOver (before the target is picked): `Some` is a scroll to run now, with the drag image hidden.
pub type AutoScroll = Box<dyn Fn(POINTL) -> Option<Box<dyn FnOnce() + Send + Sync>> + Send + Sync>;
/// Where the window marks the drop target: `Some(pt)` while the target under `pt` takes the drop, None when no target
/// does or the drag left, ended with Esc or dropped.
pub type Mark = Box<dyn Fn(Option<POINTL>) + Send + Sync>;

/// Which way and how fast a window scrolls for a pointer `pos` px along an axis `len` px long, at `dpi`: 0 when it
/// is not within 24 px (96 DPI) of either end, else -1 / 1 in the inner half of that zone and -2 / 2 in the outer
/// half (nearer the edge; a pointer past it too). A window too small to leave a middle gives 0.
pub fn edge_zone(pos: i32, len: i32, dpi: u32) -> i32 {
    let zone = 24 * dpi.max(1) as i32 / 96;
    if zone < 2 || len < 3 * zone {
        return 0;
    }
    let (edge, sign) = if pos < zone {
        (pos, -1)
    } else if pos >= len - zone {
        (len - 1 - pos, 1)
    } else {
        return 0;
    };
    sign * if edge < zone / 2 { 2 } else { 1 }
}

/// Paces an auto scroll along one axis: the pointer must stay in a zone 300 ms, then every 60 ms the window moves
/// by the zone's rows. OLE calls DragOver over and over while the pointer rests, so no timer drives this.
#[derive(Default)]
pub struct EdgeScroll {
    since: Option<(i32, std::time::Instant)>,
    last: Option<std::time::Instant>,
    seen: Option<std::time::Instant>,
}

impl EdgeScroll {
    const DWELL: std::time::Duration = std::time::Duration::from_millis(300);
    const STEP: std::time::Duration = std::time::Duration::from_millis(60);
    /// A longer silence than this is another drag (OLE asks about every 63 ms, measured).
    const GAP: std::time::Duration = std::time::Duration::from_millis(500);

    /// The rows to scroll now for `zone` (`edge_zone`): signed, 0 when none is due.
    pub fn step(&mut self, zone: i32, now: std::time::Instant) -> i32 {
        if self.seen.is_some_and(|s| now.duration_since(s) > Self::GAP) {
            *self = EdgeScroll::default();
        }
        self.seen = Some(now);
        if zone == 0 {
            *self = EdgeScroll {
                seen: Some(now),
                ..Default::default()
            };
            return 0;
        }
        let (dir, since) = *self.since.get_or_insert((zone.signum(), now));
        if dir != zone.signum() {
            *self = EdgeScroll {
                since: Some((zone.signum(), now)),
                seen: Some(now),
                ..Default::default()
            };
            return 0;
        }
        if now.duration_since(since) < Self::DWELL
            || self.last.is_some_and(|l| now.duration_since(l) < Self::STEP)
        {
            return 0;
        }
        self.last = Some(now);
        zone
    }
}

/// One drop target registered on a window; forwards to whichever shell target `pick` returns.
#[implement(IDropTarget)]
pub struct DropForwarder {
    hwnd: Hwnd,
    pick: Pick,
    on_drop: Option<OnDrop>,
    scroll: Option<AutoScroll>,
    mark: Option<Mark>,
    // Interfaces are held as agile references and resolved at each use: a plain interface is neither
    // Send nor Sync in 0.101, and the object holding it must be both. Resolution in the calling
    // apartment is also the correct marshaling if OLE ever calls from another one.
    helper: Option<AgileReference<IDropTargetHelper>>,
    current: Mutex<Option<AgileReference<IDropTarget>>>,
    data: Mutex<Option<AgileReference<IDataObject>>>,
}

impl DropForwarder {
    pub fn new(hwnd: HWND, pick: Pick) -> Self {
        // The shell's drag image helper keeps the image moving over our own windows.
        // It is one object for the whole process, handed to every apartment without a proxy: drive it from one thread.
        let helper = unsafe { CoCreateInstance(&CLSID_DragDropHelper, None, CLSCTX_INPROC_SERVER) }
            .ok()
            .and_then(|h: IDropTargetHelper| AgileReference::new(&h).ok());
        DropForwarder {
            hwnd: hwnd.into(),
            pick,
            on_drop: None,
            scroll: None,
            mark: None,
            helper,
            current: Mutex::new(None),
            data: Mutex::new(None),
        }
    }

    fn helper(&self) -> Option<IDropTargetHelper> {
        self.helper.as_ref().and_then(|h| h.resolve().ok())
    }

    fn mark(&self, at: Option<POINTL>) {
        if let Some(m) = &self.mark {
            m(at);
        }
    }

    /// Marks `pt` when the target there answered with an effect, else nothing.
    fn mark_taken(&self, r: &Result<()>, pt: POINTL, effect: *mut DROPEFFECT) {
        self.mark((r.is_ok() && unsafe { *effect } != DROPEFFECT_NONE).then_some(pt));
    }
}

#[allow(clippy::not_unsafe_ptr_arg_deref)] // COM vtable methods: signatures fixed by IDropTarget_Impl
impl IDropTarget_Impl for DropForwarder_Impl {
    fn DragEnter(
        &self,
        pdataobj: Ref<IDataObject>,
        grfkeystate: MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        pdweffect: *mut DROPEFFECT,
    ) -> Result<()> {
        // No lock is held across a call out: a target's Drop may pump messages and bring another drag here.
        let data = pdataobj.as_ref().cloned();
        *lock(&self.data) = data.as_ref().and_then(|d| AgileReference::new(d).ok());
        let target = (self.pick)(*pt);
        *lock(&self.current) = target.as_ref().and_then(|t| AgileReference::new(t).ok());
        let r = match target {
            Some(t) => unsafe { t.DragEnter(data.as_ref(), grfkeystate, *pt, pdweffect) },
            None => {
                unsafe { *pdweffect = DROPEFFECT_NONE };
                Ok(())
            }
        };
        self.mark_taken(&r, *pt, pdweffect);
        if let Some(h) = self.helper() {
            let _ = unsafe {
                h.DragEnter(
                    self.hwnd.get(),
                    data.as_ref(),
                    &POINT { x: pt.x, y: pt.y },
                    *pdweffect,
                )
            };
        }
        r
    }

    fn DragOver(
        &self,
        grfkeystate: MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        pdweffect: *mut DROPEFFECT,
    ) -> Result<()> {
        // The image must not be painted over rows that move; the row under the pointer changes, so pick runs after.
        if let Some(run) = self.scroll.as_ref().and_then(|f| f(*pt)) {
            if let Some(h) = self.helper() {
                let _ = unsafe { h.Show(false) };
            }
            run();
            if let Some(h) = self.helper() {
                let _ = unsafe { h.Show(true) };
            }
        }
        let target = (self.pick)(*pt);
        let current = lock(&self.current).clone().and_then(|c| c.resolve().ok());
        let same = match (&target, &current) {
            (Some(a), Some(b)) => a.as_raw() == b.as_raw(),
            (None, None) => true,
            _ => false,
        };
        if !same {
            // Before the new target's DragEnter, which may fail and return here.
            self.mark(None);
            let old = std::mem::replace(
                &mut *lock(&self.current),
                target.as_ref().and_then(|t| AgileReference::new(t).ok()),
            );
            if let Some(old) = old.and_then(|o| o.resolve().ok()) {
                let _ = unsafe { old.DragLeave() };
            }
            if let Some(t) = &target {
                let data = lock(&self.data).clone().and_then(|d| d.resolve().ok());
                unsafe { t.DragEnter(data.as_ref(), grfkeystate, *pt, pdweffect)? };
            }
        }
        let r = match target {
            Some(t) => unsafe { t.DragOver(grfkeystate, *pt, pdweffect) },
            None => {
                unsafe { *pdweffect = DROPEFFECT_NONE };
                Ok(())
            }
        };
        self.mark_taken(&r, *pt, pdweffect);
        if let Some(h) = self.helper() {
            let _ = unsafe { h.DragOver(&POINT { x: pt.x, y: pt.y }, *pdweffect) };
        }
        r
    }

    fn DragLeave(&self) -> Result<()> {
        // Esc ends a drag here too.
        self.mark(None);
        if let Some(h) = self.helper() {
            let _ = unsafe { h.DragLeave() };
        }
        *lock(&self.data) = None;
        let current = lock(&self.current).take().and_then(|c| c.resolve().ok());
        match current {
            Some(t) => unsafe { t.DragLeave() },
            None => Ok(()),
        }
    }

    fn Drop(
        &self,
        pdataobj: Ref<IDataObject>,
        grfkeystate: MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        pdweffect: *mut DROPEFFECT,
    ) -> Result<()> {
        // First: a right-drag drop opens the shell's menu inside the forwarded Drop, and the image must be gone by then.
        if let Some(h) = self.helper() {
            let _ = unsafe { h.Drop(pdataobj.as_ref(), &POINT { x: pt.x, y: pt.y }, *pdweffect) };
        }
        self.mark(None);
        *lock(&self.data) = None;
        let current = lock(&self.current).take().and_then(|c| c.resolve().ok());
        // Before the target runs: the hook reads which destination names are free.
        let after = match (&current, &self.on_drop, pdataobj.as_ref()) {
            (Some(_), Some(f), Some(d)) => f(*pt, d),
            _ => None,
        };
        let r = match current {
            Some(t) => unsafe { t.Drop(pdataobj.as_ref(), grfkeystate, *pt, pdweffect) },
            None => {
                unsafe { *pdweffect = DROPEFFECT_NONE };
                Ok(())
            }
        };
        if let Some(a) = after {
            a(dropped_effect(
                r.is_ok(),
                unsafe { *pdweffect },
                pdataobj.as_ref(),
            ));
        }
        r
    }
}

/// What a drop did: the effect the target returned, or for an optimized move (which ends with NONE) what it wrote in
/// "Performed DropEffect"; NONE when the target's Drop failed.
pub fn dropped_effect(ok: bool, shown: DROPEFFECT, data: Option<&IDataObject>) -> DROPEFFECT {
    match (ok, shown) {
        (false, _) => DROPEFFECT_NONE,
        (true, DROPEFFECT_NONE) => DROPEFFECT(data.map_or(0, performed_effect)),
        (true, e) => e,
    }
}

/// A drop target that only reports where data was dropped (rearranging icons inside one view): it shows MOVE while
/// the pointer is over it and ends the drop with NONE, so the drag source never deletes or moves anything.
#[implement(IDropTarget)]
struct PositionTarget(Box<dyn Fn(POINTL) + Send + Sync>);

#[allow(clippy::not_unsafe_ptr_arg_deref)] // COM vtable methods: signatures fixed by IDropTarget_Impl
impl IDropTarget_Impl for PositionTarget_Impl {
    fn DragEnter(
        &self,
        _: Ref<IDataObject>,
        _: MODIFIERKEYS_FLAGS,
        _: &POINTL,
        pdweffect: *mut DROPEFFECT,
    ) -> Result<()> {
        unsafe { *pdweffect = DROPEFFECT_MOVE };
        Ok(())
    }
    fn DragOver(
        &self,
        _: MODIFIERKEYS_FLAGS,
        _: &POINTL,
        pdweffect: *mut DROPEFFECT,
    ) -> Result<()> {
        unsafe { *pdweffect = DROPEFFECT_MOVE };
        Ok(())
    }
    fn DragLeave(&self) -> Result<()> {
        Ok(())
    }
    fn Drop(
        &self,
        _: Ref<IDataObject>,
        _: MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        pdweffect: *mut DROPEFFECT,
    ) -> Result<()> {
        (self.0)(*pt);
        unsafe { *pdweffect = DROPEFFECT_NONE };
        Ok(())
    }
}

pub fn position_target(on_drop: Box<dyn Fn(POINTL) + Send + Sync>) -> IDropTarget {
    PositionTarget(on_drop).into()
}

/// Registers a forwarding drop target on `hwnd`. OLE must be initialized (`ComInit::ole`).
pub fn register(hwnd: HWND, pick: Pick, on_drop: Option<OnDrop>) -> Result<()> {
    register_scrolling(hwnd, pick, on_drop, None, None).map(|_| ())
}

/// `register` with an auto scroll for the window (`AutoScroll`) and its mark on the target (`Mark`). Returns the target.
pub fn register_scrolling(
    hwnd: HWND,
    pick: Pick,
    on_drop: Option<OnDrop>,
    scroll: Option<AutoScroll>,
    mark: Option<Mark>,
) -> Result<IDropTarget> {
    let target: IDropTarget = DropForwarder {
        on_drop,
        scroll,
        mark,
        ..DropForwarder::new(hwnd, pick)
    }
    .into();
    unsafe { RegisterDragDrop(hwnd, &target) }.map(|_| target)
}

/// Removes the drop target from `hwnd`; errors are ignored.
pub fn unregister(hwnd: HWND) {
    let _ = unsafe { RevokeDragDrop(hwnd) };
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use windows::Win32::System::SystemServices::MK_LBUTTON;
    use windows::Win32::UI::Shell::{DragQueryFileW, HDROP};

    use super::*;
    use crate::com::ComInit;

    /// A DROPFILES header with `start` and `wide`, then `list` as is.
    fn dropfiles(start: u32, wide: bool, list: &[u8]) -> Vec<u8> {
        let mut b = vec![0u8; 20];
        b[..4].copy_from_slice(&start.to_le_bytes());
        b[16] = wide as u8;
        b.extend_from_slice(list);
        b
    }

    fn wide(s: &str) -> Vec<u8> {
        s.encode_utf16().flat_map(u16::to_le_bytes).collect()
    }

    #[test]
    fn parse_dropfiles_reads_a_wide_list() {
        let block = dropfiles(20, true, &wide("C:\\a.txt\0D:\\b \u{e9}\0\0"));
        assert_eq!(parse_dropfiles(&block), ["C:\\a.txt", "D:\\b \u{e9}"]);
        assert_eq!(
            parse_dropfiles(&dropfiles(20, false, b"C:\\a\0C:\\b\0\0")),
            ["C:\\a", "C:\\b"]
        );
    }

    #[test]
    fn parse_dropfiles_rejects_a_bad_offset() {
        let list = wide("C:\\a\0\0");
        let len = 20 + list.len() as u32;
        assert!(
            parse_dropfiles(&dropfiles(len, true, &list)).is_empty(),
            "offset at the end"
        );
        assert!(
            parse_dropfiles(&dropfiles(u32::MAX, true, &list)).is_empty(),
            "offset past the end"
        );
        assert!(
            parse_dropfiles(&dropfiles(19, true, &list)).is_empty(),
            "offset inside the header"
        );
        assert!(parse_dropfiles(&dropfiles(0, true, &list)).is_empty());
        assert!(
            parse_dropfiles(&[0u8; 19]).is_empty(),
            "shorter than the header"
        );
    }

    #[test]
    fn parse_dropfiles_stops_at_the_block_end() {
        assert_eq!(
            parse_dropfiles(&dropfiles(20, true, &wide("C:\\a\0C:\\partial"))),
            ["C:\\a"]
        );
        assert!(parse_dropfiles(&dropfiles(20, true, &wide("C:\\nothing ends"))).is_empty());
        let mut odd = wide("C:\\a\0C:\\b\0");
        odd.push(b'x');
        assert_eq!(
            parse_dropfiles(&dropfiles(20, true, &odd)),
            ["C:\\a", "C:\\b"]
        );
    }

    #[test]
    fn parse_dropfiles_caps_the_count() {
        let list = wide(&"a\0".repeat(70_000));
        let paths = parse_dropfiles(&dropfiles(20, true, &list));
        assert_eq!(paths.len(), MAX_DROP_FILES);
        assert_eq!(MAX_DROP_FILES, 65_536);
    }

    struct Fixture(std::path::PathBuf);
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// The drag image helper every DropForwarder holds is one process-wide object (the app drives it from its UI
    /// thread only); test threads using it at once corrupt the heap inside shell32. Held for a whole test.
    static HELPER: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn one_helper_user() -> std::sync::MutexGuard<'static, ()> {
        HELPER.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn fixture(tag: &str) -> Fixture {
        let dir =
            std::env::temp_dir().join(format!("rexplorer-dragdrop-{}-{tag}", std::process::id()));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("a.txt"), b"x").unwrap();
        // The shell answers with long names; %TEMP% can be a short one (RUNNER~1 on CI).
        let long = std::fs::canonicalize(&dir).unwrap();
        Fixture(std::path::PathBuf::from(
            long.to_string_lossy().trim_start_matches(r"\\?\"),
        ))
    }

    /// A shell target whose Drop pumps messages (the right-drag menu, a copy's progress) while another drag
    /// reaches the same window.
    #[implement(IDropTarget)]
    struct Pumping(Arc<Mutex<Option<AgileReference<IDropTarget>>>>);

    impl IDropTarget_Impl for Pumping_Impl {
        fn DragEnter(
            &self,
            _: Ref<IDataObject>,
            _: MODIFIERKEYS_FLAGS,
            _: &POINTL,
            _: *mut DROPEFFECT,
        ) -> Result<()> {
            Ok(())
        }
        fn DragOver(&self, _: MODIFIERKEYS_FLAGS, _: &POINTL, _: *mut DROPEFFECT) -> Result<()> {
            Ok(())
        }
        fn DragLeave(&self) -> Result<()> {
            Ok(())
        }
        fn Drop(
            &self,
            data: Ref<IDataObject>,
            keys: MODIFIERKEYS_FLAGS,
            _: &POINTL,
            _: *mut DROPEFFECT,
        ) -> Result<()> {
            let fwd = lock(&self.0).clone().unwrap().resolve().unwrap();
            let mut effect = DROPEFFECT_COPY;
            unsafe {
                fwd.DragEnter(data.as_ref(), keys, POINTL { x: 300, y: 0 }, &mut effect)?;
                fwd.DragLeave()
            }
        }
    }

    #[test]
    fn forwarder_survives_a_drag_during_drop() {
        let _one = one_helper_user();
        let _c = ComInit::ole();
        let fx = fixture("reenter");
        let f = ShellFolder::parse(fx.0.to_str().unwrap()).unwrap();
        let items = f.enumerate().unwrap();
        let data = data_object(
            &f,
            &[items.iter().find(|i| !i.is_folder()).unwrap()],
            HWND::default(),
        )
        .unwrap();
        let slot = Arc::new(Mutex::new(None));
        let inner: IDropTarget = Pumping(slot.clone()).into();
        let inner = AgileReference::new(&inner).unwrap();
        let fwd: IDropTarget = DropForwarder::new(
            HWND::default(),
            Box::new(move |p| (p.x < 100).then(|| inner.resolve().ok()).flatten()),
        )
        .into();
        *lock(&slot) = Some(AgileReference::new(&fwd).unwrap());
        let keys = MODIFIERKEYS_FLAGS(MK_LBUTTON.0);
        let mut effect = DROPEFFECT_COPY;
        unsafe {
            fwd.DragEnter(&data, keys, POINTL { x: 0, y: 0 }, &mut effect).unwrap();
            fwd.Drop(&data, keys, POINTL { x: 0, y: 0 }, &mut effect).unwrap();
        }
        lock(&slot).take();
    }

    /// A shell target that only notes its Drop.
    #[implement(IDropTarget)]
    struct Recorder(Arc<Mutex<Vec<&'static str>>>);

    impl IDropTarget_Impl for Recorder_Impl {
        fn DragEnter(
            &self,
            _: Ref<IDataObject>,
            _: MODIFIERKEYS_FLAGS,
            _: &POINTL,
            _: *mut DROPEFFECT,
        ) -> Result<()> {
            Ok(())
        }
        fn DragOver(&self, _: MODIFIERKEYS_FLAGS, _: &POINTL, _: *mut DROPEFFECT) -> Result<()> {
            Ok(())
        }
        fn DragLeave(&self) -> Result<()> {
            Ok(())
        }
        fn Drop(
            &self,
            _: Ref<IDataObject>,
            _: MODIFIERKEYS_FLAGS,
            _: &POINTL,
            _: *mut DROPEFFECT,
        ) -> Result<()> {
            lock(&self.0).push("target");
            Ok(())
        }
    }

    #[test]
    fn forwarder_calls_the_drop_hook_before_the_target() {
        let _one = one_helper_user();
        let _c = ComInit::ole();
        let fx = fixture("onDrop");
        let f = ShellFolder::parse(fx.0.to_str().unwrap()).unwrap();
        let items = f.enumerate().unwrap();
        let data = data_object(
            &f,
            &[items.iter().find(|i| !i.is_folder()).unwrap()],
            HWND::default(),
        )
        .unwrap();
        let log = Arc::new(Mutex::new(Vec::new()));
        let inner: IDropTarget = Recorder(log.clone()).into();
        let log2 = log.clone();
        let inner = AgileReference::new(&inner).unwrap();
        let fwd: IDropTarget = DropForwarder {
            on_drop: Some(Box::new(move |_, _| {
                lock(&log2).push("hook");
                let log3 = log2.clone();
                // Runs after the target, with the effect it left.
                Some(Box::new(move |e: DROPEFFECT| {
                    lock(&log3).push(if e == DROPEFFECT_LINK {
                        "after link"
                    } else {
                        "after"
                    })
                }) as AfterDrop)
            })),
            ..DropForwarder::new(
                HWND::default(),
                Box::new(move |p| (p.x < 100).then(|| inner.resolve().ok()).flatten()),
            )
        }
        .into();
        let keys = MODIFIERKEYS_FLAGS(MK_LBUTTON.0);
        let mut effect = DROPEFFECT_COPY;
        unsafe {
            fwd.DragEnter(&data, keys, POINTL { x: 0, y: 0 }, &mut effect).unwrap();
            effect = DROPEFFECT_LINK;
            fwd.Drop(&data, keys, POINTL { x: 0, y: 0 }, &mut effect).unwrap();
        }
        assert_eq!(*lock(&log), ["hook", "target", "after link"]);
        lock(&log).clear();
        unsafe {
            fwd.DragEnter(&data, keys, POINTL { x: 300, y: 0 }, &mut effect).unwrap();
            fwd.Drop(&data, keys, POINTL { x: 300, y: 0 }, &mut effect).unwrap();
        }
        assert!(lock(&log).is_empty());
    }

    #[test]
    fn forwarder_scrolls_before_it_looks_the_target_up_again() {
        let _one = one_helper_user();
        let _c = ComInit::ole();
        let fx = fixture("scroll");
        let f = ShellFolder::parse(fx.0.to_str().unwrap()).unwrap();
        let items = f.enumerate().unwrap();
        let data = data_object(
            &f,
            &[items.iter().find(|i| !i.is_folder()).unwrap()],
            HWND::default(),
        )
        .unwrap();
        let log = Arc::new(Mutex::new(Vec::new()));
        let inner: IDropTarget = Recorder(log.clone()).into();
        let (pick_log, ask_log) = (log.clone(), log.clone());
        let inner = AgileReference::new(&inner).unwrap();
        let fwd: IDropTarget = DropForwarder {
            scroll: Some(Box::new(move |p| {
                lock(&ask_log).push("asked");
                let run_log = ask_log.clone();
                (p.y > 100).then(|| {
                    Box::new(move || lock(&run_log).push("scrolled"))
                        as Box<dyn FnOnce() + Send + Sync>
                })
            })),
            ..DropForwarder::new(
                HWND::default(),
                Box::new(move |_| {
                    lock(&pick_log).push("pick");
                    inner.resolve().ok()
                }),
            )
        }
        .into();
        let keys = MODIFIERKEYS_FLAGS(MK_LBUTTON.0);
        let mut effect = DROPEFFECT_COPY;
        unsafe {
            fwd.DragEnter(&data, keys, POINTL { x: 0, y: 0 }, &mut effect).unwrap();
            lock(&log).clear();
            fwd.DragOver(keys, POINTL { x: 0, y: 200 }, &mut effect).unwrap();
            assert_eq!(*lock(&log), ["asked", "scrolled", "pick"]);
            lock(&log).clear();
            fwd.DragOver(keys, POINTL { x: 0, y: 5 }, &mut effect).unwrap();
            assert_eq!(*lock(&log), ["asked", "pick"]);
            fwd.DragLeave().unwrap();
        }
    }

    /// A shell target that answers `effect` everywhere; `refuse` fails its DragEnter.
    #[implement(IDropTarget)]
    struct Answers(DROPEFFECT, bool);

    impl IDropTarget_Impl for Answers_Impl {
        fn DragEnter(
            &self,
            _: Ref<IDataObject>,
            _: MODIFIERKEYS_FLAGS,
            _: &POINTL,
            e: *mut DROPEFFECT,
        ) -> Result<()> {
            unsafe { *e = self.0 };
            if self.1 {
                Err(windows::Win32::Foundation::E_FAIL.into())
            } else {
                Ok(())
            }
        }
        fn DragOver(&self, _: MODIFIERKEYS_FLAGS, _: &POINTL, e: *mut DROPEFFECT) -> Result<()> {
            unsafe { *e = self.0 };
            Ok(())
        }
        fn DragLeave(&self) -> Result<()> {
            Ok(())
        }
        fn Drop(
            &self,
            _: Ref<IDataObject>,
            _: MODIFIERKEYS_FLAGS,
            _: &POINTL,
            e: *mut DROPEFFECT,
        ) -> Result<()> {
            unsafe { *e = self.0 };
            Ok(())
        }
    }

    #[test]
    fn forwarder_marks_only_a_target_that_takes_the_drop_and_clears_it_on_every_way_out() {
        let _one = one_helper_user();
        let _c = ComInit::ole();
        let fx = fixture("mark");
        let f = ShellFolder::parse(fx.0.to_str().unwrap()).unwrap();
        let items = f.enumerate().unwrap();
        let data = data_object(
            &f,
            &[items.iter().find(|i| !i.is_folder()).unwrap()],
            HWND::default(),
        )
        .unwrap();
        // x < 100 takes the drop, 100..200 refuses it (NONE), 200..300 fails its DragEnter, beyond: no target.
        let (takes, refuses, fails): (IDropTarget, IDropTarget, IDropTarget) = (
            Answers(DROPEFFECT_COPY, false).into(),
            Answers(DROPEFFECT_NONE, false).into(),
            Answers(DROPEFFECT_COPY, true).into(),
        );
        let log = Arc::new(Mutex::new(Vec::<Option<i32>>::new()));
        let seen = log.clone();
        let (takes, refuses, fails) = (
            AgileReference::new(&takes).unwrap(),
            AgileReference::new(&refuses).unwrap(),
            AgileReference::new(&fails).unwrap(),
        );
        let fwd: IDropTarget = DropForwarder {
            mark: Some(Box::new(move |p| lock(&seen).push(p.map(|p| p.x)))),
            ..DropForwarder::new(
                HWND::default(),
                Box::new(move |p| match p.x {
                    0..100 => takes.resolve().ok(),
                    100..200 => refuses.resolve().ok(),
                    200..300 => fails.resolve().ok(),
                    _ => None,
                }),
            )
        }
        .into();
        let keys = MODIFIERKEYS_FLAGS(MK_LBUTTON.0);
        let mut effect = DROPEFFECT_COPY;
        let last = || *lock(&log).last().unwrap();
        unsafe {
            fwd.DragEnter(&data, keys, POINTL { x: 10, y: 0 }, &mut effect).unwrap();
            assert_eq!(last(), Some(10), "a target that takes it is marked at once");
            fwd.DragOver(keys, POINTL { x: 20, y: 0 }, &mut effect).unwrap();
            assert_eq!(last(), Some(20));
            fwd.DragOver(keys, POINTL { x: 150, y: 0 }, &mut effect).unwrap();
            assert_eq!(last(), None, "a target that refuses it is not");
            fwd.DragOver(keys, POINTL { x: 10, y: 0 }, &mut effect).unwrap();
            assert!(fwd.DragOver(keys, POINTL { x: 250, y: 0 }, &mut effect).is_err());
            assert_eq!(last(), None, "a failing DragEnter leaves no mark");
            fwd.DragOver(keys, POINTL { x: 400, y: 0 }, &mut effect).unwrap();
            assert_eq!(last(), None, "no target");
            fwd.DragOver(keys, POINTL { x: 30, y: 0 }, &mut effect).unwrap();
            assert_eq!(last(), Some(30));
            fwd.DragLeave().unwrap();
            assert_eq!(last(), None, "leave (and Esc, which ends as a leave)");
            fwd.DragEnter(&data, keys, POINTL { x: 40, y: 0 }, &mut effect).unwrap();
            assert_eq!(last(), Some(40));
            fwd.Drop(&data, keys, POINTL { x: 40, y: 0 }, &mut effect).unwrap();
            assert_eq!(last(), None, "drop");
        }
    }

    #[test]
    fn edge_zone_has_an_inner_and_an_outer_half() {
        // 96 DPI: zones of 24 px, outer half 12 px.
        assert_eq!(
            [
                edge_zone(0, 400, 96),
                edge_zone(11, 400, 96),
                edge_zone(12, 400, 96),
                edge_zone(23, 400, 96),
                edge_zone(24, 400, 96)
            ],
            [-2, -2, -1, -1, 0]
        );
        assert_eq!(
            [
                edge_zone(375, 400, 96),
                edge_zone(376, 400, 96),
                edge_zone(387, 400, 96),
                edge_zone(388, 400, 96),
                edge_zone(399, 400, 96)
            ],
            [0, 1, 1, 2, 2]
        );
        assert_eq!(edge_zone(-5, 400, 96), -2, "past the top edge");
        assert_eq!(edge_zone(405, 400, 96), 2, "past the bottom edge");
        assert_eq!(edge_zone(200, 400, 96), 0);
    }

    #[test]
    fn edge_zone_scales_with_dpi_and_needs_room() {
        assert_eq!(edge_zone(40, 400, 192), -1, "48 px at 200%");
        assert_eq!(edge_zone(40, 400, 96), 0);
        assert_eq!(edge_zone(10, 71, 96), 0, "no middle left");
        assert_eq!(edge_zone(10, 72, 96), -2);
        assert_eq!(edge_zone(0, 0, 96), 0);
    }

    #[test]
    fn edge_scroll_waits_300_ms_then_steps_every_60() {
        use std::time::{Duration, Instant};
        let t0 = Instant::now();
        let at = |ms| t0 + Duration::from_millis(ms);
        let mut s = EdgeScroll::default();
        let got: Vec<i32> = [0, 100, 299, 300, 330, 360, 420, 480]
            .iter()
            .map(|&ms| s.step(1, at(ms)))
            .collect();
        assert_eq!(got, [0, 0, 0, 1, 0, 1, 1, 1]);
        assert_eq!(
            s.step(2, at(540)),
            2,
            "the outer half keeps the dwell and doubles the rows"
        );
        assert_eq!(s.step(0, at(600)), 0, "leaving the zone resets");
        assert_eq!(s.step(1, at(610)), 0);
        assert_eq!(s.step(1, at(900)), 0);
        assert_eq!(s.step(1, at(911)), 1);
        assert_eq!(s.step(-1, at(980)), 0, "the other edge starts over");
        assert_eq!(s.step(-1, at(1290)), -1);
        assert_eq!(s.step(-1, at(2000)), 0, "a long silence is another drag");
    }

    #[test]
    fn data_object_exposes_hdrop() {
        let _c = ComInit::ole();
        let fx = fixture("hdrop");
        let f = ShellFolder::parse(fx.0.to_str().unwrap()).unwrap();
        let items = f.enumerate().unwrap();
        let file = items.iter().find(|i| !i.is_folder()).unwrap();
        let data = data_object(&f, &[file], HWND::default()).unwrap();
        let fmt = FORMATETC {
            cfFormat: CF_HDROP.0,
            ptd: std::ptr::null_mut(),
            dwAspect: DVASPECT_CONTENT.0,
            lindex: -1,
            tymed: TYMED_HGLOBAL.0 as u32,
        };
        assert!(unsafe { data.QueryGetData(&fmt) }.is_ok());
        // What browsers and chat apps read: the DROPFILES block lists exactly the dragged path.
        let mut medium = unsafe { data.GetData(&fmt) }.unwrap();
        let hdrop = HDROP(unsafe { medium.u.hGlobal }.0);
        let n = unsafe { DragQueryFileW(hdrop, u32::MAX, None) };
        let mut buf = [0u16; 512];
        let len = unsafe { DragQueryFileW(hdrop, 0, Some(&mut buf)) } as usize;
        unsafe { ReleaseStgMedium(&mut medium) };
        assert_eq!(n, 1);
        assert_eq!(
            String::from_utf16_lossy(&buf[..len]),
            fx.0.join("a.txt").to_str().unwrap()
        );
    }

    #[test]
    fn cut_effect_is_move_only() {
        assert!(is_move(2));
        assert!([5, 1, 3, 0].into_iter().all(|e| !is_move(e)));
    }

    #[test]
    fn drag_note_skips_applied_drops() {
        assert_eq!(drag_note(&Ok(DROPEFFECT_COPY), 0, true, 5), None);
        assert_eq!(
            drag_note(&Ok(DROPEFFECT_NONE), 0, false, 3).as_deref(),
            Some("drag no effect; button down at start: false; 3 ms")
        );
        // An optimized move: the target moved the files and said so only in "Performed DropEffect".
        assert_eq!(
            drag_note(&Ok(DROPEFFECT_NONE), DROPEFFECT_MOVE.0, true, 3),
            None
        );
        let n = drag_note(
            &Err(windows::Win32::Foundation::E_UNEXPECTED.into()),
            DROPEFFECT_MOVE.0,
            true,
            9,
        )
        .unwrap();
        assert!(
            n.starts_with("drag failed: ")
                && n.contains("0x8000FFFF")
                && n.ends_with("; button down at start: true; 9 ms"),
            "{n}"
        );
    }

    #[test]
    fn cut_paths_reads_a_move_data_object() {
        let _c = ComInit::ole();
        let fx = fixture("cut");
        let f = ShellFolder::parse(fx.0.to_str().unwrap()).unwrap();
        let items = f.enumerate().unwrap();
        let file = items.iter().find(|i| !i.is_folder()).unwrap();
        let data = data_object(&f, &[file], HWND::default()).unwrap();
        assert!(cut_paths(&data).is_empty(), "no effect means not a cut");
        // The effects to_clipboard writes for a cut and a copy.
        set_dword_format(&data, w!("Preferred DropEffect"), DROPEFFECT_MOVE.0).unwrap();
        assert_eq!(cut_paths(&data), [fx.0.join("a.txt").to_str().unwrap()]);
        set_dword_format(
            &data,
            w!("Preferred DropEffect"),
            DROPEFFECT_COPY.0 | DROPEFFECT_LINK.0,
        )
        .unwrap();
        assert!(cut_paths(&data).is_empty());
    }

    #[test]
    fn performed_effect_reads_the_target_report() {
        let _c = ComInit::ole();
        let fx = fixture("performed");
        let f = ShellFolder::parse(fx.0.to_str().unwrap()).unwrap();
        let items = f.enumerate().unwrap();
        let data = data_object(
            &f,
            &[items.iter().find(|i| !i.is_folder()).unwrap()],
            HWND::default(),
        )
        .unwrap();
        assert_eq!(performed_effect(&data), 0, "nothing reported yet");
        set_dword_format(&data, w!("Performed DropEffect"), DROPEFFECT_MOVE.0).unwrap();
        assert_eq!(performed_effect(&data), DROPEFFECT_MOVE.0);
    }

    #[test]
    fn data_object_of_paths_spans_folders() {
        let _c = ComInit::ole();
        let fx = fixture("multi");
        std::fs::write(fx.0.join("sub").join("b.txt"), b"y").unwrap();
        let paths = vec![
            fx.0.join("a.txt").to_str().unwrap().to_string(),
            fx.0.join("sub").join("b.txt").to_str().unwrap().to_string(),
        ];
        assert_eq!(hdrop_paths(&data_object_of_paths(&paths).unwrap()), paths);
    }

    #[test]
    fn pidl_drop_target_accepts_a_file() {
        let _c = ComInit::ole();
        let fx = fixture("pidltarget");
        let f = ShellFolder::parse(fx.0.to_str().unwrap()).unwrap();
        let sub = ShellFolder::parse(fx.0.join("sub").to_str().unwrap()).unwrap();
        let items = f.enumerate().unwrap();
        let file = items.iter().find(|i| !i.is_folder()).unwrap();
        let data = data_object(&f, &[file], HWND::default()).unwrap();
        let t = pidl_drop_target(&sub.pidl, HWND::default()).unwrap();
        let mut effect = DROPEFFECT_COPY | DROPEFFECT_MOVE;
        unsafe {
            t.DragEnter(
                &data,
                MODIFIERKEYS_FLAGS(MK_LBUTTON.0),
                POINTL { x: 0, y: 0 },
                &mut effect,
            )
            .unwrap();
            assert!(effect.0 & (DROPEFFECT_COPY | DROPEFFECT_MOVE).0 != 0);
            t.DragLeave().unwrap();
        }
    }

    #[test]
    fn drop_targets_build() {
        let _c = ComInit::ole();
        let fx = fixture("targets");
        let f = ShellFolder::parse(fx.0.to_str().unwrap()).unwrap();
        let items = f.enumerate().unwrap();
        let sub = items.iter().find(|i| i.is_folder()).unwrap();
        assert!(folder_drop_target(&f, HWND::default()).is_ok());
        assert!(item_drop_target(&f, sub, HWND::default()).is_ok());
    }

    #[test]
    fn forwarder_switches_targets() {
        let _one = one_helper_user();
        let _c = ComInit::ole();
        let fx = fixture("fwd");
        let f = ShellFolder::parse(fx.0.to_str().unwrap()).unwrap();
        let items = f.enumerate().unwrap();
        let file = items.iter().find(|i| !i.is_folder()).unwrap();
        let data = data_object(&f, &[file], HWND::default()).unwrap();
        let target = folder_drop_target(&f, HWND::default()).unwrap();
        let target = AgileReference::new(&target).unwrap();
        let fwd: IDropTarget = DropForwarder::new(
            HWND::default(),
            Box::new(move |p| (p.x < 100).then(|| target.resolve().ok()).flatten()),
        )
        .into();
        let keys = MODIFIERKEYS_FLAGS(MK_LBUTTON.0);
        let mut effect = DROPEFFECT_COPY | DROPEFFECT_MOVE;
        unsafe {
            fwd.DragEnter(&data, keys, POINTL { x: 10, y: 0 }, &mut effect).unwrap();
            fwd.DragOver(keys, POINTL { x: 20, y: 0 }, &mut effect).unwrap();
            fwd.DragOver(keys, POINTL { x: 200, y: 0 }, &mut effect).unwrap();
            assert_eq!(effect, DROPEFFECT_NONE);
            fwd.DragOver(keys, POINTL { x: 30, y: 0 }, &mut effect).unwrap();
            fwd.DragLeave().unwrap();
            effect = DROPEFFECT_COPY;
            fwd.DragEnter(&data, keys, POINTL { x: 300, y: 0 }, &mut effect).unwrap();
            assert_eq!(effect, DROPEFFECT_NONE);
            fwd.DragLeave().unwrap();
            // No target there: runs the drag image helper path without any file operation.
            effect = DROPEFFECT_COPY;
            fwd.DragEnter(&data, keys, POINTL { x: 300, y: 0 }, &mut effect).unwrap();
            fwd.Drop(&data, keys, POINTL { x: 300, y: 0 }, &mut effect).unwrap();
            assert_eq!(effect, DROPEFFECT_NONE);
        }
    }

    #[test]
    fn position_target_moves_nothing() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        let t = position_target(Box::new(move |pt| lock(&log).push((pt.x, pt.y))));
        let keys = MODIFIERKEYS_FLAGS(0);
        let mut e = DROPEFFECT_COPY;
        unsafe {
            t.DragEnter(None, keys, POINTL { x: 5, y: 6 }, &mut e).unwrap();
            assert_eq!(e, DROPEFFECT_MOVE);
            e = DROPEFFECT_COPY;
            t.DragOver(keys, POINTL { x: 5, y: 6 }, &mut e).unwrap();
            assert_eq!(e, DROPEFFECT_MOVE);
            t.Drop(None, keys, POINTL { x: 7, y: 8 }, &mut e).unwrap();
            assert_eq!(e, DROPEFFECT_NONE);
        }
        assert_eq!(*lock(&seen), [(7, 8)]);
    }
}

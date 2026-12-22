//! "Show in folder" from other programs (`SHOpenFolderAndSelectItems`). The API looks in the shell's window list
//! (`IShellWindows`) for a window at the folder; when there is none it starts the program registered for folders and
//! waits for one. On the window's object it then asks for `HWND`, `Document`, an `IShellView` through
//! `QueryService`, and calls `IShellView::SelectItem` once per item, the first with SVSI_DESELECTOTHERS.
//!
//! The window's entry lives on a thread of its own (an STA with a message loop) that makes every `IShellWindows` call
//! and owns the object, so a hung or restarting explorer.exe never blocks the window's thread. The window's thread
//! only writes the place it wants (`Registrar::show`) and wakes it with a posted message; a selection comes back by
//! `OnSelect`, which posts. Neither thread ever waits on the other, except `stop`'s bounded wait at exit.
//!
//! The entry exists only while this exe is the registered folder handler (`answers_for_folders`): otherwise
//! programs that ask Windows to show a file would get rexplorer instead of the Explorer the user chose.
use std::cell::Cell;
use std::ffi::c_void;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use windows::Win32::Foundation::{
    E_FAIL,
    E_INVALIDARG,
    E_NOINTERFACE,
    E_NOTIMPL,
    HWND,
    LPARAM,
    LRESULT,
    RECT,
    S_FALSE,
    SHANDLE_PTR,
    VARIANT_BOOL,
    VARIANT_FALSE,
    VARIANT_TRUE,
    WPARAM,
};
use windows::Win32::System::Com::{
    CLSCTX_LOCAL_SERVER,
    CoCreateInstance,
    CoDisconnectObject,
    DISPATCH_FLAGS,
    DISPPARAMS,
    EXCEPINFO,
    IDispatch,
    IDispatch_Impl,
    IServiceProvider,
    IServiceProvider_Impl,
    ITypeInfo,
};
use windows::Win32::System::Ole::{IOleWindow, IOleWindow_Impl};
use windows::Win32::System::Variant::{InitVariantFromBuffer, VARIANT};
use windows::Win32::UI::Controls::LPFNSVADDPROPSHEETPAGE;
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{
    _SVGIO,
    FOLDERSETTINGS,
    ILClone,
    ILFindLastID,
    ILGetSize,
    IShellBrowser,
    IShellView,
    IShellView_Impl,
    IShellWindows,
    IWebBrowserApp,
    IWebBrowserApp_Impl,
    SHGetNameFromIDList,
    SIGDN_URL,
    SWC_BROWSER,
    ShellWindows,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW,
    DefWindowProcW,
    DestroyWindow,
    DispatchMessageW,
    GetMessageW,
    GetWindowRect,
    GetWindowThreadProcessId,
    HWND_MESSAGE,
    IsWindowVisible,
    MSG,
    PostMessageW,
    RegisterClassW,
    WINDOW_EX_STYLE,
    WINDOW_STYLE,
    WM_APP,
    WNDCLASSW,
};
use windows::core::{
    BOOL,
    BSTR,
    GUID,
    HRESULT,
    IUnknownImpl,
    Interface,
    PCWSTR,
    Ref,
    Result,
    implement,
    w,
};

use crate::com::{ComInit, Hwnd, Pidl, take_cotaskmem_string};

/// The folder a window shows, and its name (`LocationName`).
#[derive(Clone)]
pub struct Place {
    pub folder: Pidl,
    pub name: String,
}

/// A `SelectItem` call: the folder the entry was at, the item (one ID relative to it; None for "no item", which
/// with SVSI_DESELECTOTHERS clears the selection) and the SVSI_* flags. Runs on the entry's thread: it must only post.
pub type OnSelect = Arc<dyn Fn(Pidl, Option<Pidl>, u32) + Send + Sync>;

/// Test-only: "1" makes any copy answer as if it were the registered folder handler (scratch profiles, smoke).
pub const FORCE_VAR: &str = "REXPLORER_FOLDER_HANDLER";

/// Whether this exe opens folders for the user (`--register`), so it may answer for them. Read on every update,
/// so a `--register` or `--unregister` while the app runs takes effect at the next navigation.
pub fn answers_for_folders() -> bool {
    if std::env::var(FORCE_VAR).is_ok_and(|v| v == "1") {
        return true;
    }
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    crate::register::is_registered(&crate::install::classes(&crate::install::reg_base()), &exe)
}

#[derive(Default)]
struct Wanted {
    place: Option<Place>,
    quit: bool,
}

struct Shared {
    wanted: Mutex<Wanted>,
    /// The entry thread's message-only window, 0 until it exists and after it is gone.
    wake: AtomicIsize,
}

const WM_WAKE: u32 = WM_APP + 1;

impl Shared {
    fn set(&self, f: impl FnOnce(&mut Wanted)) {
        f(&mut self.wanted.lock().unwrap_or_else(|e| e.into_inner()));
        let h = self.wake.load(Ordering::SeqCst);
        // A post, never a send: the entry thread may be inside a call to explorer.exe.
        if h != 0 {
            let _ = unsafe {
                PostMessageW(Some(HWND(h as *mut c_void)), WM_WAKE, WPARAM(0), LPARAM(0))
            };
        }
    }
}

/// The window's handle on its entry thread.
pub struct Registrar {
    shared: Arc<Shared>,
    done: mpsc::Receiver<()>,
}

impl Registrar {
    /// Starts the entry thread for main window `owner`; it has no entry until `show` names a place.
    pub fn start(owner: HWND, on_select: OnSelect) -> Registrar {
        let shared = Arc::new(Shared {
            wanted: Mutex::default(),
            wake: AtomicIsize::new(0),
        });
        let (tx, done) = mpsc::channel();
        let (s, owner) = (shared.clone(), owner.0 as isize);
        std::thread::spawn(move || {
            run(HWND(owner as *mut c_void), &s, on_select);
            let _ = tx.send(());
        });
        Registrar { shared, done }
    }

    /// The place the window shows now; None for one that is no shell folder (Home, results, an archive, FTP).
    pub fn show(&self, place: Option<Place>) {
        self.shared.set(|w| w.place = place);
    }

    /// Revokes the entry and ends the thread; waits for that at most `wait` (explorer.exe may hang). True when done.
    pub fn stop(self, wait: Duration) -> bool {
        self.shared.set(|w| w.quit = true);
        self.done.recv_timeout(wait).is_ok()
    }
}

thread_local! {
    /// The window has a new place for the entry thread. Set by its window procedure, so a wake that a modal loop
    /// (an outgoing call to explorer.exe) dispatches is not lost; acted on only in the thread's own loop.
    static PENDING: Cell<bool> = const { Cell::new(false) };
}

unsafe extern "system" fn wake_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_WAKE {
        PENDING.set(true);
        return LRESULT(0);
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

fn run(owner: HWND, shared: &Shared, on_select: OnSelect) {
    let _com = ComInit::sta();
    let class = w!("RexplorerShellWindows");
    let wc = WNDCLASSW {
        lpfnWndProc: Some(wake_proc),
        lpszClassName: class,
        ..Default::default()
    };
    // Fails harmlessly when a previous entry thread of this process registered it.
    unsafe { RegisterClassW(&wc) };
    let Ok(wake) = (unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class,
            PCWSTR::null(),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            None,
            None,
        )
    }) else {
        return;
    };
    shared.wake.store(wake.0 as isize, Ordering::SeqCst);
    let mut entry = Entry::default();
    // What was asked before the window existed.
    PENDING.set(true);
    'messages: loop {
        // Again when a wake came in while a call to explorer.exe pumped messages: no other message would bring it here.
        while PENDING.take() {
            let (place, quit) = {
                let w = shared.wanted.lock().unwrap_or_else(|e| e.into_inner());
                (w.place.clone(), w.quit)
            };
            entry.update(
                owner,
                place.filter(|_| !quit && answers_for_folders()),
                &on_select,
            );
            if quit {
                break 'messages;
            }
        }
        let mut msg = MSG::default();
        if !unsafe { GetMessageW(&mut msg, None, 0, 0) }.as_bool() {
            break;
        }
        unsafe { DispatchMessageW(&msg) };
    }
    shared.wake.store(0, Ordering::SeqCst);
    entry.update(owner, None, &on_select);
    let _ = unsafe { DestroyWindow(wake) };
}

/// What the entry does for a change of place, from the folder it is registered at to the one wanted (PIDL bytes).
#[derive(Debug, PartialEq)]
enum Step {
    Keep,
    Register,
    Navigate,
    Revoke,
}

fn step(at: Option<&[u8]>, want: Option<&[u8]>) -> Step {
    match (at, want) {
        (None, None) => Step::Keep,
        (Some(_), None) => Step::Revoke,
        (None, Some(_)) => Step::Register,
        (Some(a), Some(b)) if a == b => Step::Keep,
        (Some(_), Some(_)) => Step::Navigate,
    }
}

fn bytes(p: &Pidl) -> Vec<u8> {
    unsafe {
        std::slice::from_raw_parts(
            p.as_ptr() as *const u8,
            ILGetSize(Some(p.as_ptr())) as usize,
        )
    }
    .to_vec()
}

/// Whether two PIDLs are the same ID list (the entry's folder is a copy of the tab's own).
pub fn same_place(a: &Pidl, b: &Pidl) -> bool {
    bytes(a) == bytes(b)
}

fn location(p: &Pidl) -> Result<VARIANT> {
    unsafe { InitVariantFromBuffer(p.as_ptr() as *const c_void, ILGetSize(Some(p.as_ptr()))) }
}

/// The window's registration: the list it is in, its cookie and object, and the folder (PIDL bytes) it is at.
#[derive(Default)]
struct Entry {
    windows: Option<IShellWindows>,
    cookie: i32,
    view: Option<IWebBrowserApp>,
    at: Option<Vec<u8>>,
    /// What the object answers for; shared with it.
    shown: Arc<Mutex<Option<Place>>>,
}

impl Entry {
    fn update(&mut self, owner: HWND, place: Option<Place>, on_select: &OnSelect) {
        let want = place.as_ref().map(|p| bytes(&p.folder));
        let step = step(self.at.as_deref(), want.as_deref());
        *self.shown.lock().unwrap_or_else(|e| e.into_inner()) = place.clone();
        let Some(place) = place else {
            if step == Step::Revoke {
                self.revoke();
            }
            return;
        };
        match step {
            Step::Keep | Step::Revoke => {}
            Step::Navigate => {
                let moved = self.windows.as_ref().map(|w| {
                    location(&place.folder)
                        .and_then(|loc| unsafe { w.OnNavigate(self.cookie, &loc) })
                });
                // explorer.exe restarted (its list is gone with it): a new entry in the new one.
                if !matches!(moved, Some(Ok(()))) {
                    self.revoke();
                    let _ = self.register(owner, &place, on_select);
                } else {
                    self.at = want;
                }
            }
            Step::Register => {
                let _ = self.register(owner, &place, on_select);
            }
        }
    }

    fn register(&mut self, owner: HWND, place: &Place, on_select: &OnSelect) -> Result<()> {
        unsafe {
            let windows: IShellWindows =
                CoCreateInstance(&ShellWindows, None, CLSCTX_LOCAL_SERVER)?;
            let loc = location(&place.folder)?;
            let thread = GetWindowThreadProcessId(owner, None);
            let pending =
                windows.RegisterPending(thread as i32, &loc, &VARIANT::default(), SWC_BROWSER)?;
            let view: IWebBrowserApp = Browser {
                owner: owner.into(),
                shown: self.shown.clone(),
                on_select: on_select.clone(),
            }
            .into();
            let cookie = match windows.Register(&view, owner.0 as isize as i32, SWC_BROWSER) {
                Ok(c) => c,
                Err(e) => {
                    let _ = windows.Revoke(pending);
                    let _ = CoDisconnectObject(&view, None);
                    return Err(e);
                }
            };
            // The pending entry is the registered one when the list matched them; otherwise it would stay behind.
            if pending != cookie {
                let _ = windows.Revoke(pending);
            }
            (self.windows, self.cookie, self.view) = (Some(windows), cookie, Some(view));
            if let Err(e) = self.windows.as_ref().map_or(Ok(()), |w| w.OnNavigate(cookie, &loc)) {
                self.revoke();
                return Err(e);
            }
            self.at = Some(bytes(&place.folder));
            Ok(())
        }
    }

    fn revoke(&mut self) {
        if let Some(w) = self.windows.take() {
            let _ = unsafe { w.Revoke(self.cookie) };
        }
        // A caller still holding the object gets an error at once instead of keeping it alive.
        if let Some(v) = self.view.take() {
            let _ = unsafe { CoDisconnectObject(&v, None) };
        }
        self.at = None;
    }
}

/// The object the shell's window list holds for the window. It hands out a `FolderView`; what other programs may read
/// through `Shell.Application.Windows()` answers when it is cheap, anything else is E_NOTIMPL. Nothing here lets
/// another program move, close or navigate the window.
// Not agile: every call comes through a proxy onto the entry thread, which owns it.
#[implement(IWebBrowserApp, IServiceProvider, Agile = false)]
struct Browser {
    // As an integer (`Hwnd`): 0.101's #[implement] requires Send + Sync, which HWND is not.
    owner: Hwnd,
    shown: Arc<Mutex<Option<Place>>>,
    on_select: OnSelect,
}

/// The view a caller asked for, at the folder shown then: a tab switched before its `SelectItem` does not move the
/// item to another folder. Only `SelectItem` does anything.
#[implement(IShellView, IOleWindow, Agile = false)]
struct FolderView {
    owner: Hwnd,
    folder: Pidl,
    on_select: OnSelect,
}

impl Browser {
    fn place(&self) -> Result<Place> {
        self.shown
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .ok_or_else(|| E_FAIL.into())
    }

    fn rect(&self) -> Result<RECT> {
        let mut r = RECT::default();
        unsafe { GetWindowRect(self.owner.get(), &mut r)? };
        Ok(r)
    }
}

impl Browser_Impl {
    fn me(&self) -> Result<IDispatch> {
        let me: IWebBrowserApp = self.to_object().to_interface();
        me.cast()
    }
}

#[allow(non_snake_case)] // the COM method names
impl IDispatch_Impl for Browser_Impl {
    fn GetTypeInfoCount(&self) -> Result<u32> {
        Ok(0)
    }
    fn GetTypeInfo(&self, _: u32, _: u32) -> Result<ITypeInfo> {
        Err(E_NOTIMPL.into())
    }
    fn GetIDsOfNames(
        &self,
        _: *const GUID,
        _: *const PCWSTR,
        _: u32,
        _: u32,
        _: *mut i32,
    ) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn Invoke(
        &self,
        _: i32,
        _: *const GUID,
        _: u32,
        _: DISPATCH_FLAGS,
        _: *const DISPPARAMS,
        _: *mut VARIANT,
        _: *mut EXCEPINFO,
        _: *mut u32,
    ) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
}

#[allow(non_snake_case)]
impl windows::Win32::UI::Shell::IWebBrowser_Impl for Browser_Impl {
    fn GoBack(&self) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn GoForward(&self) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn GoHome(&self) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn GoSearch(&self) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn Navigate(
        &self,
        _: &BSTR,
        _: *const VARIANT,
        _: *const VARIANT,
        _: *const VARIANT,
        _: *const VARIANT,
    ) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn Refresh(&self) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn Refresh2(&self, _: *const VARIANT) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn Stop(&self) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn Application(&self) -> Result<IDispatch> {
        self.me()
    }
    fn Parent(&self) -> Result<IDispatch> {
        self.me()
    }
    fn Container(&self) -> Result<IDispatch> {
        self.me()
    }
    fn Document(&self) -> Result<IDispatch> {
        self.me()
    }
    fn TopLevelContainer(&self) -> Result<VARIANT_BOOL> {
        Ok(VARIANT_TRUE)
    }
    fn Type(&self) -> Result<BSTR> {
        Err(E_NOTIMPL.into())
    }
    fn Left(&self) -> Result<i32> {
        Ok(self.rect()?.left)
    }
    fn SetLeft(&self, _: i32) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn Top(&self) -> Result<i32> {
        Ok(self.rect()?.top)
    }
    fn SetTop(&self, _: i32) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn Width(&self) -> Result<i32> {
        self.rect().map(|r| r.right - r.left)
    }
    fn SetWidth(&self, _: i32) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn Height(&self) -> Result<i32> {
        self.rect().map(|r| r.bottom - r.top)
    }
    fn SetHeight(&self, _: i32) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn LocationName(&self) -> Result<BSTR> {
        Ok(BSTR::from(self.place()?.name))
    }
    fn LocationURL(&self) -> Result<BSTR> {
        let url = unsafe { SHGetNameFromIDList(self.place()?.folder.as_ptr(), SIGDN_URL)? };
        Ok(BSTR::from(unsafe { take_cotaskmem_string(url) }))
    }
    fn Busy(&self) -> Result<VARIANT_BOOL> {
        Ok(VARIANT_FALSE)
    }
}

#[allow(non_snake_case)]
impl IWebBrowserApp_Impl for Browser_Impl {
    fn Quit(&self) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn ClientToWindow(&self, _: *mut i32, _: *mut i32) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn PutProperty(&self, _: &BSTR, _: &VARIANT) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn GetProperty(&self, _: &BSTR) -> Result<VARIANT> {
        Err(E_NOTIMPL.into())
    }
    fn Name(&self) -> Result<BSTR> {
        Ok(BSTR::from("rexplorer"))
    }
    fn HWND(&self) -> Result<SHANDLE_PTR> {
        Ok(SHANDLE_PTR(self.owner.0))
    }
    fn FullName(&self) -> Result<BSTR> {
        Err(E_NOTIMPL.into())
    }
    fn Path(&self) -> Result<BSTR> {
        Err(E_NOTIMPL.into())
    }
    fn Visible(&self) -> Result<VARIANT_BOOL> {
        Ok(if unsafe { IsWindowVisible(self.owner.get()) }.as_bool() {
            VARIANT_TRUE
        } else {
            VARIANT_FALSE
        })
    }
    fn SetVisible(&self, _: VARIANT_BOOL) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn StatusBar(&self) -> Result<VARIANT_BOOL> {
        Err(E_NOTIMPL.into())
    }
    fn SetStatusBar(&self, _: VARIANT_BOOL) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn StatusText(&self) -> Result<BSTR> {
        Err(E_NOTIMPL.into())
    }
    fn SetStatusText(&self, _: &BSTR) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn ToolBar(&self) -> Result<i32> {
        Err(E_NOTIMPL.into())
    }
    fn SetToolBar(&self, _: i32) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn MenuBar(&self) -> Result<VARIANT_BOOL> {
        Err(E_NOTIMPL.into())
    }
    fn SetMenuBar(&self, _: VARIANT_BOOL) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn FullScreen(&self) -> Result<VARIANT_BOOL> {
        Err(E_NOTIMPL.into())
    }
    fn SetFullScreen(&self, _: VARIANT_BOOL) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
}

#[allow(non_snake_case)]
impl IServiceProvider_Impl for Browser_Impl {
    /// Every service is the folder view or this object: the API asks for the view (SID_SFolderView) as an IShellView.
    fn QueryService(&self, _: *const GUID, riid: *const GUID, out: *mut *mut c_void) -> Result<()> {
        let view: IShellView = FolderView {
            owner: self.owner,
            folder: self.place()?.folder,
            on_select: self.on_select.clone(),
        }
        .into();
        if unsafe { view.query(riid, out) }.is_ok() {
            return Ok(());
        }
        let me: IWebBrowserApp = self.to_object().to_interface();
        unsafe { me.query(riid, out).ok() }
    }
}

#[allow(non_snake_case)]
impl IOleWindow_Impl for FolderView_Impl {
    fn GetWindow(&self) -> Result<HWND> {
        Ok(self.owner.get())
    }
    fn ContextSensitiveHelp(&self, _: BOOL) -> Result<()> {
        Ok(())
    }
}

#[allow(non_snake_case)]
impl IShellView_Impl for FolderView_Impl {
    fn TranslateAccelerator(
        &self,
        _: *const windows::Win32::UI::WindowsAndMessaging::MSG,
    ) -> HRESULT {
        S_FALSE
    }
    fn EnableModeless(&self, _: BOOL) -> Result<()> {
        Ok(())
    }
    fn UIActivate(&self, _: u32) -> Result<()> {
        Ok(())
    }
    fn Refresh(&self) -> Result<()> {
        Ok(())
    }
    fn CreateViewWindow(
        &self,
        _: Ref<IShellView>,
        _: *const FOLDERSETTINGS,
        _: Ref<IShellBrowser>,
        _: *const RECT,
    ) -> Result<HWND> {
        Err(E_NOTIMPL.into())
    }
    fn DestroyViewWindow(&self) -> Result<()> {
        Ok(())
    }
    fn GetCurrentInfo(&self) -> Result<FOLDERSETTINGS> {
        Err(E_NOTIMPL.into())
    }
    fn AddPropertySheetPages(&self, _: u32, _: LPFNSVADDPROPSHEETPAGE, _: LPARAM) -> Result<()> {
        Ok(())
    }
    fn SaveViewState(&self) -> Result<()> {
        Ok(())
    }
    /// One item of the folder, by one ID relative to it: handed to the window and answered at once.
    fn SelectItem(&self, item: *const ITEMIDLIST, flags: u32) -> Result<()> {
        let folder = self.folder.clone();
        let child = if item.is_null() {
            None
        } else {
            // Exactly one ID: anything else is no child of this folder.
            if !is_one_id(item) {
                return Err(E_INVALIDARG.into());
            }
            let copy = unsafe { ILClone(item) };
            if copy.is_null() {
                return Err(E_FAIL.into());
            }
            Some(unsafe { Pidl::from_raw(copy) })
        };
        (self.on_select)(folder, child, flags);
        Ok(())
    }
    fn GetItemObject(&self, _: &_SVGIO, _: *const GUID, _: *mut *mut c_void) -> Result<()> {
        Err(E_NOINTERFACE.into())
    }
}

/// `item` (not null) holds exactly one ID.
fn is_one_id(item: *const ITEMIDLIST) -> bool {
    unsafe { ILGetSize(Some(item)) > 2 && std::ptr::eq(ILFindLastID(item), item) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_entry_is_made_moved_and_revoked_only_when_the_place_changes() {
        let (a, b) = ([1u8, 2, 0, 0].as_slice(), [3u8, 4, 0, 0].as_slice());
        assert_eq!(step(None, None), Step::Keep);
        assert_eq!(step(None, Some(a)), Step::Register);
        assert_eq!(
            step(Some(a), Some(a)),
            Step::Keep,
            "a reload or a tab at the same folder"
        );
        assert_eq!(step(Some(a), Some(b)), Step::Navigate);
        assert_eq!(
            step(Some(a), None),
            Step::Revoke,
            "Home, results, an archive, or no longer the folder handler"
        );
    }

    #[test]
    fn only_a_single_id_is_taken_as_an_item() {
        let _c = ComInit::sta();
        let parse = |s: &str| {
            let w = windows::core::HSTRING::from(s);
            let mut p = std::ptr::null_mut();
            unsafe {
                windows::Win32::UI::Shell::SHParseDisplayName(
                    PCWSTR(w.as_ptr()),
                    None,
                    &mut p,
                    0,
                    None,
                )
            }
            .unwrap();
            unsafe { Pidl::from_raw(p) }
        };
        let windir = std::env::var("WINDIR").unwrap();
        // An absolute PIDL of C:\Windows has several IDs; its last one alone is one.
        let abs = parse(&windir);
        assert!(!is_one_id(abs.as_ptr()));
        assert!(is_one_id(unsafe { ILFindLastID(abs.as_ptr()) }));
        let empty = [0u8; 2];
        assert!(!is_one_id(empty.as_ptr() as *const ITEMIDLIST));
    }
}

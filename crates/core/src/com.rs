use std::ptr;

use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{
    COINIT,
    COINIT_APARTMENTTHREADED,
    COINIT_MULTITHREADED,
    CoInitializeEx,
    CoTaskMemFree,
    CoUninitialize,
};
use windows::Win32::System::Ole::{OleInitialize, OleUninitialize};
use windows::Win32::UI::Shell::Common::{ITEMIDLIST, STRRET};
use windows::Win32::UI::Shell::{ILClone, ILFree, StrRetToStrW};
use windows::core::PWSTR;

/// Initializes COM for the current thread and uninitializes it on drop.
/// The guard belongs to that apartment, so it cannot be moved to a worker
/// or shared with another thread.
///
/// ```compile_fail
/// let guard = rexplorer_core::com::ComInit::sta();
/// std::thread::spawn(move || drop(guard));
/// ```
pub struct ComInit {
    ole: bool,
    /// False when initialization failed: the guard then does not uninitialize.
    ok: bool,
    _thread: std::marker::PhantomData<std::rc::Rc<()>>,
}

impl ComInit {
    /// Single-threaded apartment: the UI thread.
    pub fn sta() -> Self {
        Self::init(COINIT_APARTMENTTHREADED)
    }

    /// Multi-threaded apartment: worker threads.
    pub fn mta() -> Self {
        Self::init(COINIT_MULTITHREADED)
    }

    /// Whether initialization succeeded. A worker whose apartment failed must
    /// report that, not let every COM call degrade into an unexplained error.
    pub fn ok(&self) -> bool {
        self.ok
    }

    /// STA plus OLE (drag and drop, clipboard); needed before RegisterDragDrop or DoDragDrop.
    pub fn ole() -> Self {
        let ok = unsafe { OleInitialize(None) }.is_ok();
        ComInit {
            ole: true,
            ok,
            _thread: std::marker::PhantomData,
        }
    }

    fn init(kind: COINIT) -> Self {
        // S_FALSE (already initialized) is fine; on failure COM calls degrade to errors.
        let ok = unsafe { CoInitializeEx(None, kind) }.is_ok();
        ComInit {
            ole: false,
            ok,
            _thread: std::marker::PhantomData,
        }
    }
}

impl Drop for ComInit {
    fn drop(&mut self) {
        if !self.ok {
            return;
        }
        unsafe {
            if self.ole {
                OleUninitialize()
            } else {
                CoUninitialize()
            }
        };
    }
}

/// Copies a shell-allocated wide string into a `String` and frees the original.
///
/// # Safety
/// `pw` is null or a valid NUL-terminated string allocated with CoTaskMemAlloc that nothing else frees.
pub unsafe fn take_cotaskmem_string(pw: PWSTR) -> String {
    if pw.is_null() {
        return String::new();
    }
    let s = unsafe { pw.to_string() }.unwrap_or_default();
    unsafe { CoTaskMemFree(Some(pw.as_ptr() as *const _)) };
    s
}

/// Converts a `STRRET` produced for `pidl` into a `String`.
///
/// # Safety
/// `ret` was filled by the shell for `pidl`, which is valid for the call.
pub unsafe fn strret_to_string(ret: &mut STRRET, pidl: *const ITEMIDLIST) -> String {
    let mut pw = PWSTR::null();
    if unsafe { StrRetToStrW(ret, Some(pidl), &mut pw) }.is_err() {
        return String::new();
    }
    unsafe { take_cotaskmem_string(pw) }
}

/// Owned item ID list; freed with ILFree on drop.
pub struct Pidl(*mut ITEMIDLIST);

impl Pidl {
    /// Takes ownership of a PIDL allocated by the shell.
    ///
    /// # Safety
    /// `p` is non-null and was allocated by the shell; nothing else frees it.
    pub unsafe fn from_raw(p: *mut ITEMIDLIST) -> Self {
        assert!(!p.is_null(), "null PIDL");
        Pidl(p)
    }

    pub fn as_ptr(&self) -> *const ITEMIDLIST {
        self.0
    }

    pub fn as_mut_ptr(&mut self) -> *mut ITEMIDLIST {
        self.0
    }

    /// The empty PIDL that denotes the desktop root.
    pub fn is_empty(&self) -> bool {
        unsafe { (*self.0).mkid.cb == 0 }
    }
}

impl Clone for Pidl {
    fn clone(&self) -> Self {
        let p = unsafe { ILClone(self.0) };
        assert!(!p.is_null(), "ILClone out of memory");
        Pidl(p)
    }
}

impl Drop for Pidl {
    fn drop(&mut self) {
        unsafe { ILFree(Some(self.0)) };
        self.0 = ptr::null_mut();
    }
}

/// The security zone Windows gives a path by where it is (0 this PC, 1 intranet, 3 Internet, 4 restricted): a share
/// reached by an IP address or a dotted name is Internet. The file is not opened, so a Zone.Identifier stream is the
/// caller's to read. None without COM on this thread, or when Windows cannot tell.
pub fn path_zone(path: &std::path::Path) -> Option<u32> {
    use windows::Win32::System::Com::Urlmon::{
        CoInternetCreateSecurityManager,
        MUTZ_NOSAVEDFILECHECK,
    };
    unsafe {
        let mut manager = None;
        CoInternetCreateSecurityManager(None, &mut manager, 0).ok()?;
        let mut zone = 0u32;
        manager?
            .MapUrlToZone(
                &windows::core::HSTRING::from(path.as_os_str()),
                &mut zone,
                MUTZ_NOSAVEDFILECHECK,
            )
            .ok()?;
        Some(zone)
    }
}

/// A window handle held as a plain integer. windows 0.101's `HWND` is neither `Send` nor `Sync` and a
/// `#[implement]` object must be both, so implement structs store this and convert at the use site; the
/// handle itself is just an identifier the window manager owns, safe to name from any thread (using it
/// still has to respect the window's own thread rules, as before).
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub struct Hwnd(pub isize);

impl Hwnd {
    pub fn get(self) -> HWND {
        HWND(self.0 as *mut std::ffi::c_void)
    }
}

impl From<HWND> for Hwnd {
    fn from(hwnd: HWND) -> Self {
        Hwnd(hwnd.0 as isize)
    }
}

/// Locks `m`, recovering the guard if a holder panicked: the state behind these mutexes is plain data a
/// panic leaves consistent enough to keep using, and degrading beats taking the window down with it.
pub fn lock<T>(m: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

// PIDLs are plain memory; the shell folder objects we pair them with are free-threaded in practice.
unsafe impl Send for Pidl {}
unsafe impl Sync for Pidl {}

/// Held by every test that drives the shell's own UI (the folder tree, context menus, file operations and their
/// dialogs): one at a time. That code keeps per-thread state over process-wide registrations, and one run of this test
/// binary in 60 died inside DUI70.dll with those tests side by side (#94, not traced). The app has one UI thread.
#[cfg(test)]
pub(crate) static SHELL_UI: std::sync::Mutex<()> = std::sync::Mutex::new(());

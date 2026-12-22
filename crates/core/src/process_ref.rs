//! The process stays while the shell still works for it after its windows closed. A paste or a drop hands the copy to
//! a thread of the shell's own in this process, which takes a reference on the process (`SHGetInstanceExplorer`) for
//! as long as it runs. Without one to take, the process ends when `main` returns and the copy is cut short.
use std::sync::atomic::{AtomicI32, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::Shell::{SHCreateThreadRef, SHSetInstanceExplorer};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW,
    EnumWindows,
    GWL_EXSTYLE,
    GetWindowLongPtrW,
    GetWindowThreadProcessId,
    IsWindowVisible,
    MSG,
    MsgWaitForMultipleObjects,
    PM_REMOVE,
    PeekMessageW,
    QS_ALLINPUT,
    TranslateMessage,
    WS_EX_NOACTIVATE,
};
use windows::core::{BOOL, IUnknown};

/// The references on the process: ours (until `linger`) and one per shell thread at work.
static REFS: AtomicI32 = AtomicI32::new(0);

/// Before the first window: the reference the shell's threads take. Keep it until `linger`; None when the shell
/// gave none (the process then ends with its last window, as before).
pub fn hold() -> Option<IUnknown> {
    let mut unk = None;
    unsafe { SHCreateThreadRef(REFS.as_ptr(), &mut unk) }.ok()?;
    let unk = unk?;
    unsafe { SHSetInstanceExplorer(&unk) };
    Some(unk)
}

/// The shell threads that still hold the process.
pub fn others() -> i32 {
    REFS.load(Ordering::SeqCst)
}

/// After the last window closed: lets go of `own` and pumps messages (a shell thread can call into objects of this
/// thread, such as the data of a drop) until the shell has let go too. A reference some extension leaked would keep
/// a process with no window for ever: once no window of the process (the copy's own dialog, a question it asks) has
/// shown for `idle`, it leaves anyway. Returns how long it waited.
pub fn linger(own: Option<IUnknown>, idle: Duration) -> Duration {
    linger_while(own, idle, any_window_shown)
}

fn linger_while(
    own: Option<IUnknown>,
    idle: Duration,
    window_shown: impl Fn() -> bool,
) -> Duration {
    let start = Instant::now();
    if own.is_none() {
        return Duration::ZERO;
    }
    drop(own);
    let mut shown = Instant::now();
    while others() > 0 && shown.elapsed() < idle {
        if window_shown() {
            shown = Instant::now();
        }
        unsafe {
            MsgWaitForMultipleObjects(None, false, 100, QS_ALLINPUT);
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
    // Past here nothing may take the reference: the object goes with its last holder, a leaked one's included.
    unsafe { SHSetInstanceExplorer(None::<&IUnknown>) };
    start.elapsed()
}

/// Whether a top-level window of this process is visible. One that cannot be activated asks nothing and does not count:
/// Windows puts the touch keyboard's (`UAC Input Indicator`) into a process and leaves it there.
fn any_window_shown() -> bool {
    unsafe extern "system" fn each(hwnd: HWND, found: LPARAM) -> BOOL {
        let mut pid = 0;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        if pid == unsafe { GetCurrentProcessId() }
            && unsafe { IsWindowVisible(hwnd) }.as_bool()
            && unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) } as u32 & WS_EX_NOACTIVATE.0 == 0
        {
            unsafe { *(found.0 as *mut bool) = true };
            return false.into();
        }
        true.into()
    }
    let mut found = false;
    let _ = unsafe { EnumWindows(Some(each), LPARAM(&mut found as *mut bool as isize)) };
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_process_waits_for_every_reference_and_not_for_ever() {
        let _c = crate::com::ComInit::sta();
        let own = hold().expect("SHCreateThreadRef");
        assert_eq!(others(), 1);
        // A shell thread at work: the reference it takes, let go of 300 ms later on its own thread.
        let worker = unsafe { windows::Win32::UI::Shell::SHGetInstanceExplorer() }
            .expect("the reference is set");
        assert_eq!(others(), 2);
        // The shell's reference object is free-threaded (interlocked counts): released on another thread, as the shell does.
        let raw = windows::core::Interface::into_raw(worker) as usize;
        let held = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            drop(unsafe {
                <IUnknown as windows::core::Interface>::from_raw(raw as *mut std::ffi::c_void)
            });
        });
        let waited = linger(Some(own), Duration::from_secs(10));
        held.join().unwrap();
        assert!(
            waited >= Duration::from_millis(250) && waited < Duration::from_secs(2),
            "{waited:?}"
        );
        assert_eq!(others(), 0);
        // A leaked reference and no window: it leaves after `idle`.
        let own = hold().expect("SHCreateThreadRef");
        let leaked = unsafe { windows::Win32::UI::Shell::SHGetInstanceExplorer() }
            .expect("the reference is set");
        // The windows of tests running beside this one do not count here.
        let waited = linger_while(Some(own), Duration::from_millis(400), || false);
        assert!(
            waited >= Duration::from_millis(400) && waited < Duration::from_secs(2),
            "{waited:?}"
        );
        drop(leaked);
        // A window on screen keeps it: the copy's dialog, gone after 400 ms here.
        let own = hold().expect("SHCreateThreadRef");
        let leaked = unsafe { windows::Win32::UI::Shell::SHGetInstanceExplorer() }
            .expect("the reference is set");
        let start = Instant::now();
        let waited = linger_while(Some(own), Duration::from_millis(200), || {
            start.elapsed() < Duration::from_millis(400)
        });
        assert!(
            waited >= Duration::from_millis(400) && waited < Duration::from_secs(2),
            "{waited:?}"
        );
        drop(leaked);
        // Nothing held: no wait at all.
        assert_eq!(linger(None, Duration::from_secs(10)), Duration::ZERO);
    }
}
